//! Optional native Linux frontend. The existing updater remains the sole writer of game files.
mod artwork;
mod backend;
mod catalog;
mod install;
mod launch;
mod manage;
mod proton;
mod self_update;
mod text_input;
mod transfer;
mod ui;
mod xxmi;
use backend::{Cancellation, Event, Operation, Outcome, Report, Settings};
use gpui::{
    App, Bounds, Context, PathPromptOptions, QuitMode, TitlebarOptions, Window, WindowBounds,
    WindowOptions, prelude::*, px, size,
};
use gpui_platform::application;
use std::time::{Duration, Instant};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
};
use transfer::Transfer;

#[derive(Copy, Clone, Eq, PartialEq)]
enum Page {
    Home,
    General,
    Proton,
    Downloads,
    Zzmi,
    Status,
}

#[derive(Copy, Clone)]
enum Action {
    Run(Operation),
    Folder,
    Shortcut,
    Play,
    Manager,
    Yes,
    No,
    Stop,
    Page(Page),
    Pause(bool),
    Runner,
    Prefix,
    /// Choose an existing XXMI folder.
    Xxmi,
    /// Download and set up XXMI and ZZMI, or finish setting up the chosen folder.
    SetupZzmi,
    /// Use the detected XXMI folder at this index.
    UseXxmi(usize),
    ToggleZzmi,
    ToggleShaderCache,
    ToggleDx12,
    ToggleArtwork,
    ToggleAnimation,
    ToggleAutoUpdate,
    CheckLauncher,
    InstallLauncher,
    /// Add the variable typed in the environment field.
    AddEnv,
    /// Remove the environment variable at this position (in name order).
    RemoveEnv(usize),
    Official,
    Minimize,
    Close,
    /// Select the detected Proton build at this index.
    Tool(usize),
    Rescan,
    /// Open (or retry, or close) a download provider.
    Provider(usize),
    /// Install this release of the open provider.
    Install(usize),
    /// Update the detected Proton build at this index.
    Update(usize),
    /// Ask to remove the detected Proton build at this index.
    Uninstall(usize),
    ConfirmUninstall,
    KeepTool,
    CancelJob,
}
gpui::actions!(zenless_launcher, [TabNext, TabPrevious]);

struct Launcher {
    focus: gpui::FocusHandle,
    artwork: artwork::Artwork,
    update: self_update::State,
    config: Settings,
    page: Page,
    transfer: Option<Transfer>,
    monitor: Option<gpui::Task<()>>,
    busy: Option<Operation>,
    cancellation: Option<Cancellation>,
    selecting: bool,
    close_blocked: bool,
    external_pending: bool,
    prompt: Option<(String, mpsc::SyncSender<bool>)>,
    report: Option<Report>,
    headline: String,
    note: String,
    /// Detected Proton builds; `None` until the first scan finishes.
    tools: Option<Vec<proton::Tool>>,
    scan: Scan,
    provider: Option<usize>,
    releases: HashMap<usize, Result<Vec<catalog::Release>, String>>,
    loading: HashSet<usize>,
    /// The one install, update or removal running at a time.
    job: Option<manage::Job>,
    /// A build awaiting confirmation before it is deleted.
    confirm_remove: Option<PathBuf>,
    /// XXMI folders found on this computer.
    xxmi_found: Vec<PathBuf>,
    /// The chosen XXMI folder's state, or why it cannot be used.
    xxmi_status: Option<Result<xxmi::Status, String>>,
    /// Launch arguments as typed, saved whenever they parse.
    args_input: gpui::Entity<text_input::TextInput>,
    /// Why the typed launch arguments cannot be used, if they cannot.
    args_error: Option<String>,
    /// A new `NAME=value` environment variable.
    env_input: gpui::Entity<text_input::TextInput>,
    env_error: Option<String>,
    _inputs: [gpui::Subscription; 2],
}

#[derive(Copy, Clone, Eq, PartialEq)]
enum Scan {
    Idle,
    Running,
    Queued,
}

impl Launcher {
    fn new(cx: &mut Context<Self>) -> Self {
        let mut note = String::new();
        let config = Settings::load().unwrap_or_else(|err| {
            note = format!("Cannot load settings: {err}. Using defaults.");
            Settings::default()
        });
        let args_input = cx.new(|cx| {
            text_input::TextInput::new(
                xxmi::join_args(&config.launch_args),
                "Example: -screen-fullscreen 0",
                cx,
            )
        });
        let env_input = cx.new(|cx| text_input::TextInput::new("", "NAME=value, then Enter", cx));
        let inputs = [
            cx.subscribe(&args_input, |this, input, event, cx| {
                if matches!(event, text_input::InputEvent::Changed) {
                    let line = input.read(cx).text().to_owned();
                    this.set_launch_args(&line, cx);
                }
            }),
            cx.subscribe(&env_input, |this, _, event, cx| {
                if matches!(event, text_input::InputEvent::Submitted) {
                    this.add_env(cx);
                }
            }),
        ];
        let mut launcher = Self {
            focus: cx.focus_handle(),
            artwork: artwork::Artwork::default(),
            update: self_update::State::Idle,
            config,
            page: if note.is_empty() {
                Page::Home
            } else {
                Page::General
            },
            transfer: None,
            monitor: None,
            busy: None,
            cancellation: None,
            selecting: false,
            close_blocked: false,
            external_pending: false,
            prompt: None,
            report: None,
            headline: "Ready to check".into(),
            note,
            tools: None,
            scan: Scan::Idle,
            provider: None,
            releases: HashMap::new(),
            loading: HashSet::new(),
            job: None,
            confirm_remove: None,
            xxmi_found: Vec::new(),
            xxmi_status: None,
            args_input,
            args_error: None,
            env_input,
            env_error: None,
            _inputs: inputs,
        };
        launcher.rescan(cx);
        launcher.refresh_xxmi();
        launcher.load_artwork(cx);
        if launcher.config.launcher.auto_update && launcher.page == Page::Home {
            launcher.check_launcher(cx);
        }
        launcher
    }

    fn free(&self) -> bool {
        self.busy.is_none() && !self.selecting && !self.external_pending
    }

    fn choose(&mut self, action: Action, cx: &mut Context<Self>) {
        let file = matches!(action, Action::Shortcut | Action::Runner);
        let title = match action {
            Action::Shortcut => "Choose a trusted official launcher .desktop shortcut",
            Action::Runner => "Select a trusted Proton executable",
            Action::Prefix => "Choose a Proton compatibility data directory (parent of pfx)",
            Action::Xxmi => "Choose your XXMI folder (it holds Resources and the XXMI config)",
            _ => "Choose your existing game installation",
        };
        self.selecting = true;
        cx.notify();
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: file,
            directories: !file,
            multiple: false,
            prompt: Some(title.into()),
        });
        cx.spawn(async move |this, cx| {
            let result = chosen.await;
            // Proton checks start Wine briefly, so keep them off the UI thread.
            let runner_check = match (&result, action) {
                (Ok(Ok(Some(paths))), Action::Runner) if !paths.is_empty() => {
                    let path = paths[0].clone();
                    Some(
                        cx.background_executor()
                            .spawn(async move { paths::ensure_proton(&path) })
                            .await,
                    )
                }
                _ => None,
            };
            let _ = this.update(cx, |this, cx| {
                this.selecting = false;
                match result {
                    Ok(Ok(Some(mut paths))) if !paths.is_empty() => {
                        let mut path = paths.remove(0);
                        let valid = match action {
                            Action::Shortcut => backend::official_shortcut(&path),
                            Action::Runner => runner_check
                                .unwrap_or_else(|| paths::ensure_proton(&path))
                                .map(|resolved| path = resolved),
                            Action::Xxmi => {
                                path = xxmi::root_of(&path);
                                xxmi::inspect(&path).map(|_| ())
                            }
                            _ => paths::ensure_dir(&path),
                        };
                        if let Err(err) = valid {
                            this.note = err.to_string();
                            cx.notify();
                            return;
                        }
                        let mut next = this.config.clone();
                        match action {
                            Action::Shortcut => next.official_shortcut = Some(path),
                            Action::Runner => next.proton = Some(path),
                            Action::Prefix => next.prefix = Some(path),
                            Action::Xxmi => {
                                // Checks the game folder in XXMI and installs ZZMI if missing.
                                this.adopt_xxmi(path, cx);
                                return;
                            }
                            _ => next.game_dir = Some(path),
                        }
                        match next.save() {
                            Ok(()) => {
                                this.config = next;
                                if matches!(action, Action::Folder) {
                                    this.report = None;
                                    this.headline = "Ready to check".into();
                                }
                                this.note = "Selection saved.".into();
                            }
                            Err(e) => this.note = format!("Could not save settings: {e}"),
                        }
                    }
                    Ok(Err(e)) => this.note = format!("Cannot open file chooser: {e}"),
                    Err(_) => this.note = "File chooser closed unexpectedly.".into(),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run(&mut self, op: Operation, cx: &mut Context<Self>) {
        self.page = Page::Status;
        self.busy = Some(op);
        self.report = None;
        self.headline = if op == Operation::Check {
            "Checking installation".into()
        } else {
            format!("Preparing {} plan", op.verb())
        };
        self.note = "Scanning installed files. This can take several minutes.".into();
        cx.notify();
        let cancel = Cancellation::default();
        let events = backend::start(self.config.game_dir.clone(), op, cancel.clone());
        if op != Operation::Check {
            self.monitor = Some(cx.spawn(async move |view, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    if view.update(cx, Launcher::poll_download).is_err() {
                        break;
                    }
                }
            }));
        }
        self.cancellation = Some(cancel);
        cx.spawn(async move |view, cx| {
            while let Ok(event) = events.recv().await {
                let finished = matches!(&event, Event::Done(_));
                if view
                    .update(cx, |state, cx| {
                        state.handle(event, op);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
                if finished { return; }
            }
            // A worker panic must not strand the window in a busy/uncancellable state.
            let _ = view.update(cx, |s, cx| {
                if s.busy.take().is_some() {
                    s.prompt = None;
                    s.page=Page::Status;
                    s.close_blocked=false;
                    s.cancellation = None;
                    s.monitor=None;
                    s.transfer=None;
                    s.headline = "Updater interrupted".into();
                    s.note = "The worker stopped without returning a result. Run Check files before retrying.".into();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn handle(&mut self, event: Event, op: Operation) {
        match event {
            Event::Status(title, text) => {
                if self.cancellation.is_some() {
                    self.headline = title;
                    self.note = text;
                }
            }
            Event::Plan(text, reply) => {
                if self.cancellation.is_none() {
                    let _ = reply.try_send(false);
                } else {
                    self.headline = format!("Review {} plan", op.verb());
                    self.note =
                        "Keep the game closed. The updater will replace changed game files.".into();
                    self.prompt = Some((text, reply));
                }
            }
            Event::Done(result) => {
                self.prompt = None;
                self.page = Page::Status;
                self.busy = None;
                self.close_blocked = false;
                self.monitor = None;
                self.transfer = None;
                let stopped = self.cancellation.take().is_none();
                match result {
                    Ok(Outcome::Checked(r)) => {
                        self.headline = if r.needs_update {
                            "Changes available"
                        } else {
                            "Up to date"
                        }
                        .into();
                        self.note = "Check complete. No game files were changed.".into();
                        self.report = Some(r);
                    }
                    Ok(Outcome::Applied(r)) => {
                        self.headline = format!("{} complete", op.name());
                        self.note = format!(
                            "Verified installation at {}. Check again for a fresh report.",
                            r.latest_version
                        );
                    }
                    Ok(Outcome::Unchanged(r)) => {
                        self.headline = "No changes needed".into();
                        self.note = format!("Installation matches {}.", r.latest_version);
                    }
                    Ok(Outcome::Declined(_)) => {
                        self.headline = "Plan declined".into();
                        self.note = "The plan was not applied.".into();
                    }
                    Err(e) => {
                        self.headline = if stopped {
                            "Operation stopped".into()
                        } else {
                            format!("{} failed", op.name())
                        };
                        self.note = if stopped
                            && op != Operation::Check
                            && e.root_cause().to_string().starts_with("Interrupted")
                        {
                            format!("Run {} again to reuse verified download data.", op.name())
                        } else {
                            format!("{e:#}")
                        };
                    }
                }
            }
        }
    }

    fn poll_download(&mut self, cx: &mut Context<Self>) {
        let progress = self.cancellation.as_ref().and_then(Cancellation::download);
        if let Some(p) = progress.filter(|p| p.total > 0) {
            self.transfer
                .get_or_insert_with(Transfer::default)
                .sample(p, Instant::now());
            cx.notify();
        } else if self.transfer.take().is_some() {
            self.page = Page::Status;
            self.headline = "Verifying and installing".into();
            self.note = "Keep the game closed until verification finishes.".into();
            cx.notify();
        }
    }

    fn launch(&mut self, action: Action, cx: &mut Context<Self>) {
        let config = self.config.clone();
        let playing = matches!(action, Action::Play)
            && (config.official_shortcut.is_none()
                || config.proton.is_some()
                || config.zzmi_enabled);
        if playing {
            self.page = Page::Status;
            self.headline = "Game running".into();
            self.note = "Waiting for the game to exit.".into();
        }
        self.external_pending = true;
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut command = match action {
                        Action::Manager => {
                            let root = config
                                .xxmi_root()
                                .ok_or_else(|| anyhow::anyhow!("Set up ZZMI first."))?;
                            let mods = xxmi::inspect(&root)?.mods;
                            std::fs::create_dir_all(&mods)?;
                            let mut cmd = Command::new("gio");
                            cmd.arg("open").arg(mods);
                            cmd
                        }
                        Action::Official => config.shortcut_command()?,
                        _ => {
                            if config.zzmi_enabled
                                && let Some(root) = config.xxmi_root()
                            {
                                // The game folder may have changed since setup.
                                xxmi::configure(
                                    &root,
                                    &config.game_path()?,
                                    &config.xxmi_options(),
                                )?;
                            }
                            let mut cmd = config.play_command()?;
                            if playing {
                                return config.run_game(&mut cmd);
                            }
                            cmd
                        }
                    };
                    let status = command.stdin(Stdio::null()).status()?;
                    anyhow::ensure!(
                        status.success(),
                        "Launch failed ({status}). Check your executable and settings."
                    );
                    Ok::<(), anyhow::Error>(())
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.external_pending = false;
                this.refresh_xxmi();
                if let Err(err) = result {
                    this.page = Page::Status;
                    this.headline = "Could not launch".into();
                    this.note = err.to_string();
                } else if playing {
                    this.page = Page::Home;
                    this.note.clear();
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn act(&mut self, a: Action, window: &mut Window, cx: &mut Context<Self>) {
        match a {
            Action::Minimize => {
                window.minimize_window();
                return;
            }
            Action::Close => {
                if self.busy.is_none() && self.job.is_none() {
                    window.remove_window();
                } else {
                    self.close_blocked = true;
                    cx.notify();
                }
                return;
            }
            Action::CancelJob => {
                if let Some(job) = &self.job {
                    job.progress.cancel();
                }
                return;
            }
            Action::Pause(paused) => {
                self.close_blocked = false;
                if let Some(control) = &self.cancellation {
                    let _ = control.set_paused(paused);
                    self.poll_download(cx);
                }
                return;
            }
            _ => {}
        }
        if matches!(a, Action::Stop) {
            if let Some(cancel) = self.cancellation.take() {
                cancel.cancel();
            }
            if let Some((_, reply)) = self.prompt.take() {
                let _ = reply.try_send(false);
            }
            self.transfer = None;
            self.monitor = None;
            self.page = Page::Status;
            self.close_blocked = false;
            self.headline = "Stopping".into();
            self.note = "Waiting for a safe stopping point.".into();
            cx.notify();
            return;
        }
        if matches!(a, Action::Yes | Action::No) {
            if let Some((_, reply)) = self.prompt.take() {
                let yes = matches!(a, Action::Yes);
                let _ = reply.try_send(yes);
                self.headline = if yes {
                    "Applying verified plan"
                } else {
                    "Declining plan"
                }
                .into();
                self.note = if yes {
                    "Leave the game closed while the updater finishes."
                } else {
                    "Waiting for the updater to exit."
                }
                .into();
                cx.notify();
            }
        } else if self.free()
            || (self.transfer.is_some()
                && !self.selecting
                && matches!(
                    a,
                    Action::Page(Page::Home | Page::Proton | Page::Downloads | Page::Zzmi)
                        | Action::Tool(_)
                        | Action::Rescan
                        | Action::Provider(_)
                        | Action::Install(_)
                        | Action::Update(_)
                        | Action::Uninstall(_)
                        | Action::ConfirmUninstall
                        | Action::KeepTool
                        | Action::Runner
                        | Action::Prefix
                        | Action::ToggleZzmi
                        | Action::ToggleShaderCache
                        | Action::Xxmi
                        | Action::SetupZzmi
                        | Action::UseXxmi(_)
                ))
        {
            self.configure_or_run(a, cx);
        }
    }

    fn configure_or_run(&mut self, a: Action, cx: &mut Context<Self>) {
        match a {
            Action::Run(op) => self.run(op, cx),
            Action::Folder | Action::Shortcut | Action::Runner | Action::Prefix | Action::Xxmi => {
                self.choose(a, cx);
            }
            Action::Page(page) => {
                self.page = if page == Page::Home && self.busy.is_some() {
                    Page::Status
                } else {
                    page
                };
                self.note.clear();
                self.report = None;
                if page == Page::Proton {
                    self.rescan(cx);
                }
                if page == Page::Zzmi {
                    self.refresh_xxmi();
                }
                cx.notify();
            }
            Action::Tool(index) => {
                if let Some(tool) = self.tools.as_ref().and_then(|t| t.get(index))
                    && tool.usable()
                {
                    let (proton, name) = (tool.proton(), tool.name.clone());
                    self.use_runner(proton, &name);
                }
                cx.notify();
            }
            Action::Rescan => {
                self.rescan(cx);
                cx.notify();
            }
            Action::Provider(index) => self.open_provider(index, cx),
            Action::Install(index) => self.start_install(index, cx),
            Action::Update(index) => self.start_update(index, cx),
            Action::Uninstall(index) => {
                self.confirm_remove = self
                    .tools
                    .as_ref()
                    .and_then(|t| t.get(index))
                    .filter(|t| t.removable)
                    .map(|t| t.dir.clone());
                cx.notify();
            }
            Action::ConfirmUninstall => self.start_remove(cx),
            Action::KeepTool => {
                self.confirm_remove = None;
                cx.notify();
            }
            Action::Play if self.config.zzmi_enabled && self.config.xxmi.is_none() => {
                self.page = Page::Zzmi;
                self.ensure_zzmi(cx);
                if self.job.is_some() {
                    self.note = "Setting up ZZMI. Press Play again when it is ready.".into();
                }
                cx.notify();
            }
            Action::Play
                if self.config.runner().is_none()
                    && (self.config.official_shortcut.is_none() || self.config.zzmi_enabled) =>
            {
                self.page = Page::Proton;
                self.note = "Choose a Proton executable to play.".into();
                cx.notify();
            }
            Action::Play | Action::Manager | Action::Official => self.launch(a, cx),
            Action::ToggleZzmi => {
                let mut next = self.config.clone();
                next.zzmi_enabled = !next.zzmi_enabled;
                if let Err(err) = next.save() {
                    self.page = Page::Zzmi;
                    self.note = err.to_string();
                } else {
                    self.config = next;
                    self.note.clear();
                    if self.config.zzmi_enabled {
                        self.ensure_zzmi(cx);
                    }
                }
                cx.notify();
            }
            Action::SetupZzmi => self.ensure_zzmi(cx),
            Action::ToggleArtwork | Action::ToggleAnimation => self.launcher_option(a, cx),
            Action::CheckLauncher => self.check_launcher(cx),
            Action::InstallLauncher => self.install_launcher(cx),
            Action::ToggleAutoUpdate => self.toggle_auto_update(cx),
            Action::ToggleShaderCache
            | Action::ToggleDx12
            | Action::AddEnv
            | Action::RemoveEnv(_) => self.game_option(a, cx),
            Action::UseXxmi(index) => {
                if let Some(root) = self.xxmi_found.get(index).cloned() {
                    self.adopt_xxmi(root, cx);
                }
            }
            _ => {}
        }
    }
}

impl Launcher {
    fn launcher_option(&mut self, a: Action, cx: &mut Context<Self>) {
        let mut next = self.config.clone();
        match a {
            Action::ToggleArtwork => next.launcher.refresh_artwork = !next.launcher.refresh_artwork,
            Action::ToggleAnimation => {
                next.launcher.animate_artwork = !next.launcher.animate_artwork;
            }
            _ => return,
        }
        self.save_settings(next, cx);
        self.load_artwork(cx);
    }

    fn game_option(&mut self, a: Action, cx: &mut Context<Self>) {
        match a {
            Action::ToggleShaderCache => {
                let mut next = self.config.clone();
                next.shader_cache = !next.shader_cache;
                self.save_settings(next, cx);
                self.apply_xxmi_options();
            }
            Action::ToggleDx12 => {
                let mut next = self.config.clone();
                next.dx12 = !next.dx12;
                self.save_settings(next, cx);
            }
            Action::AddEnv => self.add_env(cx),
            Action::RemoveEnv(index) => {
                let mut next = self.config.clone();
                if let Some(name) = next.environment.keys().nth(index).cloned() {
                    next.environment.remove(&name);
                    self.save_settings(next, cx);
                }
            }
            _ => {}
        }
    }

    fn save_settings(&mut self, next: Settings, cx: &mut Context<Self>) {
        match next.save() {
            Ok(()) => self.config = next,
            Err(e) => self.note = format!("Could not save settings: {e}"),
        }
        cx.notify();
    }

    /// Let XXMI pick up launcher choices now, rather than at the next Play.
    fn apply_xxmi_options(&mut self) {
        let (Some(root), Ok(game)) = (self.config.xxmi_root(), self.config.game_path()) else {
            return;
        };
        if xxmi::inspect(&root).is_ok()
            && let Err(e) = xxmi::configure(&root, &game, &self.config.xxmi_options())
        {
            self.note = format!("Could not update XXMI's settings: {e:#}");
        }
    }

    fn set_launch_args(&mut self, line: &str, cx: &mut Context<Self>) {
        match xxmi::split_args(line) {
            Ok(args) => {
                self.args_error = None;
                if args != self.config.launch_args {
                    let mut next = self.config.clone();
                    next.launch_args = args;
                    self.save_settings(next, cx);
                    if self.config.zzmi_enabled {
                        self.apply_xxmi_options();
                    }
                }
            }
            Err(problem) => self.args_error = Some(problem),
        }
        cx.notify();
    }

    fn add_env(&mut self, cx: &mut Context<Self>) {
        let entry = self.env_input.read(cx).text().to_owned();
        let Some((name, value)) = entry.split_once('=') else {
            self.env_error = Some("Write it as NAME=value.".into());
            cx.notify();
            return;
        };
        let name = name.trim();
        let valid = name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            self.env_error = Some(
                "Names use letters, digits and underscores, and cannot start with a digit.".into(),
            );
            cx.notify();
            return;
        }
        let mut next = self.config.clone();
        next.environment.insert(name.to_owned(), value.to_owned());
        self.env_error = None;
        self.save_settings(next, cx);
        self.env_input
            .update(cx, |input, cx| input.set_text("", cx));
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        if let Some(control) = &self.cancellation {
            control.cancel();
        }
    }
}

// Validate user selections without creating or probing a game installation.
mod paths {
    use std::path::Path;
    pub fn ensure_file(path: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(
            path.is_absolute() && path.is_file(),
            "Select an existing executable"
        );
        Ok(())
    }
    pub fn ensure_dir(path: &Path) -> anyhow::Result<()> {
        anyhow::ensure!(
            path.is_absolute() && path.is_dir(),
            "Select an existing absolute directory"
        );
        Ok(())
    }
    /// A hand-picked runner must be the `proton` script of a usable Proton build.
    pub fn ensure_proton(path: &Path) -> anyhow::Result<std::path::PathBuf> {
        ensure_file(path)?;
        anyhow::ensure!(
            path.file_name().is_some_and(|n| n == "proton"),
            "Select the file named proton inside a Proton folder."
        );
        let path = crate::proton::resolved(path);
        let dir = path.parent().unwrap_or(Path::new("/"));
        let label = dir.file_name().unwrap_or_default().to_string_lossy();
        crate::proton::check(dir, &label)
            .map_err(|problem| anyhow::anyhow!("This Proton build cannot be used. {problem}"))?;
        Ok(path)
    }
}

fn main() {
    application()
        .with_assets(ui::Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(open_main_window);
}

fn open_main_window(cx: &mut App) {
    cx.bind_keys([
        gpui::KeyBinding::new("tab", TabNext, None),
        gpui::KeyBinding::new("shift-tab", TabPrevious, None),
    ]);
    text_input::bind_keys(cx);
    let width = cx.primary_display().map_or(1280., |screen| {
        let size = screen.bounds().size;
        (0.94 * f32::from(size.width).min(f32::from(size.height) * 16. / 9.)).min(1280.)
    });
    let bounds = Bounds::centered(None, size(px(width), px(width * 9. / 16.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(800.), px(500.))),
        window_decorations: Some(gpui::WindowDecorations::Client),
        titlebar: Some(TitlebarOptions {
            appears_transparent: true,
            title: Some("Zenless launcher".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        let view = cx.new(Launcher::new);
        view.update(cx, |_, cx| {
            cx.observe_window_activation(window, Launcher::update_playback)
                .detach();
            cx.observe_window_visibility(window, |this, _, w, cx| this.update_playback(w, cx))
                .detach();
        });
        let focus = view.read(cx).focus.clone();
        window.focus(&focus, cx);
        let weak = view.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |state, cx| {
                if state.busy.is_none() && state.job.is_none() {
                    return true;
                }
                state.close_blocked = true;
                cx.notify();
                false
            })
            .unwrap_or(true)
        });
        view
    })
    .detach_and_log_err(cx);
    cx.activate(true);
}
