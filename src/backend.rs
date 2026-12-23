//! The UI calls the updater library on one dedicated worker. No subprocess output is parsed.
//! No test in this project inspects the real game directory.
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
pub use zenless_updater::{
    Cancellation, InstallTarget, Installation, Outcome, Report, install_target, installation,
    latest_version,
};
use zenless_updater::{Mode, Options, Progress};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent user preferences"
)]
pub struct Settings {
    pub game_dir: Option<PathBuf>,
    /// Kept so that an unfinished install continues with the same choices.
    pub new_install: NewInstall,
    pub official_shortcut: Option<PathBuf>,
    pub manager_folder: Option<PathBuf>,
    pub proton: Option<PathBuf>,
    pub prefix: Option<PathBuf>,
    pub xxmi: Option<PathBuf>,
    pub zzmi_enabled: bool,
    /// 3dmigoto keeps compiled shaders in `ZZMI/ShaderCache`, removing loading stalls.
    pub shader_cache: bool,
    /// Start the game with Direct3D 12 (`-force-d3d12`). XXMI only works with Direct3D 11, so
    /// this and `zzmi_enabled` are never both on.
    pub dx12: bool,
    /// Run the game through `game-performance` from `CachyOS` when it is installed.
    pub game_performance: bool,
    pub mangohud: bool,
    /// Show the game as the user's Discord status. Off by default, because others can see it.
    pub discord_status: bool,
    pub launch_args: Vec<String>,
    pub environment: std::collections::BTreeMap<String, String>,
    pub launcher: LauncherSettings,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherSettings {
    pub animate_artwork: bool,
    pub auto_update: bool,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            animate_artwork: true,
            auto_update: true,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            game_dir: None,
            new_install: NewInstall::default(),
            official_shortcut: None,
            manager_folder: None,
            proton: None,
            prefix: None,
            xxmi: None,
            zzmi_enabled: false,
            shader_cache: true,
            dx12: false,
            game_performance: true,
            mangohud: false,
            discord_status: false,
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
            Ok(bytes) => {
                let mut settings: Self = serde_json::from_slice(&bytes)?;
                // Older versions allowed both and then started the game without Direct3D 12.
                settings.dx12 &= !settings.zzmi_enabled;
                Ok(settings)
            }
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

/// Voice languages in the official release: updater code and display name.
pub const VOICES: [(&str, &str); 4] = [
    ("en-us", "English"),
    ("ja-jp", "Japanese"),
    ("ko-kr", "Korean"),
    ("zh-cn", "Chinese"),
];

pub fn voice_name(code: &str) -> &str {
    VOICES
        .iter()
        .find(|(known, _)| *known == code)
        .map_or(code, |(_, name)| name)
}

/// What to download when the game is installed from scratch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct NewInstall {
    /// One for each language in `VOICES`.
    pub voices: [bool; VOICES.len()],
    /// Include the content that the game would otherwise download later.
    pub full: bool,
}

impl Default for NewInstall {
    fn default() -> Self {
        Self {
            voices: VOICES.map(|(code, _)| code == "en-us"),
            full: false,
        }
    }
}

/// What is known about the game without checking its files.
#[derive(Clone, Debug, Default)]
pub struct GameInfo {
    pub installed: Option<Installation>,
    /// Why the game folder cannot be used, if it cannot.
    pub problem: Option<String>,
    /// Whether the game can be installed into a folder that cannot be used, or why not.
    pub install: Option<Result<InstallTarget, String>>,
    pub latest: Option<String>,
}

impl GameInfo {
    /// Look at what is in the game folder. This does not find out the latest version.
    pub fn read(dir: &Path) -> Self {
        match game_folder(dir) {
            Ok(installed) => Self {
                installed: Some(installed),
                ..Self::default()
            },
            Err(problem) => Self {
                problem: Some(format!("{problem:#}")),
                install: Some(install_target(Some(dir.into())).map_err(|e| format!("{e:#}"))),
                ..Self::default()
            },
        }
    }

    pub fn install_target(&self) -> Option<InstallTarget> {
        self.install.as_ref()?.as_ref().ok().copied()
    }

    pub fn update_available(&self) -> bool {
        let installed = self.installed.as_ref().and_then(|i| i.version.as_ref());
        installed.is_some() && self.latest.is_some() && installed != self.latest.as_ref()
    }
}

/// Confirm that `dir` holds the Global release of the game, without checking every file.
pub fn game_folder(dir: &Path) -> Result<Installation> {
    ensure!(
        dir.is_absolute() && dir.is_dir(),
        "The folder {} does not exist.",
        dir.display()
    );
    ensure!(
        dir.join("ZenlessZoneZero.exe").is_file(),
        "This is not a Zenless Zone Zero folder. It has no ZenlessZoneZero.exe."
    );
    ensure!(
        dir.join("ZenlessZoneZero_Data").is_dir(),
        "This copy of the game is incomplete. It has no ZenlessZoneZero_Data folder."
    );
    installation(Some(dir.to_owned()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    /// Check every file, then offer to fix what is wrong without checking again.
    Check,
    Update,
    /// Fixing what a check found, once that is approved.
    Repair,
    /// Add the voice language at this position in `VOICES`.
    Voice(usize),
    /// Download the whole game into a new folder, or continue doing so.
    Install(NewInstall),
}
impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Self::Check => "Check",
            Self::Update => "Update",
            Self::Repair => "Repair",
            Self::Voice(_) => "Voice pack install",
            Self::Install(_) => "Install",
        }
    }
    pub fn verb(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Update => "update",
            Self::Repair => "repair",
            Self::Voice(_) => "voice pack",
            Self::Install(_) => "install",
        }
    }
    /// What applying this operation's plan does to the game.
    pub fn applying(self, report: &Report) -> Self {
        match self {
            Self::Check if outdated(report) => Self::Update,
            Self::Check => Self::Repair,
            other => other,
        }
    }
}

impl From<Operation> for Mode {
    fn from(value: Operation) -> Self {
        match value {
            // Repair plans before it asks, so declining makes it a plain check.
            Operation::Check | Operation::Repair => Self::Repair,
            Operation::Update | Operation::Voice(_) => Self::Update,
            Operation::Install(_) => Self::Install,
        }
    }
}

pub enum Event {
    Status(String, String),
    Plan(Report, mpsc::SyncSender<bool>),
    Done(Result<Outcome>),
}

pub fn start(
    dir: Option<PathBuf>,
    op: Operation,
    cancel: Cancellation,
) -> async_channel::Receiver<Event> {
    let (tx, rx) = async_channel::unbounded();
    thread::spawn(move || {
        let installing = matches!(op, Operation::Install(_));
        let options = match options(op, dir) {
            Ok(options) => options,
            Err(error) => {
                let _ = tx.send_blocking(Event::Done(Err(error)));
                return;
            }
        };
        let result = zenless_updater::run(
            options,
            cancel,
            |progress| {
                let (title, text) = match progress {
                Progress::Checking { latest_version, .. } if installing => ("Preparing the download".into(), format!("Version {latest_version}. Looking for data from an earlier download.")),
                Progress::Applying if installing => ("Starting the download".into(), "Files are verified as they arrive and put in place at the end.".into()),
                Progress::Fetching => ("Fetching release metadata".into(), "Contacting the official release service.".into()),
                Progress::Checking { installed_version,latest_version, .. } => ("Checking installed files".into(),format!("Installed: {}  /  Latest: {latest_version}. Checking the local files and reusable download data.",installed_version.as_deref().unwrap_or("Unknown"))),
                Progress::Applying => ("Installing official files".into(),"Keep the game closed. The updater is verifying and replacing official files.".into()),
            };
                let _ = tx.send_blocking(Event::Status(title, text));
            },
            |report| Ok(request_confirmation(&tx, report.clone())),
        );
        let _ = tx.send_blocking(Event::Done(result));
    });
    rx
}

fn options(op: Operation, dir: Option<PathBuf>) -> Result<Options> {
    let mut options = Options::new(op.into(), dir);
    match op {
        Operation::Voice(index) => {
            // The updater maintains exactly the languages it is given, so keep the others.
            options.voice = installation(options.game_dir.clone())?.voice_packs;
            let added = VOICES[index].0;
            if !options.voice.iter().any(|voice| voice == added) {
                options.voice.push(added.to_owned());
            }
        }
        Operation::Install(new) => {
            options.full = new.full;
            let chosen = VOICES.iter().zip(new.voices).filter(|(_, chosen)| *chosen);
            options.voice = chosen.map(|((code, _), _)| (*code).to_owned()).collect();
        }
        _ => {}
    }
    Ok(options)
}

fn request_confirmation(tx: &Sender<Event>, plan: Report) -> bool {
    let (answer, rx) = mpsc::sync_channel(1);
    tx.send_blocking(Event::Plan(plan, answer)).is_ok() && rx.recv().unwrap_or(false)
}

/// The installed version is known and is not the latest.
pub fn outdated(report: &Report) -> bool {
    report
        .installed_version
        .as_ref()
        .is_some_and(|installed| *installed != report.latest_version)
}

/// Changed files are staged in full before they replace the old ones, plus a 64 MiB reserve.
pub fn space_needed(report: &Report) -> u64 {
    report.staging_bytes.saturating_add(64 << 20)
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
            let plan = Report {
                latest_version: "3.1.0".into(),
                ..Report::default()
            };
            let worker = thread::spawn(move || request_confirmation(&tx, plan));
            let Event::Plan(plan, reply) = rx.recv_blocking().unwrap() else {
                panic!("missing plan")
            };
            assert_eq!(plan.latest_version, "3.1.0");
            reply.send(decision).unwrap();
            assert_eq!(worker.join().unwrap(), decision);
        }
    }

    #[test]
    fn lost_ui_never_confirms() {
        let (tx, rx) = async_channel::unbounded();
        let worker = thread::spawn(move || request_confirmation(&tx, Report::default()));
        let event = rx.recv_blocking().unwrap();
        drop(event);
        assert!(!worker.join().unwrap());
        let (tx, rx) = async_channel::unbounded();
        drop(rx);
        assert!(!request_confirmation(&tx, Report::default()));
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
