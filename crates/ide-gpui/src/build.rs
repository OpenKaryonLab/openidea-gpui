//! The Build tool window: runs Build / Rebuild through the host (`build_run`) and lists the messages it reports;
//! a click on a message with a place opens the file there.

use crate::backend::Backend;
use crate::icons;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, unbounded};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_build::compile::{BuildEvent, BuildKind, BuildMessage};
use ide_core::{RequestId, Severity};
use ide_host::ops::{self, Channel};
use std::ops::Range;
use std::path::PathBuf;

const MAX_MESSAGES: usize = 5000;

/// The messages of one file, worst first inside the tree and by place inside the file.
struct Group {
    path: PathBuf,
    msgs: Vec<usize>,
    errors: usize,
    warnings: usize,
}

#[derive(Clone, Copy)]
enum Row {
    Root,
    File(usize),
    Message(usize),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    Running,
    Success,
    Failed { errors: u32, warnings: u32 },
    Cancelled,
}

/// The muted text next to the title of the root row (web `rootDetail`).
fn root_detail(o: Outcome) -> String {
    match o {
        Outcome::Running => "running\u{2026}".into(),
        Outcome::Cancelled => "cancelled".into(),
        Outcome::Success => "Finished".into(),
        Outcome::Failed { errors, warnings } => {
            let plural = |n: u32, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
            match (errors, warnings) {
                (0, 0) => "failed".into(),
                (e, 0) => plural(e, "error"),
                (0, w) => plural(w, "warning"),
                (e, w) => format!("{}, {}", plural(e, "error"), plural(w, "warning")),
            }
        }
    }
}

fn rank(s: Severity) -> u8 {
    match s {
        Severity::Error => 0,
        Severity::Warning => 1,
        _ => 2,
    }
}

/// Files with messages (errors first, then by path) and the indexes of the messages that name no file. Without
/// `show_warnings` the warnings are left out, and with them the files that have nothing else.
fn group(messages: &[BuildMessage], show_warnings: bool) -> (Vec<Group>, Vec<usize>) {
    let mut by_file: Vec<Group> = Vec::new();
    let mut general = Vec::new();
    let shown = |m: &BuildMessage| show_warnings || m.severity != Severity::Warning;
    for (i, m) in messages.iter().enumerate().filter(|(_, m)| shown(m)) {
        let Some(path) = &m.path else {
            general.push(i);
            continue;
        };
        let at = by_file.iter().position(|g| g.path == path.0).unwrap_or_else(|| {
            by_file.push(Group { path: path.0.clone(), msgs: Vec::new(), errors: 0, warnings: 0 });
            by_file.len() - 1
        });
        let g = &mut by_file[at];
        g.msgs.push(i);
        match m.severity {
            Severity::Error => g.errors += 1,
            Severity::Warning => g.warnings += 1,
            _ => {}
        }
    }
    for g in &mut by_file {
        let key = |i: &usize| {
            let m = &messages[*i];
            let start = m.range.map(|r| (r.start.line, r.start.col)).unwrap_or_default();
            (start, rank(m.severity))
        };
        g.msgs.sort_by_key(key);
    }
    let worst = |g: &Group| g.msgs.iter().map(|i| rank(messages[*i].severity)).min().unwrap_or(2);
    by_file.sort_by(|a, b| worst(a).cmp(&worst(b)).then_with(|| a.path.cmp(&b.path)));
    (by_file, general)
}

/// The files of `messages`, once each: their problems are cleared when the next build starts.
fn message_files(messages: &[BuildMessage]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = messages.iter().filter_map(|m| m.path.as_ref().map(|p| p.to_path_buf())).collect();
    files.sort();
    files.dedup();
    files
}

fn counts(errors: usize, warnings: usize) -> String {
    let word = |n: usize, w: &str| (n > 0).then(|| format!("{n} {w}{}", if n == 1 { "" } else { "s" }));
    [word(errors, "error"), word(warnings, "warning")].into_iter().flatten().collect::<Vec<_>>().join(", ")
}

const SHOW_WARNINGS_KEY: &str = "build-show-warnings";

/// What the Build window runs, and runs again with Rebuild Last.
#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    /// Builds the project; `cmake` names a CMake build configuration (a target's), else everything builds.
    Project {
        kind: BuildKind,
        cmake: Option<String>,
    },
    /// `dotnet format` of a solution or project; `verify` only reports what it would change.
    DotnetFormat {
        file: PathBuf,
        verify: bool,
    },
    /// `dotnet build` of the project a run configuration starts.
    DotnetBuild {
        file: PathBuf,
        options: Vec<String>,
    },
    DotnetPublish {
        file: PathBuf,
        options: Vec<String>,
    },
    DotnetEf {
        file: PathBuf,
        startup: PathBuf,
        framework: String,
        configuration: String,
        build: bool,
        args: Vec<String>,
    },
    T4 {
        file: PathBuf,
    },
}

impl Job {
    /// The job leaves compiled classes behind: HotSwap and run configurations look at them.
    fn compiles(&self) -> bool {
        matches!(self, Job::Project { .. } | Job::DotnetBuild { .. })
    }

    fn running(&self) -> &'static str {
        match self {
            Job::Project { .. } | Job::DotnetBuild { .. } => "Building\u{2026}",
            Job::DotnetFormat { .. } => "Formatting\u{2026}",
            Job::DotnetPublish { .. } => "Publishing\u{2026}",
            Job::DotnetEf { .. } => "Running dotnet ef\u{2026}",
            Job::T4 { .. } => "Running T4 template\u{2026}",
        }
    }
}

type BuildCallback = Box<dyn FnOnce(bool, &mut Context<BuildPanel>)>;

pub struct BuildPanel {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    title: Option<String>,
    messages: Vec<BuildMessage>,
    groups: Vec<Group>,
    general: Vec<usize>,
    stale: bool,
    show_warnings: bool,
    collapsed: std::collections::HashSet<PathBuf>,
    rows: Vec<Row>,
    status: Option<String>,
    running: bool,
    outcome: Option<Outcome>,
    duration_ms: Option<f64>,
    request: Option<RequestId>,
    cancelling: bool,
    last: Job,
    /// The files of the last build's messages: the next build clears their problems first.
    files: Vec<PathBuf>,
    then: Option<BuildCallback>,
    window: Option<AnyWindowHandle>,
    _events: Option<Task<()>>,
}

impl BuildPanel {
    pub fn new(workspace: WeakEntity<Workspace>, backend: Backend, _: &mut Context<Self>) -> Self {
        let show_warnings = crate::session::ui_load(&backend.dirs.data, SHOW_WARNINGS_KEY).unwrap_or(true);
        Self {
            workspace,
            backend,
            title: None,
            messages: Vec::new(),
            groups: Vec::new(),
            general: Vec::new(),
            stale: false,
            show_warnings,
            collapsed: Default::default(),
            rows: Vec::new(),
            status: None,
            running: false,
            outcome: None,
            duration_ms: None,
            request: None,
            cancelling: false,
            last: Job::Project { kind: BuildKind::Build, cmake: None },
            files: Vec::new(),
            then: None,
            window: None,
            _events: None,
        }
    }

    pub fn messages(&self) -> &[BuildMessage] {
        &self.messages
    }

    /// The files of the tree with their message counts (errors, warnings), in the order shown.
    pub fn files(&self) -> Vec<(&std::path::Path, usize, usize)> {
        self.groups.iter().map(|g| (g.path.as_path(), g.errors, g.warnings)).collect()
    }

    pub fn show_warnings(&self) -> bool {
        self.show_warnings
    }

    /// Show Warnings, on by default: off, the tree holds the errors only. Kept across builds and restarts.
    pub fn set_show_warnings(&mut self, on: bool, cx: &mut Context<Self>) {
        self.show_warnings = on;
        self.stale = true;
        crate::session::ui_store(&self.backend.dirs.data, SHOW_WARNINGS_KEY, &on);
        cx.notify();
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    pub fn outcome(&self) -> Option<String> {
        self.outcome.map(root_detail)
    }

    /// Stops the running build; the root row says `cancelled` once it has ended.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let (true, Some(id)) = (self.running, self.request) {
            self.cancelling = true;
            self.status = Some("Cancelling\u{2026}".into());
            ops::project::cancel_request(&self.backend.host, id);
            cx.notify();
        }
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn apply(&mut self, event: BuildEvent, cx: &mut Context<Self>) {
        match event {
            BuildEvent::Started { title, .. } => {
                self.title = Some(title);
                self.messages.clear();
                self.collapsed.clear();
                self.stale = true;
            }
            BuildEvent::Message { message } if self.messages.len() < MAX_MESSAGES => {
                self.messages.push(message);
                self.stale = true;
            }
            BuildEvent::Progress { message, .. } => self.status = Some(message),
            _ => {}
        }
        cx.notify();
    }

    /// Build / Rebuild Project: `cmake` names the CMake build configuration to run (the selected target's, see
    /// [`Workspace::selected_cmake_build`]), else the whole project builds.
    pub fn start(&mut self, kind: BuildKind, cmake: Option<String>, cx: &mut Context<Self>) {
        self.begin(Job::Project { kind, cmake }, None, cx);
    }

    /// Starts a build and tells `then` whether it succeeded (false when one is running already). `cmake` names the
    /// CMake build configuration to run (a target's), else the whole project builds.
    pub fn start_then(&mut self, kind: BuildKind, cmake: Option<String>, then: BuildCallback, cx: &mut Context<Self>) {
        self.begin(Job::Project { kind, cmake }, Some(then), cx);
    }

    /// Runs `job` and tells `then` whether it succeeded.
    pub fn run_job(&mut self, job: Job, then: BuildCallback, cx: &mut Context<Self>) {
        self.begin(job, Some(then), cx);
    }

    /// What runs now or ran last.
    pub fn last_job(&self) -> &Job {
        &self.last
    }

    fn begin(&mut self, job: Job, then: Option<BuildCallback>, cx: &mut Context<Self>) {
        if self.running {
            if let Some(then) = then {
                then(false, cx);
            }
            return;
        }
        self.then = then;
        self.running = true;
        self.cancelling = false;
        self.last = job.clone();
        let compiles = job.compiles();
        let clear = std::mem::take(&mut self.files);
        self.outcome = Some(Outcome::Running);
        self.duration_ms = None;
        let request = RequestId::next();
        self.request = Some(request);
        self.status = Some(crate::locale::text(job.running()).to_string());
        let (tx, mut rx): (_, UnboundedReceiver<BuildEvent>) = unbounded();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let channel = Channel::new(move |e: BuildEvent| {
                tx.unbounded_send(e).ok();
            });
            use ops::build as b;
            match job {
                Job::Project { kind, cmake } => {
                    b::build_run(&host, &w, kind, None, cmake, request, clear, channel).await
                }
                Job::DotnetFormat { file, verify } => {
                    b::build_dotnet_format(&host, &w, file, verify, request, clear, channel).await
                }
                Job::DotnetBuild { file, options } => {
                    b::build_dotnet_project(&host, &w, file, options, request, clear, channel).await
                }
                Job::DotnetPublish { file, options } => {
                    b::build_dotnet_publish(&host, &w, file, options, request, clear, channel).await
                }
                Job::DotnetEf { file, startup, framework, configuration, build, args } => {
                    b::build_dotnet_ef(
                        &host,
                        &w,
                        file,
                        startup,
                        framework,
                        configuration,
                        build,
                        args,
                        request,
                        clear,
                        channel,
                    )
                    .await
                }
                Job::T4 { file } => b::build_dotnet_t4(&host, &w, file, request, clear, channel).await,
            }
        });
        self._events = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                if this.update(cx, |this, cx| this.apply(event, cx)).is_err() {
                    return;
                }
            }
        }));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.running = false;
                let ok = result.as_ref().is_ok_and(|r| r.success);
                this.request = None;
                this.duration_ms = result.as_ref().ok().map(|r| r.duration_ms);
                this.files = message_files(result.as_ref().map_or(&[][..], |r| &r.messages));
                this.outcome = Some(match &result {
                    _ if this.cancelling => Outcome::Cancelled,
                    Ok(r) if r.success => Outcome::Success,
                    Ok(r) => Outcome::Failed { errors: r.errors, warnings: r.warnings },
                    Err(_) => Outcome::Failed { errors: 0, warnings: 0 },
                });
                if this.cancelling {
                    this.status = Some("Build cancelled".into());
                    if let Some(then) = this.then.take() {
                        then(false, cx);
                    }
                    cx.notify();
                    return;
                }
                this.status = Some(match result {
                    Ok(r) => format!(
                        "{} {}: {} errors, {} warnings in {:.1} s",
                        r.title,
                        if r.success { "finished" } else { "failed" },
                        r.errors,
                        r.warnings,
                        r.duration_ms / 1000.
                    ),
                    Err(e) => e.message,
                });
                if let Some(then) = this.then.take() {
                    then(ok, cx);
                }
                if ok
                    && compiles
                    && let Some(ws) = this.workspace.upgrade()
                {
                    let debugger = ws.read(cx).debugger().clone();
                    debugger.update(cx, |d, cx| d.after_compile(cx));
                }
                // A build can configure a project (CMake) or generate sources: what it can run may have changed.
                if compiles && let Some(ws) = this.workspace.upgrade() {
                    let run = ws.read(cx).run_bar().read(cx).run().clone();
                    run.update(cx, |r, cx| r.schedule_reload(cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn regroup(&mut self) {
        if self.stale {
            (self.groups, self.general) = group(&self.messages, self.show_warnings);
            self.stale = false;
        }
        self.rows.clear();
        if self.title.is_some() && self.outcome.is_some() {
            self.rows.push(Row::Root);
        }
        for (gi, g) in self.groups.iter().enumerate() {
            self.rows.push(Row::File(gi));
            if !self.collapsed.contains(&g.path) {
                self.rows.extend(g.msgs.iter().map(|i| Row::Message(*i)));
            }
        }
        self.rows.extend(self.general.iter().map(|i| Row::Message(*i)));
    }

    fn toggle(&mut self, gi: usize, cx: &mut Context<Self>) {
        let Some(g) = self.groups.get(gi) else { return };
        if !self.collapsed.remove(&g.path) {
            self.collapsed.insert(g.path.clone());
        }
        cx.notify();
    }

    fn open(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(m) = self.messages.get(i) else { return };
        let (Some(path), Some(window), Some(workspace)) = (m.path.clone(), self.window, self.workspace.upgrade())
        else {
            return;
        };
        let pos = m.range.map(|r| r.start);
        let path: PathBuf = path.0;
        cx.defer(move |cx| {
            window.update(cx, |_, window, cx| workspace.update(cx, |w, cx| w.open_file(path, pos, window, cx))).ok();
        });
    }
}

impl Render for BuildPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window = Some(window.window_handle());
        self.regroup();
        let p = *theme::palette(cx);
        let (running, last) = (self.running, self.last.clone());
        let button = |id: &'static str, icon: &'static str, tip: &'static str, enabled: bool, cx: &App| {
            div()
                .id(id)
                .debug_selector(move || id.to_string())
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
                .when(!enabled, |d| d.opacity(0.4))
                .tooltip(theme::tooltip(tip.to_owned()))
                .child(icons::icon(icon, metrics::ICON, cx))
        };
        let header =
            div()
                .flex_none()
                .h(px(28.))
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .child(button("build-run", "rerun", "Rebuild Last", !running, cx).when(!running, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| this.begin(last.clone(), None, cx)))
                }))
                .child(
                    button("build-stop", "stop", "Stop Build", running, cx)
                        .when(running, |d| d.on_click(cx.listener(|this, _, _, cx| this.stop(cx)))),
                )
                .child(
                    button("build-warnings", "warning", "Show Warnings", true, cx)
                        .when(self.show_warnings, |d| d.bg(p.selected))
                        .on_click(cx.listener(|this, _, _, cx| this.set_show_warnings(!this.show_warnings, cx))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_color(p.fg_muted)
                        .child(self.status.clone().unwrap_or_default()),
                );
        let list = uniform_list(
            "build-rows",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let p = *theme::palette(cx);
                range
                    .filter_map(|i| this.rows.get(i).map(|r| (i, *r)))
                    .map(|(i, row)| {
                        let line = div()
                            .id(("build-row", i))
                            .w_full()
                            .debug_selector(move || format!("build-row-{i}"))
                            .h(metrics::row())
                            .px_2()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .cursor_pointer()
                            .hover(|d| d.bg(p.hover));
                        match row {
                            Row::Root => {
                                let o = this.outcome.unwrap_or(Outcome::Running);
                                let icon = match o {
                                    Outcome::Running => "test-pending",
                                    Outcome::Success => "success",
                                    Outcome::Failed { .. } => "error",
                                    Outcome::Cancelled => "warning",
                                };
                                let elapsed = (o != Outcome::Running)
                                    .then(|| this.duration_ms.map(crate::testtree::format_duration))
                                    .flatten();
                                line.child(icons::icon(icon, px(14.), cx))
                                    .child(
                                        div()
                                            .flex_none()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(this.title.clone().unwrap_or_default()),
                                    )
                                    .child(div().flex_1().min_w_0().text_color(p.fg_muted).child(root_detail(o)))
                                    .children(elapsed.map(|t| div().flex_none().text_color(p.fg_muted).child(t)))
                            }
                            Row::File(gi) => {
                                let g = &this.groups[gi];
                                let open = !this.collapsed.contains(&g.path);
                                let dir: Vec<_> =
                                    g.path.parent().into_iter().flat_map(|d| d.components().rev().take(2)).collect();
                                let dir = dir
                                    .iter()
                                    .rev()
                                    .map(|c| c.as_os_str().to_string_lossy())
                                    .collect::<Vec<_>>()
                                    .join("/");
                                let name =
                                    g.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                                line.child(icons::icon(
                                    if open { "chevron-down" } else { "chevron-right" },
                                    px(14.),
                                    cx,
                                ))
                                .child(div().flex_none().font_weight(FontWeight::MEDIUM).child(name))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .text_color(p.fg_muted)
                                        .child(dir),
                                )
                                .child(div().flex_none().text_color(p.fg_muted).child(counts(g.errors, g.warnings)))
                                .on_click(cx.listener(move |this, _, _, cx| this.toggle(gi, cx)))
                            }
                            Row::Message(mi) => {
                                let m = &this.messages[mi];
                                let place = m.range.map(|r| format!(":{}:{}", r.start.line + 1, r.start.col + 1));
                                let icon = if m.severity == Severity::Error { "error" } else { "warning" };
                                line.when(m.path.is_some(), |d| d.pl(px(20.)))
                                    .child(icons::icon(icon, px(14.), cx))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(m.text.lines().next().unwrap_or("").to_owned()),
                                    )
                                    .children(place.map(|t| div().flex_none().text_color(p.fg_muted).child(t)))
                                    .on_click(cx.listener(move |this, _, _, cx| this.open(mi, cx)))
                            }
                        }
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .size_full();
        div().size_full().flex().flex_col().child(header).child(div().flex_1().min_h_0().child(list))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn without_warnings_a_file_that_has_only_warnings_is_left_out() {
        let message = |path: Option<&str>, severity| BuildMessage {
            severity,
            text: "m".into(),
            path: path.map(|p| PathBuf::from(p).into()),
            range: None,
            code: None,
        };
        let messages = [
            message(Some("/a"), Severity::Warning),
            message(Some("/b"), Severity::Warning),
            message(Some("/b"), Severity::Error),
            message(None, Severity::Warning),
            message(None, Severity::Error),
        ];
        let (files, general) = group(&messages, true);
        assert_eq!((files.len(), general.len()), (2, 2));
        let (files, general) = group(&messages, false);
        assert_eq!(
            files.iter().map(|g| (g.path.clone(), g.msgs.clone())).collect::<Vec<_>>(),
            [("/b".into(), vec![2])]
        );
        assert_eq!(general, [4]);
    }

    #[test]
    fn the_root_row_says_what_became_of_the_build() {
        assert_eq!(root_detail(Outcome::Running), "running\u{2026}");
        assert_eq!(root_detail(Outcome::Cancelled), "cancelled");
        assert_eq!(root_detail(Outcome::Success), "Finished");
        assert_eq!(root_detail(Outcome::Failed { errors: 1, warnings: 2 }), "1 error, 2 warnings");
        assert_eq!(root_detail(Outcome::Failed { errors: 0, warnings: 0 }), "failed");
    }
}
