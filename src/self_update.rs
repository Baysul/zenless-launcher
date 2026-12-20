//! Signed updates for portable launcher builds. The release origin and trust key
//! are part of the binary, never taken from settings or the downloaded manifest.
use crate::{Launcher, catalog};
use anyhow::{Context as _, Result, ensure};
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use gpui::Context;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    time::Duration,
};

const BASE: Option<&str> = option_env!("ZENLESS_UPDATE_URL");
const KEY: Option<&str> = option_env!("ZENLESS_UPDATE_KEY");
const TARGET: &str = "x86_64-unknown-linux-gnu";
const MAX_SIZE: u64 = 256 << 20;

pub fn configured() -> bool {
    cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    )) && BASE.is_some()
        && KEY.is_some()
}

#[derive(Deserialize)]
pub struct Release {
    pub version: String,
    target: String,
    size: u64,
    sha256: String,
}

pub enum State {
    Idle,
    Checking,
    Current,
    Available(Release),
    Installing,
    Installed(String),
    Failed(String),
}

fn url(name: &str) -> Result<String> {
    let base = BASE
        .context("No launcher release feed")?
        .trim_end_matches('/');
    ensure!(
        base.starts_with("https://"),
        "Expected an HTTPS release feed"
    );
    Ok(format!("{base}/{name}"))
}

fn check() -> Result<Option<Release>> {
    let client = catalog::client(Duration::from_secs(20))?;
    let fetch = |name: &str, limit: u64| -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        client
            .get(url(name)?)
            .send()?
            .error_for_status()?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= limit, "Oversized release metadata");
        Ok(bytes)
    };
    let name = format!("zenless-launcher-{TARGET}.json");
    let manifest = fetch(&name, 4096).context("Could not fetch launcher release details.")?;
    let sig =
        fetch(&format!("{name}.sig"), 64).context("Could not fetch the release signature.")?;
    let key = hex::decode(KEY.context("Missing release key")?)?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&manifest, &sig)
        .map_err(|_| anyhow::anyhow!("Invalid launcher release signature."))?;
    let release: Release = serde_json::from_slice(&manifest)?;
    let version = Version::parse(&release.version)?;
    ensure!(
        release.target == TARGET
            && version.pre.is_empty()
            && version.build.is_empty()
            && (1..=MAX_SIZE).contains(&release.size)
            && release.sha256.len() == 64,
        "Invalid launcher release metadata."
    );
    Ok((version > Version::parse(env!("CARGO_PKG_VERSION"))?).then_some(release))
}

fn install(release: &Release) -> Result<()> {
    let exe = env::current_exe()?;
    let dir = exe.parent().context("Missing launcher directory")?;
    let running = fs::File::open("/proc/self/exe")?;
    let original = running.metadata()?;
    let uid = rustix::process::geteuid();
    ensure!(
        !uid.is_root() && original.uid() == uid.as_raw() && original.mode() & 0o6000 == 0,
        "Only user-owned portable launchers can update themselves."
    );
    // Serialize competing updates of the same executable, even across processes.
    running
        .try_lock()
        .context("Another launcher is updating.")?;
    let mut tmp =
        tempfile::NamedTempFile::new_in(dir).context("The launcher folder is not writable.")?;
    let name = format!("zenless-launcher-{}-{TARGET}", release.version);
    let mut response = catalog::client(Duration::from_secs(180))?
        .get(url(&name)?)
        .send()?
        .error_for_status()?
        .take(release.size + 1);
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let n = response.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        tmp.write_all(&buffer[..n])?;
    }
    ensure!(
        tmp.as_file().metadata()?.len() == release.size
            && hex::encode(hash.finalize()) == release.sha256,
        "The launcher download did not match the signed release."
    );
    tmp.as_file()
        .set_permissions(fs::Permissions::from_mode(original.mode() & 0o755))?;
    tmp.as_file().sync_all()?;
    let current = exe
        .symlink_metadata()
        .context("The launcher moved. Reopen it before updating.")?;
    ensure!(
        current.dev() == original.dev() && current.ino() == original.ino(),
        "The launcher changed on disk. Reopen it before updating."
    );
    // Close the writable handle before the rename so a simultaneous start never
    // sees an executable still open for writing (ETXTBSY).
    tmp.into_temp_path()
        .persist(&exe)
        .context("Could not replace the launcher.")?;
    Ok(())
}

impl Launcher {
    pub fn toggle_auto_update(&mut self, cx: &mut Context<Self>) {
        let mut next = self.config.clone();
        next.launcher.auto_update = !next.launcher.auto_update;
        self.save_settings(next, cx);
        if self.config.launcher.auto_update {
            if matches!(self.update, State::Available(_)) {
                self.install_launcher(cx);
            } else {
                self.check_launcher(cx);
            }
        }
    }

    pub fn check_launcher(&mut self, cx: &mut Context<Self>) {
        if !configured()
            || matches!(
                self.update,
                State::Checking | State::Installing | State::Installed(_)
            )
        {
            return;
        }
        self.update = State::Checking;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = cx.background_executor().spawn(async { check() }).await;
            let _ = view.update(cx, |this, cx| {
                this.update = match result {
                    Ok(None) => State::Current,
                    Ok(Some(release)) => State::Available(release),
                    Err(e) => State::Failed(e.to_string()),
                };
                if this.config.launcher.auto_update {
                    this.install_launcher(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn install_launcher(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.update, State::Available(_)) {
            return;
        }
        let State::Available(release) = std::mem::replace(&mut self.update, State::Installing)
        else {
            return;
        };
        cx.notify();
        cx.spawn(async move |view, cx| {
            let state = cx
                .background_executor()
                .spawn(async move {
                    match install(&release) {
                        Ok(()) => State::Installed(release.version),
                        Err(e) => State::Failed(e.to_string()),
                    }
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.update = state;
                cx.notify();
            });
        })
        .detach();
    }
}
