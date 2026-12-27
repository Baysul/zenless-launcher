//! Signed updates for `AppImages` and bare executables, published as GitHub Releases. The
//! repository and trust key are part of the binary, never taken from settings or
//! from anything downloaded. Copies installed by a package only hear about new versions.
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
    path::{Path, PathBuf},
    sync::LazyLock,
    time::Duration,
};

/// `owner/name` of the GitHub repository whose releases this build installs.
const REPO: &str = match option_env!("ZENLESS_UPDATE_REPO") {
    Some(repo) => repo,
    None => "Baysul/zenless-launcher",
};
const KEY: Option<&str> = option_env!("ZENLESS_UPDATE_KEY");
const TARGET: &str = "x86_64-unknown-linux-gnu";
const APPIMAGE_TARGET: &str = "x86_64.AppImage";
const MAX_SIZE: u64 = 256 << 20;

pub fn configured() -> bool {
    cfg!(all(
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    )) && KEY.is_some()
}

/// The `AppImage` this launcher was started from. Programs started by another `AppImage`
/// inherit its variables, so they only count when this executable is inside that image.
fn appimage() -> Option<PathBuf> {
    let image = PathBuf::from(env::var_os("APPIMAGE")?);
    let mount = fs::canonicalize(env::var_os("APPDIR")?).ok()?;
    (image.is_absolute() && env::current_exe().ok()?.starts_with(mount)).then_some(image)
}

/// The file people start the launcher with: its `AppImage`, or else the executable.
pub fn launcher_file() -> Result<PathBuf> {
    appimage().map_or_else(|| Ok(env::current_exe()?), Ok)
}

pub fn user_owned(file: &Path) -> Result<bool> {
    let user = rustix::process::geteuid();
    Ok(!user.is_root() && fs::metadata(file)?.uid() == user.as_raw())
}

/// Whether this copy came from a system package, which has to be updated as one. Decided
/// once, because an update replaces the running file.
pub fn packaged() -> bool {
    static PACKAGED: LazyLock<bool> = LazyLock::new(|| {
        launcher_file()
            .and_then(|file| user_owned(&file))
            .is_ok_and(|owned| !owned)
    });
    *PACKAGED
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

/// The tag of the newest stable release. GitHub redirects `/releases/latest` to it,
/// which avoids the API and its low anonymous rate limit.
fn latest_tag() -> Result<String> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(concat!("zenless-launcher/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(20))
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let response = client
        .head(format!("https://github.com/{REPO}/releases/latest"))
        .send()
        .context("Could not reach GitHub.")?;
    ensure!(
        response.status().is_redirection(),
        "GitHub did not answer with the latest release ({}).",
        response.status()
    );
    let location = response
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|l| l.to_str().ok())
        .unwrap_or_default();
    // With no stable release yet, GitHub redirects to the release list instead.
    let tag = location
        .rsplit_once("/releases/tag/")
        .map(|(_, tag)| tag)
        .context("No launcher release is published yet.")?;
    ensure!(
        !tag.is_empty()
            && tag
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "Unexpected release tag."
    );
    Ok(tag.to_owned())
}

fn url(tag: &str, name: &str) -> String {
    format!("https://github.com/{REPO}/releases/download/{tag}/{name}")
}

fn check() -> Result<Option<Release>> {
    let target = appimage().map_or(TARGET, |_| APPIMAGE_TARGET);
    let tag = latest_tag()?;
    let client = catalog::client(Duration::from_secs(20))?;
    let fetch = |name: &str, limit: u64| -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        client
            .get(url(&tag, name))
            .send()?
            .error_for_status()?
            .take(limit + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= limit, "Oversized release metadata");
        Ok(bytes)
    };
    let name = format!("zenless-launcher-{target}.json");
    let manifest = fetch(&name, 4096)
        .with_context(|| format!("Release {tag} has no launcher build for this computer."))?;
    let sig =
        fetch(&format!("{name}.sig"), 64).context("Could not fetch the release signature.")?;
    let key = hex::decode(KEY.context("Missing release key")?)?;
    UnparsedPublicKey::new(&ED25519, key)
        .verify(&manifest, &sig)
        .map_err(|_| anyhow::anyhow!("Invalid launcher release signature."))?;
    let release: Release = serde_json::from_slice(&manifest)?;
    let version = Version::parse(&release.version)?;
    ensure!(
        release.target == target
            && tag == format!("v{}", release.version)
            && version.pre.is_empty()
            && version.build.is_empty()
            && (1..=MAX_SIZE).contains(&release.size)
            && release.sha256.len() == 64,
        "Invalid launcher release metadata."
    );
    Ok((version > Version::parse(env!("CARGO_PKG_VERSION"))?).then_some(release))
}

fn install(release: &Release) -> Result<()> {
    let exe = launcher_file()?;
    let dir = exe.parent().context("Missing launcher directory")?;
    // An AppImage's own executable is inside the image, so open the image itself.
    let running = match appimage() {
        Some(image) => {
            fs::File::open(image).context("The launcher moved. Reopen it before updating.")?
        }
        None => fs::File::open("/proc/self/exe")?,
    };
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
    let name = format!("zenless-launcher-{}-{}", release.version, release.target);
    let mut response = catalog::client(Duration::from_secs(180))?
        .get(url(&format!("v{}", release.version), &name))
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

    /// Show the available release on GitHub, which has the packages.
    pub fn open_launcher_page(&self, cx: &mut Context<Self>) {
        if let State::Available(release) = &self.update {
            cx.open_url(&format!(
                "https://github.com/{REPO}/releases/tag/v{}",
                release.version
            ));
        }
    }

    pub fn install_launcher(&mut self, cx: &mut Context<Self>) {
        if packaged() || !matches!(self.update, State::Available(_)) {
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
