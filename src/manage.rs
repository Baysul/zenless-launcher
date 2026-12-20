//! Launcher state changes for Proton builds: scanning, release lookups, and the one
//! install, update or removal that may run at a time.
use crate::{Launcher, Page, catalog, install, proton, xxmi};
use gpui::Context;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobKind {
    Install,
    Update,
    Remove,
    /// Installing or preparing XXMI and ZZMI.
    Setup,
}

pub struct Job {
    pub kind: JobKind,
    /// What the job is about: a release tag to install, or the build being changed.
    pub title: String,
    /// The build folder being updated or removed.
    pub target: Option<PathBuf>,
    pub progress: Arc<install::Progress>,
    _poll: gpui::Task<()>,
}

impl Launcher {
    /// Look for installed Proton builds off the UI thread (each gets a short Wine probe).
    pub(crate) fn rescan(&mut self, cx: &mut Context<Self>) {
        if self.scan != crate::Scan::Idle {
            // Results may predate a change on disk (such as an install), so scan again after.
            self.scan = crate::Scan::Queued;
            return;
        }
        self.scan = crate::Scan::Running;
        let scan = cx.background_executor().spawn(async { proton::discover() });
        cx.spawn(async move |this, cx| {
            let tools = scan.await;
            let _ = this.update(cx, |this, cx| {
                this.tools = Some(tools);
                let queued = this.scan == crate::Scan::Queued;
                this.scan = crate::Scan::Idle;
                if queued {
                    this.rescan(cx);
                } else if matches!(this.page, Page::Proton | Page::Downloads) {
                    this.check_updates(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Fetch release lists for the forks that installed builds came from (once per session).
    fn check_updates(&mut self, cx: &mut Context<Self>) {
        let mut providers: Vec<usize> = self
            .tools
            .iter()
            .flatten()
            .filter(|t| t.removable)
            .filter_map(|t| t.source.as_ref().map(|s| s.provider))
            .collect();
        providers.sort_unstable();
        providers.dedup();
        for provider in providers {
            if !matches!(self.releases.get(&provider), Some(Ok(_))) {
                self.fetch_releases(provider, cx);
            }
        }
    }

    /// A newer release for an installed build, once its fork's releases are known.
    pub(crate) fn update_for(&self, tool: &proton::Tool) -> Option<&catalog::Release> {
        let source = tool.source.as_ref().filter(|_| tool.removable)?;
        let releases = self.releases.get(&source.provider)?.as_ref().ok()?;
        catalog::newer(source, tool.built, releases)
    }

    pub(crate) fn current_runner(&self) -> Option<PathBuf> {
        self.config.runner().map(|p| proton::resolved(&p))
    }

    pub(crate) fn use_runner(&mut self, proton: PathBuf, name: &str) {
        let mut next = self.config.clone();
        next.proton = Some(proton);
        match next.save() {
            Ok(()) => {
                self.config = next;
                // The selected row already confirms the choice on the Proton page.
                self.note = if self.page == Page::Proton {
                    String::new()
                } else {
                    format!("Using {name}.")
                };
            }
            Err(e) => self.note = format!("Could not save settings: {e}"),
        }
    }

    pub(crate) fn open_provider(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= catalog::PROVIDERS.len() {
            return;
        }
        let cached = matches!(self.releases.get(&index), Some(Ok(_)));
        if self.provider == Some(index) && cached {
            self.provider = None;
            cx.notify();
            return;
        }
        self.provider = Some(index);
        cx.notify();
        if !cached {
            self.fetch_releases(index, cx);
        }
    }

    fn fetch_releases(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.loading.insert(index) {
            return;
        }
        self.releases.remove(&index);
        let (tx, rx) = async_channel::bounded(1);
        thread::spawn(move || {
            let result =
                catalog::releases(&catalog::PROVIDERS[index]).map_err(|e| format!("{e:#}"));
            let _ = tx.send_blocking(result);
        });
        cx.spawn(async move |this, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err("The release lookup stopped unexpectedly.".into()));
            let _ = this.update(cx, |this, cx| {
                this.releases.insert(index, result);
                this.loading.remove(&index);
                cx.notify();
            });
        })
        .detach();
    }

    /// Run `work` on its own thread with shared progress, then `done` on the UI thread.
    fn run_job<T: Send + 'static>(
        &mut self,
        kind: JobKind,
        title: String,
        target: Option<PathBuf>,
        work: impl FnOnce(&install::Progress) -> anyhow::Result<T> + Send + 'static,
        done: impl FnOnce(&mut Self, anyhow::Result<T>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let progress = Arc::new(install::Progress::default());
        let (tx, rx) = async_channel::bounded(1);
        {
            let progress = progress.clone();
            thread::spawn(move || {
                let _ = tx.send_blocking(work(&progress));
            });
        }
        let poll = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        self.job = Some(Job {
            kind,
            title,
            target,
            progress,
            _poll: poll,
        });
        self.note.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("The task stopped unexpectedly.")));
            let _ = this.update(cx, |this, cx| {
                this.job = None;
                done(this, result, cx);
                this.rescan(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Refuse a second job, or a change to the build a running game is using.
    fn can_start(&mut self, changes: Option<&Path>, cx: &mut Context<Self>) -> bool {
        let blocked = if self.job.is_some() {
            Some("Wait for the current Proton task to finish.")
        } else if self.external_pending
            && changes.is_some_and(|dir| self.current_runner() == Some(dir.join("proton")))
        {
            Some("Close the game before changing the Proton build it uses.")
        } else {
            None
        };
        if let Some(reason) = blocked {
            self.note = reason.into();
            cx.notify();
        }
        blocked.is_none()
    }

    pub(crate) fn start_install(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(provider) = self.provider else {
            return;
        };
        let Some(release) = self
            .releases
            .get(&provider)
            .and_then(|r| r.as_ref().ok())
            .and_then(|list| list.get(index))
            .cloned()
        else {
            return;
        };
        if !self.can_start(None, cx) {
            return;
        }
        let Some(tools_dir) = proton::user_tools_dir() else {
            self.note = "Cannot find a Steam installation to install into.".into();
            cx.notify();
            return;
        };
        self.run_job(
            JobKind::Install,
            release.tag.clone(),
            None,
            move |progress| {
                let provider = &catalog::PROVIDERS[provider];
                install::install(provider, &release, &release.asset, &tools_dir, progress)
            },
            |this, result, _| match result {
                Ok(dir) => {
                    let name = folder_name(&dir);
                    this.use_runner(dir.join("proton"), &name);
                    if this.config.proton.as_deref() == Some(&dir.join("proton")) {
                        this.note = format!("Installed {name}. It is now selected.");
                    }
                }
                Err(e) => this.note = format!("{e:#}"),
            },
            cx,
        );
    }

    pub(crate) fn start_update(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tool) = self.tools.as_ref().and_then(|t| t.get(index)).cloned() else {
            return;
        };
        let (Some(source), Some(release)) = (tool.source.clone(), self.update_for(&tool).cloned())
        else {
            return;
        };
        if !self.can_start(Some(&tool.dir), cx) {
            return;
        }
        let selected = self.current_runner() == Some(tool.proton());
        // Steam refers to versioned builds by folder, so keep one that games still use.
        let keep_old = tool.steam_use.describe().is_some();
        let dir = tool.dir.clone();
        let tag = release.tag.clone();
        self.run_job(
            JobKind::Update,
            tool.name.clone(),
            Some(tool.dir.clone()),
            move |progress| install::update(&dir, &source, &release, keep_old, progress),
            move |this, result, _| match result {
                Ok(updated) => {
                    let moved = updated.dir != tool.dir;
                    if selected && moved {
                        this.use_runner(updated.dir.join("proton"), &folder_name(&updated.dir));
                    }
                    let new = folder_name(&updated.dir);
                    this.note = match (moved, updated.removed_old) {
                        (false, _) => format!("Updated {} to {tag}.", tool.name),
                        (true, true) => format!("Updated to {new} and removed {}.", tool.name),
                        (true, false) => format!(
                            "Installed {new}. Kept {} because {}",
                            tool.name,
                            tool.steam_use
                                .describe()
                                .unwrap_or_else(|| "it could not be removed.".into())
                                .to_lowercase()
                        ),
                    };
                }
                Err(e) => this.note = format!("{e:#}"),
            },
            cx,
        );
    }

    pub(crate) fn start_remove(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = self.confirm_remove.take() else {
            return;
        };
        let Some(tool) = self
            .tools
            .iter()
            .flatten()
            .find(|t| t.dir == dir && t.removable)
            .cloned()
        else {
            cx.notify();
            return;
        };
        if !self.can_start(Some(&tool.dir), cx) {
            return;
        }
        let selected = self.current_runner() == Some(tool.proton());
        self.run_job(
            JobKind::Remove,
            tool.name.clone(),
            Some(tool.dir.clone()),
            move |progress| install::remove(&dir, progress),
            move |this, result, _| match result {
                Ok(()) => {
                    this.note = format!("Removed {}.", tool.name);
                    if selected {
                        let mut next = this.config.clone();
                        next.proton = None;
                        if next.save().is_ok() {
                            this.config = next;
                            this.note.push_str(if this.config.runner().is_some() {
                                " Proton Experimental is used until you choose another build."
                            } else {
                                " Choose another build to play."
                            });
                        }
                    }
                }
                Err(e) => this.note = format!("{e:#}"),
            },
            cx,
        );
    }
}

impl Launcher {
    /// Re-read the chosen XXMI folder and look for others (both cheap file checks).
    pub(crate) fn refresh_xxmi(&mut self) {
        self.xxmi_status = self
            .config
            .xxmi_root()
            .map(|root| xxmi::inspect(&root).map_err(|e| e.to_string()));
        let current = self.config.xxmi_root().map(|r| proton::resolved(&r));
        self.xxmi_found = xxmi::find_existing(self.config.compat_dir().ok().as_deref())
            .into_iter()
            .filter(|root| Some(proton::resolved(root)) != current)
            .collect();
    }

    /// Make ZZMI playable without questions: keep a working folder, otherwise use an XXMI
    /// install found on this computer, otherwise download XXMI and ZZMI.
    pub(crate) fn ensure_zzmi(&mut self, cx: &mut Context<Self>) {
        self.refresh_xxmi();
        match (self.config.xxmi_root(), &self.xxmi_status) {
            (Some(_), Some(Ok(status))) if status.zzmi_installed => {}
            (Some(root), Some(Ok(_))) => self.start_setup(root, cx),
            _ => {
                let found = self.xxmi_found.first().cloned();
                let Some(root) = found.or_else(xxmi::default_root) else {
                    self.note =
                        "Cannot find a folder for XXMI. Choose one in ZZMI settings.".into();
                    cx.notify();
                    return;
                };
                self.adopt_xxmi(root, cx);
            }
        }
    }

    /// Use `root` for ZZMI, then fill in whatever it is missing.
    pub(crate) fn adopt_xxmi(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let mut next = self.config.clone();
        next.xxmi = Some(root.clone());
        if let Err(e) = next.save() {
            self.note = format!("Could not save settings: {e}");
            cx.notify();
            return;
        }
        self.config = next;
        self.refresh_xxmi();
        self.start_setup(root, cx);
    }

    fn start_setup(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if !self.can_start(None, cx) {
            return;
        }
        let game = match self.config.game_path() {
            Ok(game) => game,
            Err(e) => {
                self.note = e.to_string();
                cx.notify();
                return;
            }
        };
        let options = self.config.xxmi_options();
        self.run_job(
            JobKind::Setup,
            "ZZMI".into(),
            None,
            move |progress| xxmi::setup(&root, &game, &options, progress),
            |this, result, _| {
                this.note = match result {
                    Ok(summary) => summary,
                    Err(e) => format!("ZZMI setup did not finish: {e:#}"),
                };
                this.refresh_xxmi();
            },
            cx,
        );
    }
}

fn folder_name(dir: &Path) -> String {
    dir.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}
