//! Native GPUI layout. Only the illustration and transparent wordmark are bitmaps.
use crate::{
    Action, Launcher, Operation, Page, Section, TabNext, TabPrevious,
    backend::{self, InstallTarget},
    catalog::{self, Manager},
    install::{Progress, Stage},
    manage::{Job, JobKind},
    proton, self_update,
    transfer::Transfer,
};
use gpui::{
    AnyElement, AssetSource, Context, Decorations, Div, Edges, ElementId, FontWeight, MouseButton,
    MouseDownEvent, MouseMoveEvent, ObjectFit, Pixels, Role, SharedString, Stateful, StyledImage,
    Window, div, img, prelude::*, px, relative, rems as r, rgb, rgba, svg,
};
use std::{
    borrow::Cow,
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};

pub struct Assets;
impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(match path {
            "splash.webp" => Some(Cow::Borrowed(include_bytes!("../assets/sunbringer.webp"))),
            "logo.png" => Some(Cow::Borrowed(include_bytes!("../assets/logo.png"))),
            _ => None,
        })
    }
    fn list(&self, _: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(vec!["splash.webp".into(), "logo.png".into()])
    }
}

macro_rules! icon {
    ($name:literal,$size:expr) => {
        svg()
            .data(include_bytes!(concat!("../assets/icons/", $name, ".svg")))
            .text_color(rgb(LIGHT))
            .size(r($size))
            .flex_none()
    };
}
const YELLOW: u32 = 0x00ea_ff00;
const INK: u32 = 0x0008_0d19;
const LIGHT: u32 = 0x00f9_faff;
const MUTED: u32 = 0x00c7_d0e3;
const EDGE: u32 = 0x0069_7690;
const FIELD: u32 = 0x0c15_28cc;
const ALERT: u32 = 0x00ff_ad99;
const BUILD_ROW: u32 = 0x0c15_28ec;

fn row() -> Div {
    div().flex().items_center().justify_between()
}
fn column() -> Div {
    div().flex().flex_col().flex_none()
}
fn strong(size: f32) -> Div {
    div()
        .italic()
        .font_weight(FontWeight::BLACK)
        .text_size(r(size))
}
fn rule() -> Div {
    div().w_full().h(px(1.)).bg(rgba(0xffff_ff55))
}
fn label(s: impl Into<String>) -> Div {
    div()
        .text_color(rgb(MUTED))
        .text_size(r(0.94))
        .child(s.into())
}
fn small(s: impl Into<String>) -> Div {
    label(s).text_size(r(0.78))
}
fn heading(s: &'static str) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(s)
}

/// A card grouping related settings.
fn panel() -> Div {
    column()
        .gap(r(0.8))
        .p(r(1.15))
        .rounded(r(0.92))
        .border_1()
        .border_color(rgb(0x0035_4159))
        .bg(rgba(BUILD_ROW))
}

fn percent(done: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    u8::try_from((u128::from(done) * 100 / u128::from(total)).min(100)).unwrap_or(100)
}

fn bar(percent: u8, height: f32) -> Div {
    let fill = f32::from(percent.min(100)) / 100.;
    div()
        .rounded_full()
        .h(r(height))
        .bg(rgb(0x0048_576d))
        .child(
            div()
                .h_full()
                .w(relative(fill))
                .rounded_full()
                .overflow_hidden()
                .bg(rgb(YELLOW))
                .child(
                    icon!("stripes", height)
                        .absolute()
                        .right_0()
                        .text_color(rgba(0x1521_0022)),
                ),
        )
}

fn pill(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    action: Action,
    cx: &mut Context<Launcher>,
) -> Stateful<Div> {
    button(id, title, action, cx)
        .flex_none()
        .px(r(0.7))
        .py(r(0.25))
        .rounded_full()
        .text_size(r(0.82))
        .font_weight(FontWeight::SEMIBOLD)
}

/// A surface that drags the window from anywhere no control blocks the pointer.
fn drag_surface(cx: &mut Context<Launcher>) -> Div {
    div()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, _| {
                this.drag_start = Some(event.position);
            }),
        )
        // Waiting for movement keeps plain clicks away from the compositor.
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, w, _| {
            if event.pressed_button == Some(MouseButton::Left)
                && this
                    .drag_start
                    .take_if(|start| (event.position - *start).magnitude() > 2.)
                    .is_some()
            {
                w.start_window_move();
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, _, _, _| this.drag_start = None),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, _, _, _| this.drag_start = None),
        )
}

fn button(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    action: Action,
    cx: &mut Context<Launcher>,
) -> Stateful<Div> {
    div()
        .id(id)
        // The window drags from any surface that does not block the pointer. Without this a click
        // that wobbles starts a compositor move, which swallows the release, so it never lands.
        .block_mouse_except_scroll()
        .flex()
        .items_center()
        .justify_center()
        .gap(r(0.43))
        .rounded_md()
        .role(Role::Button)
        .aria_label(title)
        .cursor_pointer()
        .focusable()
        .tab_stop(true)
        .tab_index(3)
        .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, w, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") && !event.is_held {
                cx.stop_propagation();
                this.act(action, w, cx);
            }
        }))
        .on_click(cx.listener(move |this, _, w, cx| this.act(action, w, cx)))
        .focus_visible(|s| s.border_1().border_color(rgb(YELLOW)))
        .hover(|s| s.opacity(0.82))
        .active(|s| s.opacity(0.64))
}

fn hero(title: &'static str, action: Action, cx: &mut Context<Launcher>) -> Div {
    let symbol = match action {
        Action::Pause(true) => icon!("pause", 2.54),
        Action::Page(_) => icon!("download", 1.6),
        _ => icon!("play", 2.54),
    };
    div().rounded_full().bg(rgb(0x0004_060b)).pb(r(0.42)).child(
        button(title, title, action, cx)
            .w_full()
            .h(r(4.25))
            .rounded_full()
            .bg(rgb(YELLOW))
            .text_color(rgb(0))
            .overflow_hidden()
            .child(
                icon!("stripes", 4.25)
                    .absolute()
                    .right(r(0.))
                    .top(r(0.))
                    .text_color(rgba(0x1521_0022)),
            )
            .child(
                div()
                    .rounded_full()
                    .size(r(2.62))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(0))
                    .text_color(rgb(YELLOW))
                    .child(symbol.text_color(rgb(YELLOW))),
            )
            .child(strong(if title == "Play" { 2.56 } else { 2.1 }).child(title)),
    )
}

fn logo() -> Div {
    // Clip the transparent padding of the original wordmark.
    div()
        .w(r(14.2))
        .h(r(4.52))
        .relative()
        .overflow_hidden()
        .child(
            img("logo.png")
                .absolute()
                .w(r(19.7))
                .h(r(15.01))
                .top(r(-5.32))
                .left(r(-5.5)),
        )
}

fn toggle(enabled: bool, cx: &mut Context<Launcher>) -> Stateful<Div> {
    switch("zzmi-toggle", "ZZMI", enabled, Action::ToggleZzmi, cx)
}

/// An on/off switch. `name` is what it turns on or off, for screen readers.
fn switch(
    id: &'static str,
    name: &str,
    enabled: bool,
    action: Action,
    cx: &mut Context<Launcher>,
) -> Stateful<Div> {
    button(
        id,
        format!("{} {name}", if enabled { "Disable" } else { "Enable" }),
        action,
        cx,
    )
    .flex_none()
    .bg(rgb(if enabled { YELLOW } else { 0x004e_5d72 }))
    .rounded_full()
    .w(r(2.95))
    .h(r(1.5))
    .px(r(0.16))
    .when(enabled, Styled::justify_end)
    .when(!enabled, Styled::justify_start)
    .child(
        div()
            .rounded_full()
            .size(r(1.2))
            .bg(rgb(if enabled { INK } else { LIGHT })),
    )
}

fn maintenance(update: bool, cx: &mut Context<Launcher>) -> Div {
    let mut actions = row().w_full().justify_around();
    for (op, title, symbol) in [
        (Operation::Check, "Check files", icon!("shield-check", 1.95)),
        (Operation::Update, "Update", icon!("download", 1.95)),
    ] {
        if op == Operation::Update {
            if !update {
                continue;
            }
            actions = actions.child(div().w(px(1.)).h(r(2.15)).bg(rgba(0xffff_ff90)));
        }
        actions = actions.child(
            button(op.verb(), title, Action::Run(op), cx)
                .tab_index(if op == Operation::Check { 1 } else { 2 })
                .w(r(8.))
                .py(r(0.2))
                .flex_col()
                .gap(r(0.1))
                .child(symbol)
                .child(title),
        );
    }
    column()
        .gap(r(0.85))
        .child(hero("Play", Action::Play, cx))
        .child(actions)
}

/// Shown on Home in place of Play while there is no game to play.
fn new_install(target: InstallTarget, cx: &mut Context<Launcher>) -> Div {
    let (title, text) = match target {
        InstallTarget::New => ("Install", "The game is not installed yet."),
        InstallTarget::Unfinished => ("Continue", "An earlier install is not finished."),
    };
    column()
        .gap(r(0.85))
        .child(hero(title, Action::Page(Page::Install), cx))
        .child(row().justify_center().child(label(text)))
}

fn download(transfer: &Transfer, op: Option<Operation>, cx: &mut Context<Launcher>) -> Div {
    let paused = transfer.progress.paused;
    let title = match op {
        _ if paused => "Download paused",
        Some(Operation::Repair) => "Repairing files",
        Some(Operation::Voice(_)) => "Downloading voices",
        Some(Operation::Install(_)) => "Downloading game",
        _ => "Downloading update",
    };
    let percent = transfer.percent();
    let mut stats = row()
        .text_size(r(0.88))
        .font_weight(FontWeight::MEDIUM)
        .h(r(1.72))
        .child(transfer.amount());
    if paused {
        stats = stats.child(
            button("cancel", "Cancel download", Action::Stop, cx)
                .h_full()
                .child(icon!("circle-x", 1.08))
                .child("Cancel download"),
        );
    } else {
        let (rate, eta) = transfer.estimates();
        stats = stats
            .child(row().gap(r(0.24)).child(icon!("download", 1.)).child(rate))
            .child(eta);
    }
    let fill = f32::from(u8::try_from(percent).unwrap_or(100)) / 100.;
    column()
        .gap(r(0.76))
        .child(
            column()
                .gap(r(0.32))
                .px(r(0.32))
                .child(
                    row().child(strong(1.20).child(title)).child(
                        strong(1.34)
                            .text_color(rgb(YELLOW))
                            .child(format!("{percent}%")),
                    ),
                )
                .child(
                    div().rounded_full().h(r(1.08)).bg(rgb(0x0048_576d)).child(
                        div()
                            .h_full()
                            .w(relative(fill))
                            .rounded_full()
                            .overflow_hidden()
                            .bg(rgb(YELLOW))
                            .child(
                                icon!("stripes", 1.08)
                                    .absolute()
                                    .right_0()
                                    .text_color(rgba(0x1521_0022)),
                            ),
                    ),
                )
                .child(stats),
        )
        .child(hero(
            if paused { "Resume" } else { "Pause" },
            Action::Pause(!paused),
            cx,
        ))
}

fn scan_progress(scan: &Transfer) -> Div {
    let (rate, eta) = scan.estimates();
    let percent = u8::try_from(scan.percent()).unwrap_or(100);
    column()
        .gap(r(0.4))
        .child(
            row().child(label(scan.amount())).child(
                strong(1.2)
                    .text_color(rgb(YELLOW))
                    .child(format!("{percent}%")),
            ),
        )
        .child(bar(percent, 0.7))
        .child(row().child(small(rate)).child(small(eta)))
}

fn voice_names(report: &backend::Report) -> Option<Div> {
    let names: Vec<_> = report
        .voice_packs
        .iter()
        .map(|code| backend::voice_name(code))
        .collect();
    (!names.is_empty()).then(|| label(format!("Voice packs: {}", names.join(", "))))
}

fn download_size(report: &backend::Report) -> Div {
    label(format!(
        "Download {}   ·   Needs {} free space",
        backend::bytes(report.download_bytes),
        backend::bytes(backend::space_needed(report))
    ))
}

/// What installing the game downloads, and where it goes.
fn install_report(report: &backend::Report) -> Div {
    column()
        .gap(r(0.86))
        .child(rule())
        .child(format!("Version   {}", report.latest_version))
        .child(label(format!("Folder: {}", tilde(&report.game_dir))))
        .children(voice_names(report))
        .child(download_size(report))
}

/// What was compared, and what applying the plan would fix. An update's files are not listed.
fn check_report(report: &backend::Report) -> Div {
    const SHOWN: usize = 4;
    let mut body = column()
        .gap(r(0.86))
        .child(rule())
        .child(format!(
            "Installed   {}     Latest   {}",
            report.installed_version.as_deref().unwrap_or("Unknown"),
            report.latest_version
        ))
        .child(label(format!(
            "{} checked  ·  {} missing  ·  {} changed",
            report.files_checked, report.missing_files, report.changed_files
        )))
        .children(voice_names(report));
    if !report.needs_update {
        return body;
    }
    if !backend::outdated(report) {
        let mut files = column().gap(r(0.2));
        for change in report.changes.iter().take(SHOWN) {
            let state = if change.missing { "Missing" } else { "Changed" };
            // The start of these paths is always the same; the file name matters.
            files = files.child(
                row()
                    .justify_start()
                    .gap(r(0.6))
                    .child(small(state).flex_none())
                    .child(
                        small(change.path.clone())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_ellipsis_start(),
                    ),
            );
        }
        if report.changes.len() > SHOWN {
            files = files.child(small(format!(
                "… and {} more",
                report.changes.len() - SHOWN
            )));
        }
        body = body.child(files);
    }
    for problem in &report.metadata_problems {
        body = body.child(small(problem.clone()));
    }
    for group in &report.restored_groups {
        body = body.child(small(format!(
            "Restores {} ({} files, {})",
            group.name,
            group.files,
            backend::bytes(group.bytes)
        )));
    }
    body.child(download_size(report))
}

impl Launcher {
    fn home(&self, cx: &mut Context<Self>) -> Div {
        let actions = if let Some(transfer) = &self.transfer {
            download(transfer, self.busy, cx)
        } else if let Some(target) = self
            .game
            .install_target()
            .filter(|_| self.config.plays_directly())
        {
            new_install(target, cx)
        } else {
            maintenance(self.game.update_available(), cx)
        };
        let runner = self.runner_label();
        let mut proton = row()
            .gap(r(0.88))
            .child(icon!("layers", 1.45))
            .child("Proton")
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_right()
                    .text_size(r(0.8))
                    .child(runner),
            );
        let mut zzmi = row()
            .gap(r(0.88))
            .child(icon!("box", 1.45))
            .child("ZZMI")
            .child(div().flex_1());

        proton = proton.child(
            button("proton", "Proton settings", Action::Page(Page::Proton), cx)
                .size(r(1.98))
                .child(icon!("settings", 1.4)),
        );
        let setting_up = self.job.as_ref().is_some_and(|j| j.kind == JobKind::Setup);
        let version = match &self.xxmi_status {
            Some(Ok(status)) if self.config.zzmi_enabled && !setting_up => status.version.clone(),
            _ => None,
        };
        zzmi = zzmi
            .when(setting_up, |s| s.child(small("Setting up…").flex_none()))
            .when_some(version, |s, v| s.child(small(format!("v{v}")).flex_none()))
            .child(toggle(self.config.zzmi_enabled, cx))
            .child(
                button("zzmi", "ZZMI settings", Action::Page(Page::Zzmi), cx)
                    .size(r(1.98))
                    .child(icon!("settings", 1.4)),
            );
        column()
            .w(r(19.35))
            .gap(r(1.05))
            .child(row().justify_center().mb(r(0.65)).child(logo()))
            .child(actions)
            .child(
                column()
                    .pl(r(0.35))
                    .pr(r(0.96))
                    .gap(r(0.62))
                    .child(rule().mb(r(0.5)))
                    .child(proton)
                    .child(zzmi),
            )
    }

    fn status(&self, cx: &mut Context<Self>) -> Div {
        let mut body = column()
            .gap(r(0.86))
            .child(strong(1.7).child(self.headline.clone()))
            .child(label(self.note.clone()))
            .when_some(self.scanning.as_ref(), |s, scan| {
                s.child(scan_progress(scan))
            });
        if let Some(report) = &self.report {
            body = body.child(check_report(report));
        }
        if let Some((report, _)) = &self.prompt {
            let apply = match self.busy.map(|op| op.applying(report)) {
                Some(Operation::Voice(_)) => "Install",
                Some(op) => op.name(),
                None => "Apply",
            };
            let details = if let Some(Operation::Install(_)) = self.busy {
                install_report(report)
            } else {
                check_report(report)
            };
            body = body.child(details).child(
                row()
                    .child(
                        button("decline", "Not now", Action::No, cx)
                            .p_2()
                            .child("Not now"),
                    )
                    .child(
                        button("apply", apply, Action::Yes, cx)
                            .px_4()
                            .py_2()
                            .bg(rgb(YELLOW))
                            .text_color(rgb(INK))
                            .rounded_full()
                            .child(strong(1.).child(apply)),
                    ),
            );
        } else if self.cancellation.is_some() {
            body = body.child(
                button("stop", "Stop operation", Action::Stop, cx)
                    .py_2()
                    .bg(rgba(0xffff_ff19))
                    .child("Stop operation"),
            );
        } else if self.free() {
            body = body.child(
                row().child(back(cx)).child(
                    button(
                        "setup",
                        "Launcher settings",
                        Action::Page(Page::General),
                        cx,
                    )
                    .p_2()
                    .child("Launcher settings"),
                ),
            );
        }
        body
    }

    fn window_controls(&self, home: bool, cx: &mut Context<Self>) -> Div {
        let mut tools = row()
            .rounded_full()
            .p(r(0.13))
            .bg(rgba(0x050b_20aa))
            .when(self.page == Page::Proton, |s| {
                s.bg(rgb(INK)).px(r(0.55)).py(r(0.22)).gap(r(0.85))
            });
        if home && self.free() {
            let update = match &self.update {
                self_update::State::Installed(version) => Some(format!("Reopen for v{version}")),
                self_update::State::Available(release) if self_update::packaged() => {
                    Some(format!("v{} is available", release.version))
                }
                _ => None,
            };
            if let Some(text) = update {
                tools = tools.child(small(text).px_2().text_color(rgb(YELLOW)));
            }
            tools = tools.child(
                button(
                    "general",
                    "Launcher settings",
                    Action::Page(Page::General),
                    cx,
                )
                .size(r(1.9))
                .tooltip(|_, cx| cx.new(|_| Tooltip("Launcher settings")).into())
                .child(icon!("sliders-horizontal", 1.)),
            );
        }
        tools
            .child(
                button("min", "Minimize", Action::Minimize, cx)
                    .size(r(1.9))
                    .child(icon!("minus", 1.1)),
            )
            .child(
                button("close", "Close", Action::Close, cx)
                    .size(r(1.9))
                    .child(icon!("x", 1.05)),
            )
    }

    fn settings(&self, cx: &mut Context<Self>) -> Div {
        // These pages use the wide frame and its larger title.
        let wide = matches!(self.page, Page::Proton | Page::General);
        let title = match self.page {
            Page::Install => "Install the game",
            Page::Proton => "Proton settings",
            Page::Downloads => "Download Proton",
            Page::Zzmi => "ZZMI settings",
            _ => "Launcher settings",
        };
        let mut body = column()
            .gap(r(if wide { 0.92 } else { 1.02 }))
            .child(
                row()
                    .justify_start()
                    .gap(r(if wide { 1.22 } else { 0.7 }))
                    .when(wide, |s| s.mb(r(0.25)))
                    .child(
                        button(
                            "back",
                            "Back",
                            Action::Page(if self.page == Page::Downloads {
                                Page::Proton
                            } else {
                                Page::Home
                            }),
                            cx,
                        )
                        .size(r(2.))
                        .child(icon!("arrow-left", if wide { 1.96 } else { 1.7 })),
                    )
                    .child(
                        strong(if wide { 2.48 } else { 2. })
                            .when(wide, |s| s.line_height(r(3.)))
                            .child(title),
                    ),
            )
            .when(!wide, |s| s.child(rule()))
            // Long forms scroll, so keep messages next to the title where they are seen.
            .when(!self.note.is_empty(), |s| {
                s.child(label(self.note.clone()).text_color(rgb(YELLOW)))
            });
        body = match self.page {
            Page::Install => self.install_page(body, cx),
            Page::Proton => self.proton_builds(body, cx),
            Page::Downloads => self.downloads(body, cx),
            Page::Zzmi => self.zzmi_page(body, cx),
            _ => body.child(
                row()
                    .items_start()
                    .gap(r(1.))
                    .child(self.sidebar(cx))
                    .child(self.section_pane(cx).flex_1().min_w_0()),
            ),
        };
        body
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let mut list = column().w(r(9.6)).gap(r(0.3));
        for (section, name, symbol) in [
            (Section::Game, "Game", icon!("gamepad-2", 1.4)),
            (Section::Launch, "Launch", icon!("circle-play", 1.4)),
            (Section::Appearance, "Appearance", icon!("monitor", 1.4)),
            (Section::Updates, "Updates", icon!("refresh-cw", 1.4)),
        ] {
            let selected = self.section == section;
            let color = rgb(if selected { YELLOW } else { LIGHT });
            list = list.child(
                button(name, name, Action::Section(section), cx)
                    .w_full()
                    .h(r(2.7))
                    .pl(r(0.9))
                    .gap(r(0.8))
                    .justify_start()
                    .text_color(color)
                    .aria_selected(selected)
                    .when(selected, |s| {
                        s.font_weight(FontWeight::BOLD).child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(r(0.26))
                                .bg(rgb(YELLOW)),
                        )
                    })
                    .child(symbol.text_color(color))
                    .child(name),
            );
        }
        list
    }

    /// The settings of the group chosen in the sidebar.
    fn section_pane(&self, cx: &mut Context<Self>) -> Div {
        let config = &self.config;
        let pane = column().gap(r(0.9));
        match self.section {
            Section::Game => pane
                .child(
                    panel()
                        .gap(r(0.5))
                        .child(picker(
                            "Game folder",
                            config.game_dir.as_deref(),
                            "~/Games/Zenless",
                            Action::Folder,
                            cx,
                        ))
                        .children(self.game_folder_state(cx)),
                )
                .child(self.voice_packs(cx)),
            Section::Launch => pane
                .child(
                    panel()
                        .child(picker(
                            "Official launcher shortcut",
                            config.official_shortcut.as_deref(),
                            "Choose a trusted .desktop file",
                            Action::Shortcut,
                            cx,
                        ))
                        .child(small(
                            "Play uses the official shortcut until you choose a Proton \
                             executable or enable ZZMI.",
                        ))
                        .when(config.official_shortcut.is_some(), |s| {
                            s.child(
                                row().child(
                                    pill(
                                        "official",
                                        "Open official launcher",
                                        Action::Official,
                                        cx,
                                    )
                                    .border_1()
                                    .border_color(rgb(EDGE))
                                    .child("Open official launcher"),
                                ),
                            )
                        }),
                )
                .child(panel().child(self.game_options(cx))),
            Section::Appearance => pane.child(
                panel()
                    .child(setting_switch(
                        "animate-art",
                        "Animate splash art",
                        "Play silent backgrounds on Home when the window is active.",
                        config.launcher.animate_artwork,
                        Action::ToggleAnimation,
                        cx,
                    ))
                    .when_some(self.artwork.message, |s, problem| {
                        s.child(small(problem).text_color(rgb(YELLOW)))
                    }),
            ),
            Section::Updates => pane.child(panel().child(self.launcher_updates(cx))),
        }
    }

    /// Where to install the game, and which parts of it.
    fn install_page(&self, body: Div, cx: &mut Context<Self>) -> Div {
        let new = self.config.new_install;
        let folder = panel().gap(r(0.5)).child(picker(
            "Game folder",
            self.config.game_dir.as_deref(),
            "~/Games/Zenless",
            Action::Folder,
            cx,
        ));
        let target = match &self.game.install {
            Some(Ok(target)) => *target,
            Some(Err(problem)) => return body.child(folder.child(alert_line(problem))),
            // The folder holds the game, or is still being looked at.
            None => return body.child(folder.children(self.game_folder_state(cx))),
        };
        let (title, hint) = match target {
            InstallTarget::New => (
                "Install",
                "Already have the game? Choose the folder it is in instead.",
            ),
            InstallTarget::Unfinished => (
                "Continue",
                "An earlier install is not finished. What it downloaded is used again.",
            ),
        };
        let mut voices = panel().gap(r(0.55)).child(heading("Voice packs"));
        for (index, (code, name)) in backend::VOICES.iter().enumerate() {
            voices = voices.child(row().child(*name).child(switch(
                code,
                &format!("{name} voices"),
                new.voices[index],
                Action::ToggleInstallVoice(index),
                cx,
            )));
        }
        body.child(folder.child(small(hint)))
            .child(voices.child(small(
                "Each language takes about 5 GB. You can add more after installing.",
            )))
            .child(panel().child(setting_switch(
                "install-full",
                "Optional content",
                "About 18 GB that the game would otherwise download later.",
                new.full,
                Action::ToggleInstallFull,
                cx,
            )))
            .child(
                row()
                    .gap(r(1.))
                    .child(
                        small("You see the exact size before the download starts.")
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        button(
                            "install-game",
                            title,
                            Action::Run(Operation::Install(new)),
                            cx,
                        )
                        .px_4()
                        .py_2()
                        .rounded_full()
                        .bg(rgb(YELLOW))
                        .text_color(rgb(INK))
                        .child(icon!("download", 1.1).text_color(rgb(INK)))
                        .child(strong(1.).child(title)),
                    ),
            )
    }

    /// Whether the chosen folder holds the game. Nothing until it has been checked.
    fn game_folder_state(&self, cx: &mut Context<Self>) -> Option<Div> {
        if let Some(target) = self.game.install_target() {
            let (text, title) = match target {
                InstallTarget::New => ("The game is not installed here.", "Install"),
                InstallTarget::Unfinished => {
                    ("The game is not completely installed here.", "Continue")
                }
            };
            return Some(
                row().gap(r(0.6)).child(small(text)).child(
                    pill("install-game", title, Action::Page(Page::Install), cx)
                        .border_1()
                        .border_color(rgb(EDGE))
                        .child(icon!("download", 0.9))
                        .child(title),
                ),
            );
        }
        if let Some(problem) = &self.game.problem {
            return Some(column().gap(r(0.3)).child(alert_line(problem)).child(small(
                "To install the game, choose an empty folder. You can also keep this one and fix it later.",
            )));
        }
        let installed = self.game.installed.as_ref()?;
        let found = installed.version.as_ref().map_or_else(
            || "Found the game. Its version is unknown.".into(),
            |version| format!("Found version {version}."),
        );
        Some(
            row()
                .justify_start()
                .gap(r(0.4))
                .child(icon!("check", 0.95).text_color(rgb(YELLOW)))
                .child(small(found)),
        )
    }

    fn voice_packs(&self, cx: &mut Context<Self>) -> Div {
        let section = panel().gap(r(0.55)).child(heading("Voice packs"));
        let Some(installed) = &self.game.installed else {
            return section.child(small(if self.game.problem.is_some() {
                "Voice packs appear here once the game folder holds the game."
            } else {
                "Choose the game folder to see its voice packs."
            }));
        };
        let mut list = column();
        for (index, (code, name)) in backend::VOICES.iter().enumerate() {
            let present = installed.voice_packs.iter().any(|voice| voice == code);
            list = list
                .child(rule())
                .child(row().h(r(2.9)).child(*name).child(if present {
                    row()
                        .gap(r(0.5))
                        .text_color(rgb(YELLOW))
                        .child(icon!("check", 1.05).text_color(rgb(YELLOW)))
                        .child(strong(0.94).child("Installed"))
                        .into_any_element()
                } else {
                    pill(
                        ("voice", index),
                        format!("Install {name} voices"),
                        Action::Run(Operation::Voice(index)),
                        cx,
                    )
                    .border_1()
                    .border_color(rgb(EDGE))
                    .child(icon!("download", 0.9))
                    .child("Install")
                    .into_any_element()
                }));
        }
        section.child(list).child(small(
            "Each language takes about 5 GB. You see the exact download before it starts. \
             Installing also brings the game up to date.",
        ))
    }

    fn launcher_updates(&self, cx: &mut Context<Self>) -> Div {
        use self_update::State;
        let version = concat!("Zenless launcher v", env!("CARGO_PKG_VERSION"));
        let mut section = column().gap(r(0.55));
        if !self_update::configured() {
            return section
                .child(heading(version))
                .child(small("Only release builds from GitHub update themselves."));
        }
        let (message, action) = match &self.update {
            State::Idle => (String::new(), Some(("Check now", Action::CheckLauncher))),
            State::Checking => ("Checking for updates…".into(), None),
            State::Current => (
                "Up to date.".into(),
                Some(("Check now", Action::CheckLauncher)),
            ),
            State::Available(release) if self_update::packaged() => (
                format!(
                    "Version {} is available. Download and install the new package.",
                    release.version
                ),
                Some(("Download", Action::LauncherPage)),
            ),
            State::Available(release) => (
                format!("Version {} is available.", release.version),
                Some(("Install", Action::InstallLauncher)),
            ),
            State::Installing => ("Downloading and verifying the launcher…".into(), None),
            State::Installed(v) => (format!("Reopen the launcher to use v{v}."), None),
            State::Failed(error) => (
                format!("Update failed. {error}"),
                Some(("Retry", Action::CheckLauncher)),
            ),
        };
        let mut title = row().child(heading(version));
        if let Some((text, action)) = action {
            title = title.child(
                pill("launcher-update", text, action, cx)
                    .border_1()
                    .border_color(rgb(EDGE))
                    .child(text),
            );
        }
        section = section.child(title);
        if !message.is_empty() {
            section = section.child(
                small(message).when(matches!(self.update, State::Failed(_)), |s| {
                    s.text_color(rgb(ALERT))
                }),
            );
        }
        let (label, detail) = if self_update::packaged() {
            (
                "Check for launcher updates automatically",
                "Look for a new version at startup.",
            )
        } else {
            (
                "Update launcher automatically",
                "Install signed releases at startup. Changes take effect the next time you open \
                 the launcher.",
            )
        };
        section.child(setting_switch(
            "auto-update",
            label,
            detail,
            self.config.launcher.auto_update,
            Action::ToggleAutoUpdate,
            cx,
        ))
    }

    /// The DirectX 12 switch, which asks before it disables XXMI.
    fn dx12_option(&self, cx: &mut Context<Self>) -> Div {
        let option = setting_switch(
            "dx12",
            "DirectX 12",
            "XXMI only works with DirectX 11. Turning this on disables XXMI, so your ZZMI mods \
             will not load.",
            self.config.dx12,
            Action::ToggleDx12,
            cx,
        );
        if !self.confirm_dx12 {
            return option;
        }
        option.child(
            row()
                .mt(r(0.4))
                .gap(r(0.6))
                .px(r(0.8))
                .py(r(0.6))
                .rounded_md()
                .border_1()
                .border_color(rgb(ALERT))
                .bg(rgba(0x291f_2bf7))
                .child(icon!("circle-alert", 1.12).text_color(rgb(ALERT)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(r(0.88))
                        .child("XXMI is on. Disable it and use DirectX 12?"),
                )
                .child(
                    pill("dx12-confirm", "Disable XXMI", Action::ConfirmDx12, cx)
                        .bg(rgb(ALERT))
                        .text_color(rgb(INK))
                        .child("Disable XXMI"),
                )
                .child(
                    pill("dx12-cancel", "Keep XXMI", Action::KeepXxmi, cx)
                        .border_1()
                        .border_color(rgb(EDGE))
                        .child("Keep XXMI"),
                ),
        )
    }

    /// How the game is started: optional features, launch arguments and environment variables.
    fn game_options(&self, cx: &mut Context<Self>) -> Div {
        let config = &self.config;
        let performance_detail = if self.extras.game_performance {
            "Uses CachyOS' game-performance to switch to the performance power profile while \
             you play."
        } else {
            "Has no effect, because CachyOS' game-performance is not installed."
        };
        let mangohud_detail = if self.extras.mangohud {
            "Shows frame rate, temperatures and load over the game."
        } else {
            "Has no effect, because MangoHud is not installed."
        };
        let args = column()
            .gap(r(0.36))
            .child("Launch arguments")
            .child(self.args_input.clone())
            .child(match &self.args_error {
                Some(problem) => small(format!("{problem} Not saved yet.")).text_color(rgb(YELLOW)),
                None => small(
                    "Passed to the game as separate arguments. Quote any that contain spaces. \
                     With ZZMI on, they become XXMI's launch options.",
                ),
            });
        let mut env = column().gap(r(0.36)).child("Environment variables");
        for (index, (name, value)) in config.environment.iter().enumerate() {
            env = env.child(
                row()
                    .gap(r(0.6))
                    .px_3()
                    .py(r(0.3))
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(EDGE))
                    .bg(rgba(FIELD))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("{name}={value}")),
                    )
                    .child(
                        button(
                            ("remove-env", index),
                            format!("Remove {name}"),
                            Action::RemoveEnv(index),
                            cx,
                        )
                        .size(r(1.5))
                        .child(icon!("x", 0.9)),
                    ),
            );
        }
        env = env
            .child(
                row()
                    .gap(r(0.5))
                    .child(div().flex_1().min_w_0().child(self.env_input.clone()))
                    .child(
                        pill("add-env", "Add environment variable", Action::AddEnv, cx)
                            .border_1()
                            .border_color(rgb(EDGE))
                            .child("Add"),
                    ),
            )
            .child(match &self.env_error {
                Some(problem) => small(problem.clone()).text_color(rgb(YELLOW)),
                None => small("Set for Proton and the game, for example PROTON_ENABLE_WAYLAND=1."),
            });
        column()
            .gap(r(1.02))
            .child(self.dx12_option(cx))
            .child(setting_switch(
                "game-performance",
                "Performance mode",
                performance_detail,
                config.game_performance,
                Action::ToggleGamePerformance,
                cx,
            ))
            .child(setting_switch(
                "mangohud",
                "MangoHud",
                mangohud_detail,
                config.mangohud,
                Action::ToggleMangoHud,
                cx,
            ))
            .child(setting_switch(
                "discord-status",
                "Discord status",
                "Shows Zenless Zone Zero and its icon on your Discord profile while you play. \
                 Closing the launcher removes it.",
                config.discord_status,
                Action::ToggleDiscord,
                cx,
            ))
            .child(args)
            .child(env)
    }

    /// The chosen XXMI folder and what state it is in.
    fn xxmi_folder(&self) -> Div {
        let config = &self.config;
        let root = config.xxmi_root();
        let folder = column().gap(r(0.42)).child(heading("XXMI folder"));
        let setting_up = self.job.as_ref().is_some_and(|j| j.kind == JobKind::Setup);
        match (&root, &self.xxmi_status) {
            (Some(root), _) if setting_up => folder
                .child(path_field(root))
                .child(small("Setting up XXMI and ZZMI here…")),
            (Some(root), Some(Ok(status))) => {
                let game = config.game_path().ok().map(|g| proton::resolved(&g));
                let installed = if status.zzmi_installed {
                    status.version.as_deref().map_or_else(
                        || "ZZMI installed".into(),
                        |v| format!("ZZMI {v} installed"),
                    )
                } else {
                    "ZZMI is not installed yet".into()
                };
                let game_line = match &status.game_folder {
                    Some(g) if Some(proton::resolved(g)) == game => "uses this game folder".into(),
                    Some(other) => format!(
                        "XXMI uses {}; Play switches it to this launcher's game folder",
                        tilde(other)
                    ),
                    None => "Play sets XXMI's game folder".into(),
                };
                folder
                    .child(path_field(root))
                    .child(small(format!("{installed} · {game_line}")))
            }
            (Some(root), Some(Err(problem))) => folder
                .child(path_field(root))
                .child(small(problem.clone()).text_color(rgb(YELLOW))),
            _ => folder.child(label("Not set up yet.")),
        }
    }

    fn zzmi_page(&self, body: Div, cx: &mut Context<Self>) -> Div {
        let config = &self.config;
        let idle = self.job.is_none();
        let body = body
            .child(
                row()
                    .child("Enable ZZMI")
                    .child(toggle(config.zzmi_enabled, cx)),
            )
            .child(label(
                "Play starts Zenless through XXMI with your ZZMI mods. Turning ZZMI on sets \
                 up XXMI and ZZMI for you; both keep themselves updated. It also turns off \
                 DirectX 12, which XXMI does not support.",
            ))
            .child(setting_switch(
                "shader-cache",
                "Shader cache",
                "Keeps compiled mod shaders in ZZMI/ShaderCache, so loading does not stall \
                 compiling them again.",
                config.shader_cache,
                Action::ToggleShaderCache,
                cx,
            ))
            .when_some(self.job_panel(true, cx), Div::child);
        let ready = matches!(&self.xxmi_status, Some(Ok(s)) if s.zzmi_installed);
        let folder = self.xxmi_folder();
        let actions = row()
            .justify_start()
            .gap(r(0.5))
            .when(idle && !ready, |s| {
                s.child(
                    pill("setup-zzmi", "Set up automatically", Action::SetupZzmi, cx)
                        .bg(rgb(YELLOW))
                        .text_color(rgb(INK))
                        .child(icon!("download", 0.9).text_color(rgb(INK)))
                        .child("Set up automatically"),
                )
            })
            .when(ready && self.free(), |s| {
                s.child(
                    pill("open-mods", "Open mods folder", Action::Manager, cx)
                        .border_1()
                        .border_color(rgb(EDGE))
                        .child(icon!("folder", 0.9))
                        .child("Open mods folder"),
                )
            })
            .when(idle, |s| {
                s.child(
                    pill(
                        "choose-xxmi",
                        "Use an existing XXMI folder",
                        Action::Xxmi,
                        cx,
                    )
                    .border_1()
                    .border_color(rgb(EDGE))
                    .child("Use an existing folder"),
                )
            });
        let mut found = column().gap(r(0.3));
        for (index, other) in self.xxmi_found.iter().enumerate() {
            found = found.child(
                row()
                    .gap(r(0.6))
                    .child(
                        small(format!("Found XXMI at {}", tilde(other)))
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .when(idle, |s| {
                        s.child(
                            pill(
                                ("use-xxmi", index),
                                format!("Use XXMI at {}", other.display()),
                                Action::UseXxmi(index),
                                cx,
                            )
                            .border_1()
                            .border_color(rgb(EDGE))
                            .child("Use"),
                        )
                    }),
            );
        }
        body.child(folder)
            .child(actions)
            .when(!self.xxmi_found.is_empty(), |s| s.child(found))
            .child(small(
                "XXMI runs in the same Proton prefix as the game. Mods go in its ZZMI/Mods folder.",
            ))
    }

    /// The runner as Steam would name it, falling back to its folder name.
    fn runner_label(&self) -> String {
        let Some(runner) = self.config.runner() else {
            return self.config.runner_name();
        };
        let runner = proton::resolved(&runner);
        self.tools
            .iter()
            .flatten()
            .find(|t| t.proton() == runner)
            .map_or_else(|| self.config.runner_name(), |t| t.name.clone())
    }

    fn proton_builds(&self, body: Div, cx: &mut Context<Self>) -> Div {
        let current = self.current_runner();
        let mut list = column();
        let mut known = false;
        match &self.tools {
            None => list = list.child(label("Looking for Proton builds…")),
            Some(tools) if tools.is_empty() => {
                list = list.child(label(
                    "No Proton builds found. Download a version or choose a proton file.",
                ));
            }
            Some(tools) => {
                for (index, tool) in tools.iter().enumerate() {
                    let selected = current.as_deref() == Some(tool.proton().as_path());
                    known |= selected;
                    list = list.child(
                        self.tool_row(index, tool, selected, cx)
                            .when(index == 0, |s| s.rounded_t(r(0.92)))
                            .when(index + 1 == tools.len(), |s| s.rounded_b(r(0.92))),
                    );
                }
            }
        }
        let path = self.config.compat_dir().map_or_else(
            |_| "Choose a compatibility data folder".into(),
            |p| p.display().to_string(),
        );
        body.child(proton_actions(cx))
            .when_some(self.job_panel(false, cx), Div::child)
            .child(list)
            .when_some(current.filter(|_| !known && self.tools.is_some()), |s, path| {
                s.child(small(format!("In use: {}", path.display())).truncate().text_ellipsis_start())
            })
            .child(
                column()
                    .mt(r(0.2))
                    .gap(r(0.43))
                    .child(strong(1.38).line_height(r(1.72)).child("Compatibility data"))
                    .child(
                        button("compat-data", "Compatibility data", Action::Prefix, cx)
                            .h(r(2.55))
                            .px(r(0.91))
                            .rounded(r(0.59))
                            .border_1()
                            .border_color(rgb(EDGE))
                            .bg(rgba(BUILD_ROW))
                            .text_size(r(0.92))
                            .child(div().flex_1().min_w_0().truncate().text_ellipsis_start().child(path))
                            .child(icon!("folder", 1.18)),
                    )
                    .child(build_detail(
                        "Choose the parent directory of pfx. Proton is always active for direct launches.",
                    )),
            )
    }

    /// Progress for the running job. The Proton page shows updates and removals inside the
    /// affected row instead, so `all` is false there.
    fn job_panel(&self, all: bool, cx: &mut Context<Self>) -> Option<Div> {
        let job = self
            .job
            .as_ref()
            .filter(|j| all || j.kind == JobKind::Install)?;
        let status = JobStatus::of(job);
        let verb = match job.kind {
            JobKind::Install => status.verb,
            JobKind::Update => "Updating",
            JobKind::Remove => "Removing",
            JobKind::Setup => "Setting up",
        };
        Some(
            column()
                .gap(r(0.45))
                .p(r(0.75))
                .rounded_md()
                .border_1()
                .border_color(rgb(YELLOW))
                .bg(rgba(FIELD))
                .child(
                    row()
                        .gap(r(0.6))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{verb} {}", job.title)),
                        )
                        .when(status.measured, |s| {
                            s.child(
                                strong(1.)
                                    .text_color(rgb(YELLOW))
                                    .child(format!("{}%", status.percent)),
                            )
                        }),
                )
                .child(bar(status.bar(), 0.6))
                .child(
                    row()
                        .gap(r(0.6))
                        .child(small(status.detail).flex_1().min_w_0().truncate())
                        .when(job.kind != JobKind::Remove, |s| s.child(cancel_job(cx))),
                ),
        )
    }

    fn tool_row(
        &self,
        index: usize,
        tool: &proton::Tool,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let base = build_row(index);
        let update = self.update_for(tool);
        if let Some(job) = self
            .job
            .as_ref()
            .filter(|j| j.target.as_deref() == Some(tool.dir.as_path()))
        {
            let detail = build_description(tool, update);
            return job_row(base, tool, selected, detail, job, cx);
        }
        if self.confirm_remove.as_deref() == Some(tool.dir.as_path()) {
            return confirm_row(base, tool, selected, cx);
        }

        // Keep file operations outside the selection button, including for keyboard users.
        let mut item = if let Some(problem) = &tool.problem {
            base.pl(r(1.))
                .child(icon!("circle-alert", 1.12).text_color(rgb(ALERT)))
                .child(build_text(tool, problem.clone()).text_color(rgb(ALERT)))
        } else {
            base.when(selected, |s| {
                s.bg(rgba(0x2630_22f5))
                    .border_t_0()
                    .border_l(r(0.26))
                    .border_color(rgb(YELLOW))
                    .text_color(rgb(YELLOW))
            })
            .child(
                button(("tool", index), tool.name.clone(), Action::Tool(index), cx)
                    .flex_1()
                    .min_w_0()
                    .min_h(r(3.46))
                    .pl(r(if selected { 0.74 } else { 1. }))
                    .gap(r(0.78))
                    .child(build_marker(selected))
                    .child(build_text(tool, build_description(tool, update)))
                    .when(selected, |s| {
                        s.child(strong(0.98).flex_none().child("Selected"))
                    }),
            )
        };
        if self.job.is_none() {
            if let Some(release) = update {
                item = item.child(
                    build_action(
                        ("update", index),
                        format!("Update {} to {}", tool.name, release.tag),
                        Action::Update(index),
                        cx,
                    )
                    .bg(rgb(YELLOW))
                    .border_color(rgb(YELLOW))
                    .text_color(rgb(INK))
                    .child("Update"),
                );
            }
            // Steam's compatibilitytools.d also contains unrelated launchers.
            if tool.removable && (tool.usable() || tool.source.is_some()) {
                item = item.child(
                    build_action(
                        ("uninstall", index),
                        format!("Uninstall {}", tool.name),
                        Action::Uninstall(index),
                        cx,
                    )
                    .child("Uninstall"),
                );
            }
        }
        item
    }

    fn downloads(&self, body: Div, cx: &mut Context<Self>) -> Div {
        let mut body = body
            .child(label(
                "Builds come from each project's GitHub releases and install into Steam's \
                 compatibilitytools.d, where Steam can use them too. Only install builds you trust.",
            ))
            .when_some(self.job_panel(true, cx), Div::child);
        for (index, provider) in catalog::PROVIDERS.iter().enumerate() {
            let open = self.provider == Some(index);
            body = body.child(
                button(
                    ("provider", index),
                    provider.title,
                    Action::Provider(index),
                    cx,
                )
                .w_full()
                .justify_start()
                .gap(r(0.7))
                .px_3()
                .py(r(0.42))
                .border_1()
                .border_color(rgb(EDGE))
                .bg(rgba(FIELD))
                .child(
                    column()
                        .flex_1()
                        .min_w_0()
                        .gap(r(0.06))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(provider.title),
                        )
                        .child(small(provider.description)),
                )
                .child(if open {
                    icon!("chevron-down", 1.2)
                } else {
                    icon!("chevron-right", 1.2)
                }),
            );
            if open {
                body = body.child(self.release_list(index, cx));
            }
        }
        body
    }

    fn release_list(&self, provider: usize, cx: &mut Context<Self>) -> Div {
        let list = column().gap(r(0.1)).pl(r(1.1)).pr(r(0.2));
        let releases = match self.releases.get(&provider) {
            None => return list.child(small("Loading releases from GitHub…")),
            Some(Err(problem)) => {
                return list
                    .child(small(problem.clone()).text_color(rgb(YELLOW)))
                    .child(
                        pill(
                            ("retry", provider),
                            "Try again",
                            Action::Provider(provider),
                            cx,
                        )
                        .border_1()
                        .border_color(rgb(EDGE))
                        .child(icon!("refresh-cw", 0.9))
                        .child("Try again"),
                    );
            }
            Some(Ok(releases)) => releases,
        };
        if releases.is_empty() {
            return list.child(small("No recent release has a build for this computer."));
        }
        let current = self.config.runner().map(|p| proton::resolved(&p));
        let tools = self.tools.as_deref().unwrap_or_default();
        let mut list = list;
        for (index, release) in releases.iter().take(catalog::SHOWN_RELEASES).enumerate() {
            let folder = release.asset.folder();
            let installed = tools.iter().position(|t| {
                t.usable()
                    && (t.dir.file_name().is_some_and(|n| n == folder)
                        || t.version
                            .as_deref()
                            .is_some_and(|v| v.eq_ignore_ascii_case(&release.tag)))
            });
            let mut detail = format!("{} · {}", release.date, backend::bytes(release.asset.size));
            if let Some(level) = release.asset.level {
                let _ = write!(detail, " · x86-64-v{level}");
            }
            let action: AnyElement = match installed {
                Some(tool) if current.as_deref() == Some(tools[tool].proton().as_path()) => {
                    small("In use").flex_none().into_any_element()
                }
                Some(tool) => pill(
                    ("use", index),
                    format!("Use {}", release.tag),
                    Action::Tool(tool),
                    cx,
                )
                .border_1()
                .border_color(rgb(EDGE))
                .child("Use")
                .into_any_element(),
                None if self
                    .job
                    .as_ref()
                    .is_some_and(|j| j.kind == JobKind::Install && j.title == release.tag) =>
                {
                    small("Installing…").flex_none().into_any_element()
                }
                None if self.job.is_some() => div().into_any_element(),
                None => pill(
                    ("install", index),
                    format!("Install {}", release.tag),
                    Action::Install(index),
                    cx,
                )
                .bg(rgb(YELLOW))
                .text_color(rgb(INK))
                .child(icon!("download", 0.9).text_color(rgb(INK)))
                .child("Install")
                .into_any_element(),
            };
            list = list.child(
                row()
                    .gap(r(0.6))
                    .py(r(0.32))
                    .child(
                        column()
                            .flex_1()
                            .min_w_0()
                            .gap(r(0.04))
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(release.tag.clone()),
                            )
                            .child(small(detail))
                            .when_some(release.note.clone(), |s, note| {
                                s.child(small(note).text_color(rgb(YELLOW)))
                            }),
                    )
                    .child(action),
            );
        }
        list
    }
}

fn picker(
    title: &'static str,
    path: Option<&Path>,
    fallback: &str,
    action: Action,
    cx: &mut Context<Launcher>,
) -> Div {
    let value = path.map_or_else(|| fallback.to_owned(), tilde);
    column().gap(r(0.36)).child(title).child(
        button(title, title, action, cx)
            .w_full()
            .px_3()
            .py_2()
            .border_1()
            .border_color(rgb(0x0069_7690))
            .bg(rgba(0x0c15_28cc))
            .child(label(value).truncate().text_ellipsis_start().flex_1())
            .child(icon!("folder", 1.25)),
    )
}
/// What a job is doing right now, for the panel and inline rows.
struct JobStatus {
    verb: &'static str,
    detail: String,
    measured: bool,
    percent: u8,
}

impl JobStatus {
    fn of(job: &Job) -> Self {
        let progress: &Progress = &job.progress;
        let done = progress.done.load(Ordering::Relaxed);
        let total = progress.total.load(Ordering::Relaxed);
        let (verb, detail) = match progress.stage() {
            Stage::Downloading => (
                "Downloading",
                format!("{} of {}", backend::bytes(done), backend::bytes(total)),
            ),
            Stage::Verifying => ("Verifying", "Comparing with the published checksum".into()),
            Stage::Extracting if job.kind == JobKind::Setup => {
                ("Unpacking", "Writing the XXMI and ZZMI files".into())
            }
            Stage::Extracting => ("Unpacking", "Writing files to compatibilitytools.d".into()),
            Stage::Checking => ("Checking", "Testing the build on this computer".into()),
            Stage::Finishing => match job.kind {
                JobKind::Install => ("Finishing", "Moving the build into place".into()),
                JobKind::Update => ("Finishing", "Replacing the previous build".into()),
                JobKind::Remove => ("Removing", "Deleting its files".into()),
                JobKind::Setup => ("Finishing", "Saving the XXMI settings".into()),
            },
        };
        Self {
            verb,
            detail,
            measured: matches!(progress.stage(), Stage::Downloading | Stage::Extracting),
            percent: percent(done, total),
        }
    }

    fn bar(&self) -> u8 {
        if self.measured { self.percent } else { 100 }
    }
}

fn cancel_job(cx: &mut Context<Launcher>) -> Stateful<Div> {
    pill("cancel-job", "Cancel", Action::CancelJob, cx)
        .border_1()
        .border_color(rgb(EDGE))
        .child(icon!("circle-x", 0.9))
        .child("Cancel")
}

fn proton_actions(cx: &mut Context<Launcher>) -> Div {
    let control = |id: &'static str, title: &'static str, action, cx: &mut Context<Launcher>| {
        button(id, title, action, cx)
            .h(r(2.48))
            .px(r(1.05))
            .gap(r(0.52))
            .rounded_full()
            .border_1()
            .border_color(rgb(EDGE))
            .bg(rgba(0x0c15_28dd))
            .text_size(r(0.92))
            .font_weight(FontWeight::SEMIBOLD)
    };
    row()
        .gap(r(0.59))
        .child(
            control(
                "download-more",
                "Download more versions",
                Action::Page(Page::Downloads),
                cx,
            )
            .flex_1()
            .bg(rgb(YELLOW))
            .border_color(rgb(YELLOW))
            .text_color(rgb(INK))
            .child(icon!("download", 1.18).text_color(rgb(INK)))
            .child("Download more versions"),
        )
        .child(
            control("custom-runner", "Choose a proton file", Action::Runner, cx)
                .child(icon!("folder", 1.18))
                .child("Choose a file"),
        )
        .child(
            control("rescan", "Rescan", Action::Rescan, cx)
                .child(icon!("refresh-cw", 1.18))
                .child("Rescan"),
        )
}

fn build_action(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    action: Action,
    cx: &mut Context<Launcher>,
) -> Stateful<Div> {
    pill(id, title, action, cx)
        .h(r(1.96))
        .px(r(0.78))
        .text_size(r(0.85))
        .border_1()
        .border_color(rgb(EDGE))
        .bg(rgba(0x0c15_28dd))
}

fn build_row(index: usize) -> Div {
    row()
        .flex_none()
        .min_h(r(3.53))
        .gap(r(0.78))
        .pr(r(1.))
        .bg(rgba(BUILD_ROW))
        .when(index > 0, |s| s.border_t_1().border_color(rgb(0x0035_4159)))
}

fn build_marker(selected: bool) -> AnyElement {
    if selected {
        icon!("check", 1.12)
            .text_color(rgb(YELLOW))
            .into_any_element()
    } else {
        div()
            .size(r(1.05))
            .flex_none()
            .rounded_full()
            .border_1()
            .border_color(rgb(0x0085_93ac))
            .into_any_element()
    }
}

fn build_description(tool: &proton::Tool, update: Option<&catalog::Release>) -> String {
    let mut text = tool.detail();
    if let Some(release) = update {
        let _ = write!(text, " → {}", release.tag);
    } else if tool.origin == proton::Origin::System {
        text.push_str(" · Managed by the package manager");
    } else {
        match tool.source.as_ref().map(|s| s.manager) {
            Some(Manager::Launcher) => text.push_str(" · Installed by this launcher"),
            Some(Manager::ProtonPlus) => text.push_str(" · Installed by ProtonPlus"),
            _ => {}
        }
    }
    text
}

fn build_detail(text: impl Into<String>) -> Div {
    label(text)
        .text_size(r(0.85))
        .line_height(r(1.24))
        .font_weight(FontWeight::MEDIUM)
}

fn build_text(tool: &proton::Tool, detail: String) -> Div {
    column()
        .flex_1()
        .min_w_0()
        .py(r(0.22))
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_size(r(0.98))
                .line_height(r(1.24))
                .child(tool.name.clone()),
        )
        .child(build_detail(detail))
}

/// Progress replaces the build's actions while keeping the update destination visible.
fn job_row(
    base: Div,
    tool: &proton::Tool,
    selected: bool,
    detail: String,
    job: &Job,
    cx: &mut Context<Launcher>,
) -> Div {
    let status = JobStatus::of(job);
    let updating = job.kind == JobKind::Update;
    let line = if updating {
        format!("Updating · {} · {}", status.verb, status.detail)
    } else {
        "Removing this build…".into()
    };
    base.pl(r(1.))
        .child(build_marker(selected))
        .child(
            build_text(tool, detail)
                .child(build_detail(line))
                .child(bar(status.bar(), 0.26).mt(r(0.35))),
        )
        .when(status.measured, |s| {
            s.child(
                strong(0.98)
                    .text_color(rgb(YELLOW))
                    .child(format!("{}%", status.percent)),
            )
        })
        .when(updating, |s| s.child(cancel_job(cx)))
}

/// Inline confirmation before a build's files are deleted.
fn confirm_row(base: Div, tool: &proton::Tool, selected: bool, cx: &mut Context<Launcher>) -> Div {
    let mut warning = build_description(tool, None);
    warning.push_str(" · Deletes the build folder.");
    if let Some(steam) = tool.steam_use.describe() {
        let _ = write!(warning, " · {steam}");
    }
    if selected {
        warning.push_str(" · Selected for play");
    }
    base.pl(r(1.))
        .bg(rgba(0x291f_2bf7))
        .child(icon!("circle-alert", 1.12))
        .child(
            column()
                .flex_1()
                .min_w_0()
                .py(r(0.22))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_size(r(0.98))
                        .line_height(r(1.24))
                        .child(format!("Remove {}?", tool.name)),
                )
                .child(build_detail(warning)),
        )
        .child(
            build_action(
                "remove-confirm",
                format!("Remove {}", tool.name),
                Action::ConfirmUninstall,
                cx,
            )
            .bg(rgb(ALERT))
            .border_color(rgb(ALERT))
            .text_color(rgb(INK))
            .child("Remove"),
        )
        .child(build_action("remove-keep", "Keep", Action::KeepTool, cx).child("Keep"))
}

fn alert_line(problem: &str) -> Div {
    row()
        .justify_start()
        .gap(r(0.4))
        .child(icon!("circle-alert", 0.95).text_color(rgb(ALERT)))
        .child(small(problem).flex_1().min_w_0().text_color(rgb(ALERT)))
}

/// A labelled switch with a short explanation underneath.
fn setting_switch(
    id: &'static str,
    title: &'static str,
    detail: impl Into<String>,
    enabled: bool,
    action: Action,
    cx: &mut Context<Launcher>,
) -> Div {
    column()
        .gap(r(0.2))
        .child(
            row()
                .gap(r(0.8))
                .child(title)
                .child(switch(id, title, enabled, action, cx)),
        )
        .child(small(detail))
}

/// Show paths under the home folder as `~/…`.
pub fn tilde(path: &Path) -> String {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

fn path_field(path: &Path) -> Div {
    row()
        .w_full()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(rgb(EDGE))
        .bg(rgba(FIELD))
        .child(label(tilde(path)).truncate().text_ellipsis_start().flex_1())
}

fn back(cx: &mut Context<Launcher>) -> Stateful<Div> {
    button("home", "Back", Action::Page(Page::Home), cx)
        .p_2()
        .child(icon!("arrow-left", 1.2))
        .child("Back")
}

/// The name of an icon-only button, shown while the pointer rests on it.
struct Tooltip(&'static str);

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The gap keeps the label below the pointer, clear of the button it names.
        div().pt(r(1.1)).child(
            div()
                .px(r(0.6))
                .py(r(0.3))
                .rounded_md()
                .border_1()
                .border_color(rgb(EDGE))
                .bg(rgb(INK))
                .font_family("Inter")
                .text_size(r(0.82))
                .text_color(rgb(LIGHT))
                .child(self.0),
        )
    }
}

/// Invisible space around the window. `KWin` can leave a thin strip of a moving window's outer edge
/// on the desktop. Nothing is drawn here, so there is nothing to leave behind.
pub const MARGIN: Pixels = px(4.);

/// The margin on each side. Sides against a screen edge or another tile have none.
fn margins(w: &mut Window) -> Edges<Pixels> {
    let Decorations::Client { tiling } = w.window_decorations() else {
        w.set_client_inset(px(0.));
        return Edges::default();
    };
    w.set_client_inset(MARGIN);
    let side = |tiled| if tiled { px(0.) } else { MARGIN };
    Edges {
        top: side(tiling.top),
        right: side(tiling.right),
        bottom: side(tiling.bottom),
        left: side(tiling.left),
    }
}

fn embedded_poster() -> AnyElement {
    img("splash.webp")
        .size_full()
        .object_fit(ObjectFit::Cover)
        .into_any_element()
}

fn backdrop(home: bool, wide: bool) -> Div {
    let overlay = div().absolute().left_0().top_0().bottom_0();
    if wide {
        overlay.w_full().bg(gpui::linear_gradient(
            90.,
            gpui::linear_color_stop(rgba(0x080f_20f2), 0.48),
            gpui::linear_color_stop(rgba(0x080f_200d), 0.92),
        ))
    } else {
        overlay
            .w(if home { r(33.) } else { r(42.) })
            .bg(gpui::linear_gradient(
                90.,
                gpui::linear_color_stop(rgba(if home { 0x080f_20a0 } else { 0x080f_20fa }), 0.58),
                gpui::linear_color_stop(rgba(0x080f_2000), 1.),
            ))
    }
}

impl Launcher {
    /// Place a page's content beside the splash art, scrolling when the window is short.
    fn content(&self, body: Div, home: bool, wide: bool, width: f32) -> Div {
        let left = if wide {
            r(4.7).into()
        } else {
            px(width * 0.06).into()
        };
        let column = r(if wide {
            42.48
        } else if home {
            19.4
        } else {
            29.
        });
        // Beside the cards on wide pages, below the title and clear of the window controls.
        let thumb_top = r(if wide { 6.27 } else { 2.1 });
        let page = div()
            .absolute()
            .left_0()
            .right_0()
            .top(if home { r(2.8) } else { r(0.) })
            .bottom_0()
            .flex()
            .flex_col()
            .justify_center()
            .when(wide, Styled::justify_start)
            .child(
                div()
                    .id("page-scroll")
                    .track_scroll(&self.scroll.handle)
                    // As wide as the window, so the wheel also works over the splash art.
                    .w_full()
                    .max_h_full()
                    .overflow_y_scroll()
                    .py_3()
                    .when(wide, |s| s.py(r(2.1)))
                    .pl(left)
                    .child(body.w(column)),
            );
        div()
            .absolute()
            .size_full()
            .child(page)
            .child(self.scroll.overlay(left, column, thumb_top))
    }
}

impl Render for Launcher {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let margin = margins(w);
        let size = w.viewport_size();
        let width = f32::from(size.width - margin.left - margin.right);
        let height = f32::from(size.height - margin.top - margin.bottom);
        let scale = (width / 1672.).min(height / 941.).clamp(0.7, 1.5);
        w.set_rem_size(px(20. * scale));
        let home =
            self.page == Page::Home || (self.page == Page::Status && self.transfer.is_some());
        let wide = matches!(self.page, Page::Proton | Page::General);
        self.scroll
            .open((!home).then_some((self.page, self.section)));
        let (splash, animate) = self.splash(w, cx);
        let body = if home {
            self.home(cx)
        } else if self.page == Page::Status {
            self.status(cx)
        } else {
            self.settings(cx)
        };
        let tools = self.window_controls(home, cx);
        let window = drag_surface(cx)
            .id("body")
            .role(Role::Application)
            .aria_label("Zenless launcher")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &TabNext, w, cx| w.focus_next(cx)))
            .on_action(cx.listener(|_, _: &TabPrevious, w, cx| w.focus_prev(cx)))
            .size_full()
            .overflow_hidden()
            .bg(rgb(INK))
            .text_color(rgb(LIGHT))
            .font_family("Inter")
            .text_size(r(1.))
            .child(
                img(splash)
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .with_loading(embedded_poster)
                    .with_fallback(embedded_poster)
                    .map(|image| {
                        if animate {
                            image.id("animated-splash").into_any_element()
                        } else {
                            image.into_any_element()
                        }
                    }),
            )
            .child(backdrop(home, wide))
            .child(div().absolute().top(r(1.)).right(r(1.4)).child(tools))
            .when(self.close_blocked, |s| {
                s.child(
                    div()
                        .absolute()
                        .right(r(1.4))
                        .top(r(3.6))
                        .py_2()
                        .px_3()
                        .rounded_lg()
                        .bg(rgb(INK))
                        .child(label("Stop the operation before closing.")),
                )
            })
            .child(self.content(body, home, wide, width));
        div()
            .size_full()
            .pt(margin.top)
            .pr(margin.right)
            .pb(margin.bottom)
            .pl(margin.left)
            .child(window)
    }
}
