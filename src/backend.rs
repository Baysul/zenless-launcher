//! The UI calls the updater library on one dedicated worker. No subprocess output is parsed.
//! No GUI startup, file chooser or test in this project inspects the real game directory.
use anyhow::{Context as _, Result, ensure};
use async_channel::Sender;
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};
pub use zenless_updater::{Cancellation, Outcome, Report};
use zenless_updater::{Mode, Options, Progress};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub game_dir: Option<PathBuf>,
    pub official_shortcut: Option<PathBuf>,
    pub manager_folder: Option<PathBuf>,
    pub proton: Option<PathBuf>,
    pub prefix: Option<PathBuf>,
    pub xxmi: Option<PathBuf>,
    pub zzmi_enabled: bool,
    /// 3dmigoto keeps compiled shaders in `ZZMI/ShaderCache`, removing loading stalls.
    pub shader_cache: bool,
    /// Start the game with Direct3D 12 (`-force-d3d12`). ZZMI only works with Direct3D 11.
    pub dx12: bool,
    pub launch_args: Vec<String>,
    pub environment: std::collections::BTreeMap<String, String>,
    pub launcher: LauncherSettings,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherSettings {
    pub refresh_artwork: bool,
    pub animate_artwork: bool,
    pub auto_update: bool,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            refresh_artwork: true,
            animate_artwork: true,
            auto_update: true,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            game_dir: None,
            official_shortcut: None,
            manager_folder: None,
            proton: None,
            prefix: None,
            xxmi: None,
            zzmi_enabled: false,
            shader_cache: true,
            dx12: false,
            launch_args: Vec::new(),
            environment: std::collections::BTreeMap::new(),
            launcher: LauncherSettings::default(),
        }
    }
}

fn settings_path() -> Result<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .context("No configuration directory")?;
    Ok(base.join("zenless-launcher").join("settings.json"))
}

impl Settings {
    pub fn load() -> Result<Self> {
        let p = settings_path()?;
        match fs::read(p) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self) -> Result<()> {
        let path = settings_path()?;
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let result = (|| -> Result<()> {
            serde_json::to_writer_pretty(&mut f, self)?;
            f.flush()?;
            f.sync_all()?;
            drop(f);
            fs::rename(&tmp, path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Check,
    Update,
    Repair,
}
impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Check => "Check",
            Self::Update => "Update",
            Self::Repair => "Repair",
        }
    }
    pub fn verb(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Update => "update",
            Self::Repair => "repair",
        }
    }
}

impl From<Operation> for Mode {
    fn from(value: Operation) -> Self {
        match value {
            Operation::Check => Self::Check,
            Operation::Update => Self::Update,
            Operation::Repair => Self::Repair,
        }
    }
}

pub enum Event {
    Status(String, String),
    Plan(String, mpsc::SyncSender<bool>),
    Done(Result<Outcome>),
}

pub fn start(
    dir: Option<PathBuf>,
    op: Operation,
    cancel: Cancellation,
) -> async_channel::Receiver<Event> {
    let (tx, rx) = async_channel::unbounded();
    thread::spawn(move || {
        let options = Options::new(op.into(), dir);
        let result = zenless_updater::run(
            options,
            cancel,
            |progress| {
                let (title, text) = match progress {
                Progress::Fetching => ("Fetching release metadata".into(), "Contacting the official release service.".into()),
                Progress::Checking { installed_version,latest_version, .. } => ("Checking installed files".into(),format!("Installed: {}  /  Latest: {latest_version}. Checking the local files and reusable download data.",installed_version.as_deref().unwrap_or("Unknown"))),
                Progress::Applying => (format!("Applying {} plan",op.verb()),"Keep the game closed. The updater is verifying and replacing official files.".into()),
            };
                let _ = tx.send_blocking(Event::Status(title, text));
            },
            |report| Ok(request_confirmation(&tx, describe(report))),
        );
        let _ = tx.send_blocking(Event::Done(result));
    });
    rx
}

fn request_confirmation(tx: &Sender<Event>, plan: String) -> bool {
    let (answer, rx) = mpsc::sync_channel(1);
    tx.send_blocking(Event::Plan(plan, answer)).is_ok() && rx.recv().unwrap_or(false)
}

fn describe(report: &Report) -> String {
    use std::fmt::Write as _;
    let mut text = format!(
        "Installed: {}    Latest: {}\n{} missing · {} changed\nDownload: {}    Staging: {} (+64 MiB reserve)",
        report.installed_version.as_deref().unwrap_or("Unknown"),
        report.latest_version,
        report.missing_files,
        report.changed_files,
        bytes(report.download_bytes),
        bytes(report.staging_bytes)
    );
    for problem in &report.metadata_problems {
        let _ = write!(text, "\nMetadata: {problem}");
    }
    for group in &report.restored_groups {
        let _ = write!(
            text,
            "\nRestore installed resource group: {} ({} files, {})",
            group.name,
            group.files,
            bytes(group.bytes)
        );
    }
    for change in report.changes.iter().take(12) {
        let _ = write!(
            text,
            "\n{}  {}",
            if change.missing { "Missing" } else { "Changed" },
            change.path
        );
    }
    if report.changes.len() > 12 {
        let _ = write!(text, "\n… and {} more", report.changes.len() - 12);
    }
    text
}

pub fn official_shortcut(path: &Path) -> Result<()> {
    ensure!(
        path.is_absolute() && path.is_file() && path.extension().is_some_and(|e| e == "desktop"),
        "Select a trusted local .desktop shortcut for your official launcher"
    );
    Ok(())
}

pub fn bytes(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let (scale, unit) = if n >= 1 << 30 {
        (1u128 << 30, "GiB")
    } else if n >= 1 << 20 {
        (1 << 20, "MiB")
    } else {
        (1 << 10, "KiB")
    };
    let tenths = (u128::from(n) * 10 + scale / 2) / scale;
    format!("{}.{} {unit}", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_is_an_explicit_reply() {
        for decision in [true, false] {
            let (tx, rx) = async_channel::unbounded();
            let worker =
                thread::spawn(move || request_confirmation(&tx, "Example repair plan".into()));
            let Event::Plan(plan, reply) = rx.recv_blocking().unwrap() else {
                panic!("missing plan")
            };
            assert_eq!(plan, "Example repair plan");
            reply.send(decision).unwrap();
            assert_eq!(worker.join().unwrap(), decision);
        }
    }

    #[test]
    fn lost_ui_never_confirms() {
        let (tx, rx) = async_channel::unbounded();
        let worker = thread::spawn(move || request_confirmation(&tx, "Example plan".into()));
        let event = rx.recv_blocking().unwrap();
        drop(event);
        assert!(!worker.join().unwrap());
        let (tx, rx) = async_channel::unbounded();
        drop(rx);
        assert!(!request_confirmation(&tx, String::new()));
    }

    #[test]
    fn shortcuts_cannot_be_relative_commands() {
        assert!(official_shortcut(Path::new("launcher.desktop")).is_err());
        assert!(official_shortcut(Path::new("/bin/sh")).is_err());
        assert!(official_shortcut(Path::new("/")).is_err());
    }

    #[test]
    fn saved_settings_round_trip_without_shell_parsing() {
        let value = Settings {
            game_dir: Some(PathBuf::from("/test/Game folder")),
            official_shortcut: Some(PathBuf::from("/test/My launcher.desktop")),
            ..Settings::default()
        };
        let decoded: Settings =
            serde_json::from_slice(&serde_json::to_vec(&value).unwrap()).unwrap();
        assert_eq!(decoded.game_dir, value.game_dir);
        assert_eq!(decoded.official_shortcut, value.official_shortcut);
        assert!(decoded.manager_folder.is_none());
    }

    #[test]
    fn library_check_error_reaches_ui_without_network_or_a_real_installation() {
        // A plain file cannot be a parent directory, so this path can never exist.
        let game_dir = std::env::current_exe().unwrap().join("not-a-directory");
        let rx = start(Some(game_dir), Operation::Check, Cancellation::default());
        match rx.recv_blocking().expect("worker returned no event") {
            Event::Done(Err(_)) => {}
            _ => panic!("invalid paths must fail locally without fetching or asking for a plan"),
        }
    }

    #[test]
    fn pre_cancelled_update_never_fetches_or_prompts() {
        let cancel = Cancellation::default();
        cancel.cancel();
        let rx = start(None, Operation::Update, cancel);
        match rx.recv_blocking().expect("worker returned no event") {
            Event::Done(Err(_)) => {}
            _ => panic!("a cancelled update must stop before touching the installation"),
        }
    }

    #[test]
    fn file_sizes_use_binary_units() {
        assert_eq!(bytes(0), "0 B");
        assert_eq!(bytes(1024), "1.0 KiB");
        assert_eq!(bytes(3 << 20), "3.0 MiB");
        assert_eq!(bytes(2 << 30), "2.0 GiB");
        assert_eq!(bytes(1536), "1.5 KiB");
        assert_eq!(bytes(u64::MAX), "17179869184.0 GiB");
    }
}
