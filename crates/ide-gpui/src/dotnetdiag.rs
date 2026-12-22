//! What a running .NET program does, in a tab: its System.Runtime counters (`dotnet-counters`) and heap snapshots
//! (`dotnet-gcdump`), of a program in the Run tool window or of one under the debugger. Closing the tab stops the tool.

use crate::backend::Backend;
use crate::icons;
use crate::locale::{message, messages, text};
use crate::prompt::Level;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::error::{ErrorData, ErrorKind};
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_host::Host;
use ide_profiler::dotnet_diag::{self, DotnetCounters, DotnetTarget, GcHeap, GcHeapType};
use ide_run::RunConfig;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

actions!(dotnetdiag, [ShowDotnetCounters, CaptureDotnetHeapSnapshot]);

/// Counter sessions and heap snapshots kept per project.
const KEEP: usize = 10;
const COUNTERS: &str = "dotnet-counters";
const GCDUMP: &str = "dotnet-gcdump";
const NUMBER: f32 = 104.;

/// Whether the tools can watch what `config` runs: a .NET program, not a test run.
pub fn supports(config: &RunConfig) -> bool {
    config.kind == "dotnet" && !config.is_test
}

/// The registry tool the IDE installed or the one on `PATH`; a missing one is offered for install.
async fn tool(host: &Arc<Host>, name: &'static str) -> IdeResult<PathBuf> {
    let data = host.local_data_dir.clone();
    let find = move || {
        let path = ide_tools::Tools::new(&data).info(name, &[])?.path;
        path.map(ide_core::IpcPath::into_path_buf).ok_or_else(|| IdeError::missing_tool(name))
    };
    host.blocking(find).await
}

/// The process the .NET program of `target` runs in or under.
fn root(host: &Host, target: DotnetTarget) -> IdeResult<u32> {
    let exited = || IdeError::invalid("The process has exited.");
    match target {
        DotnetTarget::Run { run } => {
            if host.remote.runs.contains(run) {
                return Err(IdeError::invalid(".NET counters and heap snapshots run on this machine only."));
            }
            let runs = host.processes.list();
            runs.into_iter().find(|r| r.id == run && r.running).and_then(|r| r.pid).ok_or_else(exited)
        }
        DotnetTarget::Debug { session } => host.debugger.debuggee_pid(session)?.ok_or_else(exited),
    }
}

/// `work` with the tool, the program's process and a new output folder below `kind`.
async fn attach<T: Send + 'static>(
    host: Arc<Host>,
    window: Arc<str>,
    name: &'static str,
    kind: &'static str,
    target: DotnetTarget,
    cancel: CancellationToken,
    work: impl FnOnce(PathBuf, u32, PathBuf, &CancellationToken) -> IdeResult<T> + Send + 'static,
) -> IdeResult<T> {
    let exe = tool(&host, name).await?;
    let root = root(&host, target)?;
    // A debugger launched the program itself; a run may still be building it.
    let wait = matches!(target, DotnetTarget::Run { .. });
    let out = host.project(&window)?.cache_dir.join(kind);
    host.blocking(move || {
        // The process first: a failed lookup leaves no empty folder behind.
        let pid = dotnet_diag::find_process(&exe, root, wait, &cancel)?;
        let dir = ide_run::wrap::new_output_dir(&out, KEEP)?;
        work(exe, pid, dir, &cancel)
    })
    .await
}

fn is_missing(e: &IdeError) -> bool {
    matches!(&e.data, Some(ErrorData::Tool { missing: true, .. }))
}

fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `bytes` in B, KB, MB or GB, 1024-based.
fn bytes(bytes: u64) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < 3 {
        value /= 1024.;
        unit += 1;
    }
    let unit = ["B", "KB", "MB", "GB"][unit];
    if unit == "B" { format!("{bytes} B") } else { format!("{value:.1} {unit}") }
}

/// The rows of the Counters tab: label and how its value reads.
pub fn counter_rows(c: &DotnetCounters) -> [(&'static str, String); 9] {
    let show = |v: Option<f64>, text: &dyn Fn(f64) -> String| v.map_or_else(|| "\u{2014}".to_owned(), text);
    let whole = |v: f64| grouped(v.max(0.).round() as u64);
    let rate = |v: f64| message("{n} / s", "n", &whole(v));
    let percent = |v: f64| format!("{v:.1} %");
    // The counters' own MB (1,000,000 bytes), as dotnet-counters prints them.
    let mb = |v: f64| format!("{v:.1} MB");
    [
        ("CPU usage", show(c.cpu, &percent)),
        ("Working set", show(c.working_set_mb, &mb)),
        ("GC heap size", show(c.gc_heap_mb, &mb)),
        ("Gen 0 collections", show(c.gen0_gcs, &rate)),
        ("Gen 1 collections", show(c.gen1_gcs, &rate)),
        ("Gen 2 collections", show(c.gen2_gcs, &rate)),
        ("Thread pool queue length", show(c.thread_pool_queue, &whole)),
        ("Thread pool threads", show(c.thread_pool_threads, &whole)),
        ("Exceptions", show(c.exceptions, &rate)),
    ]
}

#[derive(Clone, Debug, PartialEq)]
pub enum Watch {
    Connecting,
    Running,
    Stopped,
    Exited,
    Failed(String),
}

pub(crate) fn header(p: &theme::Palette) -> Div {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .px(px(8.))
        .py(px(4.))
        .border_b_1()
        .border_color(p.border)
}

pub(crate) fn button(id: &'static str, icon: &str, tip: &str, enabled: bool, cx: &App) -> Stateful<Div> {
    let p = theme::palette(cx);
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .size(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(metrics::control_radius())
        .tooltip(theme::tooltip(text(tip).to_string()))
        .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
        .when(!enabled, |d| d.opacity(0.5))
        .child(icons::icon(icon, metrics::ICON, cx))
}

pub(crate) fn failure(why: &str, cx: &App) -> Div {
    div().flex_none().px(px(8.)).py(px(4.)).text_color(theme::palette(cx).danger).child(why.to_owned())
}

/// The Counters tab.
pub struct CountersView {
    backend: Backend,
    workspace: WeakEntity<Workspace>,
    target: DotnetTarget,
    pub values: DotnetCounters,
    pub watch: Watch,
    cancel: CancellationToken,
    focus: FocusHandle,
}

impl CountersView {
    fn new(backend: Backend, workspace: WeakEntity<Workspace>, target: DotnetTarget, cx: &mut Context<Self>) -> Self {
        let (values, cancel, focus) = (DotnetCounters::default(), CancellationToken::new(), cx.focus_handle());
        let mut this = Self { backend, workspace, target, values, watch: Watch::Connecting, cancel, focus };
        this.start(cx);
        this
    }

    fn live(&self) -> bool {
        matches!(self.watch, Watch::Connecting | Watch::Running)
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.cancel = CancellationToken::new();
        self.watch = Watch::Connecting;
        let (cancel, target) = (self.cancel.clone(), self.target);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let task = self.backend.call_trusted(cx, move |host, w| {
            attach(host, w, COUNTERS, COUNTERS, target, cancel, move |exe, pid, dir, cancel| {
                dotnet_diag::monitor(&exe, pid, &dir, cancel, |c| _ = tx.unbounded_send(c.clone()))
            })
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(values) = rx.next().await {
                let set = |this: &mut Self, cx: &mut Context<Self>| {
                    (this.values, this.watch) = (values, Watch::Running);
                    cx.notify();
                };
                if this.update(cx, set).is_err() {
                    return;
                }
            }
            let result = task.await;
            this.update(cx, |this, cx| {
                this.watch = match result {
                    Ok(()) => Watch::Exited,
                    Err(e) if e.kind == ErrorKind::Cancelled => Watch::Stopped,
                    Err(e) => {
                        if is_missing(&e) {
                            offer(
                                &this.workspace,
                                COUNTERS,
                                "Watching .NET counters needs the tool dotnet-counters.",
                                cx,
                            );
                        }
                        Watch::Failed(e.message)
                    }
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn status(&self) -> String {
        match &self.watch {
            Watch::Connecting => text("Connecting to the .NET runtime\u{2026}").to_string(),
            Watch::Running => message("Watching process {pid}", "pid", &self.values.pid.to_string()),
            Watch::Stopped => text("Stopped. The last values are shown.").to_string(),
            Watch::Exited => text("The process exited.").to_string(),
            Watch::Failed(_) => text("Cannot read the counters.").to_string(),
        }
    }
}

impl Drop for CountersView {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Focusable for CountersView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CountersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let toggle = if self.live() {
            button("counters-stop", "stop", "Stop Watching", true, cx)
                .on_click(cx.listener(|this, _, _, _| this.cancel.cancel()))
        } else {
            let again = self.watch != Watch::Exited;
            button("counters-start", "run", "Watch Again", again, cx)
                .when(again, |d| d.on_click(cx.listener(|this, _, _, cx| this.start(cx))))
        };
        let rows = counter_rows(&self.values).into_iter().map(|(label, value)| {
            div()
                .h(metrics::row())
                .px(px(8.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(200.)).flex_none().truncate().text_color(p.fg_muted).child(text(label)))
                .child(div().w(px(NUMBER)).flex_none().text_right().child(value))
        });
        div()
            .id("dotnet-counters")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(header(&p).child(toggle).child(div().flex_1().min_w_0().truncate().child(self.status())))
            .children(if let Watch::Failed(why) = &self.watch { Some(failure(why, cx)) } else { None })
            .child(div().id("counters-rows").flex_1().min_h_0().py(px(4.)).overflow_y_scroll().children(rows))
    }
}

/// The types of `heap` whose name or module contains `filter`, largest first as reported.
fn filtered(heap: &GcHeap, filter: &str) -> Vec<GcHeapType> {
    let filter = filter.trim().to_lowercase();
    let hit = |t: &&GcHeapType| t.name.to_lowercase().contains(&filter) || t.module.to_lowercase().contains(&filter);
    heap.types.iter().filter(hit).cloned().collect()
}

/// The Heap Snapshot tab.
pub struct HeapView {
    backend: Backend,
    workspace: WeakEntity<Workspace>,
    target: DotnetTarget,
    pub heap: Option<GcHeap>,
    pub error: Option<String>,
    capturing: bool,
    filter: Entity<InputState>,
    rows: Rc<Vec<GcHeapType>>,
    cancel: CancellationToken,
    _filter: Subscription,
}

impl HeapView {
    fn new(
        backend: Backend,
        workspace: WeakEntity<Workspace>,
        target: DotnetTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(text("Filter types")));
        let changed = cx.subscribe(&filter, |this: &mut Self, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                this.arrange(cx);
            }
        });
        let mut this = Self {
            backend,
            workspace,
            target,
            heap: None,
            error: None,
            capturing: false,
            filter,
            rows: Rc::default(),
            cancel: CancellationToken::new(),
            _filter: changed,
        };
        this.capture(cx);
        this
    }

    fn arrange(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter.read(cx).value();
        self.rows = Rc::new(self.heap.as_ref().map(|h| filtered(h, &filter)).unwrap_or_default());
        cx.notify();
    }

    fn capture(&mut self, cx: &mut Context<Self>) {
        (self.capturing, self.error) = (true, None);
        let (cancel, target) = (self.cancel.clone(), self.target);
        let task = self.backend.call_trusted(cx, move |host, w| {
            attach(host, w, GCDUMP, "gcdumps", target, cancel, |exe, pid, dir, cancel| {
                dotnet_diag::gcdump(&exe, pid, &dir, cancel)
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.capturing = false;
                match result {
                    Ok(heap) => this.heap = Some(heap),
                    Err(e) => {
                        if is_missing(&e) {
                            offer(&this.workspace, GCDUMP, "Heap snapshots need the .NET tool dotnet-gcdump.", cx);
                        }
                        this.error = Some(e.message);
                    }
                }
                this.arrange(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Drop for HeapView {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Focusable for HeapView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter.focus_handle(cx)
    }
}

impl Render for HeapView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let number = |t: String| div().w(px(NUMBER)).flex_none().text_right().child(t);
        let line = move |name: AnyElement, cells: [String; 3]| {
            div()
                .h(metrics::row())
                .w_full()
                .px(px(8.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .child(name)
                .children(cells.map(number))
        };
        let status = match &self.heap {
            _ if self.capturing => text("Capturing a heap snapshot\u{2026}").to_string(),
            Some(h) => messages(
                "{objects} objects, {size}, process {pid}",
                &[("objects", &grouped(h.objects)), ("size", &bytes(h.bytes)), ("pid", &h.pid.to_string())],
            ),
            None => text("No heap snapshot").to_string(),
        };
        let again = !self.capturing;
        let file = self.heap.as_ref().map(|h| h.file.to_path_buf());
        let top = header(&p)
            .child(
                button("heap-again", "refresh", "Capture Again", again, cx)
                    .when(again, |d| d.on_click(cx.listener(|this, _, _, cx| this.capture(cx)))),
            )
            .children(file.map(|file| {
                button("heap-reveal", "folder", "Reveal in Finder", true, cx)
                    .on_click(move |_, _, cx| cx.reveal_path(&file))
            }))
            .child(div().flex_1().min_w_0().truncate().child(status))
            .child(div().w(px(200.)).flex_none().child(Input::new(&self.filter).small()));
        let table = self.heap.is_some().then(|| {
            let rows = self.rows.clone();
            let title = |t: &str| text(t).to_string();
            let name = div().flex_1().min_w_0().truncate().child(title("Type")).into_any_element();
            let list = uniform_list(
                "heap-rows",
                rows.len(),
                cx.processor(move |_, range: std::ops::Range<usize>, _, _| {
                    let row = |i: usize| {
                        let t = &rows[i];
                        let name = div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .gap(px(8.))
                            .child(div().truncate().child(t.name.clone()))
                            .child(div().truncate().text_color(p.fg_muted).child(t.module.clone()));
                        line(name.into_any_element(), [grouped(t.count), bytes(t.size), bytes(t.total)])
                            .hover(|d| d.bg(p.hover))
                    };
                    range.map(row).collect::<Vec<_>>()
                }),
            );
            let note = "Live objects by type, largest first. Object Size is one object of the type, so totals of \
                        strings and arrays are estimates. Open the .gcdump file in PerfView or Visual Studio for paths \
                        to roots.";
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(div().flex_none().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child(text(note)))
                .child(
                    line(name, [title("Count"), title("Object Size"), title("Total Size")])
                        .text_color(p.fg_muted)
                        .border_b_1()
                        .border_color(p.border),
                )
                .child(list.flex_1().min_h_0())
        });
        div()
            .id("dotnet-heap")
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(top)
            .children(self.error.as_ref().map(|why| failure(why, cx)))
            .children(table)
    }
}

/// The balloon for a missing tool, with Install.
fn offer(workspace: &WeakEntity<Workspace>, name: &'static str, why: &str, cx: &mut App) {
    let why = text(why).to_string();
    workspace
        .update(cx, |w, cx| {
            w.tool_prompts().clone().update(cx, |t, cx| t.offer_tool(name.to_owned(), Level::Warning, why, cx));
        })
        .ok();
}

fn open(w: &mut Workspace, title: String, icon: &'static str, view: AnyView, cx: &mut Context<Workspace>) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tab = crate::editor::ViewTab { key: format!("dotnetdiag:{serial}"), title: title.into(), icon, view };
    w.editors().update(cx, |a, cx| a.open_view(tab, cx));
}

pub fn show_counters(w: &mut Workspace, target: DotnetTarget, name: &str, cx: &mut Context<Workspace>) {
    let (backend, weak) = (w.backend().clone(), cx.weak_entity());
    let view = cx.new(|cx| CountersView::new(backend, weak, target, cx));
    open(w, message("Counters: {name}", "name", name), "counters", view.into(), cx);
}

pub fn capture_heap(
    w: &mut Workspace,
    target: DotnetTarget,
    name: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let (backend, weak) = (w.backend().clone(), cx.weak_entity());
    let view = cx.new(|cx| HeapView::new(backend, weak, target, window, cx));
    open(w, message("Heap: {name}", "name", name), "heap-snapshot", view.into(), cx);
}

/// The .NET program of the active Run tab while it runs, else the one the active debug session launched.
pub fn target(w: &Workspace, cx: &App) -> Option<(DotnetTarget, String)> {
    let run = w.run_bar().read(cx).run().read(cx);
    if let Some((id, name)) = run.dotnet_running() {
        return Some((DotnetTarget::Run { run: id }, name));
    }
    let (session, name) = w.debugger().read(cx).dotnet_session()?;
    Some((DotnetTarget::Debug { session }, name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn counters_read_with_their_units_and_a_dash_until_reported() {
        let c = DotnetCounters {
            cpu: Some(12.34),
            gen0_gcs: Some(3.),
            thread_pool_threads: Some(1204.),
            ..Default::default()
        };
        let rows = counter_rows(&c);
        assert_eq!(rows[0].1, "12.3 %");
        assert_eq!(rows[1].1, "\u{2014}");
        assert_eq!(rows[3].1, "3 / s");
        assert_eq!(rows[7].1, "1,204");
    }

    #[test]
    fn sizes_are_1024_based() {
        assert_eq!(bytes(900), "900 B");
        assert_eq!(bytes(1536), "1.5 KB");
        assert_eq!(bytes(3 << 30), "3.0 GB");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }
}
