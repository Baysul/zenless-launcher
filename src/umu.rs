//! Run Proton through umu-launcher, as Lutris does. umu starts Proton inside Valve's Steam
//! Linux Runtime, which it downloads and updates itself, and tells Proton which game this
//! is so that Proton builds with a fix for it apply that fix.
use crate::{install, proton, xxmi};
use anyhow::{Context as _, Result, bail, ensure};
use std::{
    fs,
    io::{self, BufRead as _, BufReader},
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::Duration,
};

const REPO: &str = "Open-Wine-Components/umu-launcher";
/// How long the launcher's own copy of umu is used before looking for a newer one.
const REFRESH: Duration = Duration::from_hours(30 * 24);

/// What umu is told unless the user's environment variables say otherwise.
pub const DEFAULTS: [(&str, &str); 4] = [
    // Zenless in umu's game database.
    ("GAMEID", "umu-zenlesszonezero"),
    // The anti-cheat needs the game to be started by Proton's steam.exe. Builds with a
    // fix for Zenless set this too.
    ("UMU_USE_STEAM", "1"),
    // Protonfixes only run with this verb.
    ("PROTON_VERB", "waitforexitandrun"),
    // XXMI's settings hold Z: paths, so do not add drives that cover the same folders.
    ("PROTON_SET_GAME_DRIVE", "0"),
];

/// What a launch is doing, for the status page.
pub enum Stage {
    Preparing(&'static str),
    Running,
}

fn data_dir() -> Result<PathBuf> {
    Ok(proton::data_home()
        .context("HOME is not set")?
        .join("zenless-launcher"))
}

/// The installed `umu-run`, or the launcher's own copy, downloaded when there is neither.
pub fn ensure(say: &dyn Fn(Stage)) -> Result<PathBuf> {
    if let Some(path) = proton::find_in_path("umu-run") {
        return Ok(path);
    }
    let data = data_dir()?;
    let own = data.join("umu/umu-run");
    let age = fs::metadata(&own).and_then(|m| m.modified()).ok();
    if age.is_some_and(|t| t.elapsed().is_ok_and(|e| e < REFRESH)) {
        return Ok(own);
    }
    say(Stage::Preparing("Downloading umu-launcher."));
    match download(&data) {
        // An older copy still works, for example while offline.
        Err(_) if own.is_file() => Ok(own),
        Err(error) => Err(error.context("umu-launcher is needed to play")),
        Ok(()) => Ok(own),
    }
}

/// Install umu's portable release into `data/umu`. It is a Python zip application inside a
/// tar, but run as one it exits successfully even when it fails, so it is unpacked and
/// started through the same entry point that distribution packages use.
fn download(data: &Path) -> Result<()> {
    let progress = install::Progress::default();
    let asset = xxmi::latest(REPO)?
        .asset(|n| n.starts_with("umu-launcher-") && n.ends_with("-zipapp.tar"))?;
    let staging = install::download_to(&asset, data, &progress)?;
    let zip = staging.path().join("umu.zip");
    let mut tar = tar::Archive::new(fs::File::open(staging.path().join("archive"))?);
    for entry in tar.entries()? {
        let mut entry = entry?;
        if entry.header().entry_type().is_file() && entry.path()?.ends_with("umu-run") {
            io::copy(&mut entry, &mut fs::File::create_new(&zip)?)?;
            break;
        }
    }
    ensure!(zip.is_file(), "The umu download does not contain umu-run.");
    let unpacked = staging.path().join("umu");
    xxmi::unzip(&zip, &unpacked, &progress)?;
    ensure!(
        unpacked.join("umu/__main__.py").is_file(),
        "The umu download has an unexpected layout."
    );
    // Python looks for modules next to the script.
    let script = unpacked.join("umu-run");
    fs::write(
        &script,
        "#!/usr/bin/env python3\nimport sys\n\nfrom umu.__main__ import main\n\nsys.exit(main())\n",
    )?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
    let target = data.join("umu");
    if target.exists() {
        fs::rename(&target, staging.path().join("previous"))?;
    }
    fs::rename(&unpacked, &target).with_context(|| format!("Cannot create {}", target.display()))
}

/// Run a umu command to its end. Its output goes to a file rather than a pipe, so the game
/// keeps running if the launcher is closed.
pub fn run(command: &mut Command, say: &dyn Fn(Stage)) -> Result<()> {
    let path = data_dir()?.join("launch.log");
    fs::create_dir_all(data_dir()?)?;
    let output =
        fs::File::create(&path).with_context(|| format!("Cannot write {}", path.display()))?;
    let mut log = BufReader::new(fs::File::open(&path)?);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .spawn()
        .context("Cannot start umu-run")?;

    let mut line = Vec::new();
    let mut last = String::new();
    let mut crashed = false;
    // Follow the log until umu hands over to Proton.
    let status = loop {
        let exited = child.try_wait()?;
        let mut started = false;
        while !started && log.read_until(b'\n', &mut line)? > 0 && line.ends_with(b"\n") {
            let text = String::from_utf8_lossy(&line).trim().to_owned();
            line.clear();
            started = text.starts_with("INFO: Running '") || text.starts_with("Proton");
            crashed |= text.starts_with("Traceback");
            // The last one is an interrupted download being resumed.
            if ["INFO: Downloading ", "INFO: Updating ", "INFO: Found '"]
                .iter()
                .any(|p| text.starts_with(p))
            {
                say(Stage::Preparing(
                    "Downloading the Steam runtime (about 175 MB). This is only needed the \
                     first time and when Valve updates it.",
                ));
            }
            if !text.is_empty() {
                last = text;
            }
        }
        if started {
            say(Stage::Running);
            crashed = false;
            last.clear();
            break child.wait()?;
        }
        if let Some(status) = exited {
            break status;
        }
        thread::sleep(Duration::from_millis(100));
    };
    if status.success() && !crashed {
        return Ok(());
    }
    if last.is_empty() {
        bail!(
            "Game launch failed ({status}). Details are in {}.",
            path.display()
        );
    }
    bail!(
        "umu could not start Proton: {last}. Details are in {}.",
        path.display()
    )
}
