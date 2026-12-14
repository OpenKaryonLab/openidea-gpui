//! The reports of the Google sanitizers (AddressSanitizer, LeakSanitizer, ThreadSanitizer, UndefinedBehaviorSanitizer,
//! MemorySanitizer) in a run's output, as CLion's Sanitizers tab: one node per report, its stack traces under it, each
//! frame a link to its line; frames outside the project are dimmed.

use crate::icons;
use crate::links::FileTarget;
use crate::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_run::RunConfig;
use regex::Regex;
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

actions!(sanitizers, [Up, Down, Left, Right, Open]);

static ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").unwrap());
/// `==4242==ERROR: AddressSanitizer: heap-use-after-free on address …`, `WARNING: ThreadSanitizer: data race (pid=…)`.
static START: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:==\d+==\s*)?(?:ERROR|WARNING): (\w+Sanitizer): (.+)$").unwrap());
/// UndefinedBehaviorSanitizer's `file:line:col: runtime error: message`.
static RUNTIME_ERROR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?):(\d+):(\d+): runtime error: (.+)$").unwrap());
static SUMMARY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^SUMMARY: (\w+Sanitizer): (.+)$").unwrap());
/// `#3 0x55e8a058dc83 in main /src/a.cpp:6:25`, ThreadSanitizer's `#0 bump() /src/a.cpp:3:53 (app+0xe0b1c)`.
static FRAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*#(\d+)\s+(?:0x[0-9a-fA-F]+\s+)?(?:in\s+)?(.*)$").unwrap());
/// `(app+0x2c344)`, `(/lib/libc.so.6+0x29d90)`, macOS's `(a.out:arm64+0x100003f2c)`.
static MODULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\(([^()\s]+)\+0x[0-9a-fA-F]+\)$").unwrap());
static LOCATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+?):(\d+)(?::(\d+))?$").unwrap());

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sanitizer {
    Address,
    Leak,
    Thread,
    Undefined,
    Memory,
    /// Valgrind's Memcheck: its errors come from the XML file of a run under it.
    Valgrind,
    Other,
}

impl Sanitizer {
    fn of(name: &str) -> Self {
        match name {
            "AddressSanitizer" => Self::Address,
            "LeakSanitizer" => Self::Leak,
            "ThreadSanitizer" => Self::Thread,
            "UndefinedBehaviorSanitizer" => Self::Undefined,
            "MemorySanitizer" => Self::Memory,
            _ => Self::Other,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Address => "AddressSanitizer",
            Self::Leak => "LeakSanitizer",
            Self::Thread => "ThreadSanitizer",
            Self::Undefined => "UndefinedBehaviorSanitizer",
            Self::Memory => "MemorySanitizer",
            Self::Valgrind => "Valgrind Memcheck",
            Self::Other => "Sanitizer",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub index: u32,
    pub function: String,
    /// As printed: absolute, or relative to the directory the program was compiled in.
    pub file: Option<String>,
    pub line: Option<u32>,
    pub col: Option<u32>,
    /// The binary or library of a frame without a source line.
    pub module: Option<String>,
    /// A file of the project rather than of the system or the sanitizer runtime.
    pub project: bool,
}

impl Frame {
    pub fn target(&self) -> Option<FileTarget> {
        Some(FileTarget { path: self.file.clone()?, line: self.line, col: self.col, by_name: false })
    }

    /// `uaf.cpp:6`, or the module of a frame without a line.
    pub fn place(&self) -> String {
        match (&self.file, self.line) {
            (Some(file), Some(line)) => {
                format!("{}:{line}", Path::new(file).file_name().map_or(file.clone(), |n| n.to_string_lossy().into()))
            }
            (Some(file), None) => file.clone(),
            _ => self.module.clone().unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trace {
    /// `freed by thread T0 here`, `Direct leak of 32 byte(s) in 1 object(s) allocated from`.
    pub title: String,
    pub frames: Vec<Frame>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub sanitizer: Sanitizer,
    /// `heap-use-after-free on address 0x502000000014`, `signed integer overflow: …`.
    pub title: String,
    /// Where UndefinedBehaviorSanitizer reported it (its stack trace is off by default).
    pub location: Option<Frame>,
    pub traces: Vec<Trace>,
    pub summary: Option<String>,
}

impl Report {
    /// The frame a double click on the report opens: the first one in the project.
    pub fn top_frame(&self) -> Option<&Frame> {
        let frames = self.traces.iter().flat_map(|t| &t.frames);
        frames.clone().find(|f| f.project && f.line.is_some()).or_else(|| self.location.as_ref().filter(|f| f.project))
    }
}

fn frame(index: u32, rest: &str, root: Option<&Path>, cwd: Option<&Path>) -> Frame {
    let mut rest = rest.trim();
    if let Some(at) = rest.find(" (BuildId: ") {
        rest = rest[..at].trim_end();
    }
    let mut module = None;
    if let Some((head, tail)) = rest.rsplit_once(" (")
        && let Some(c) = MODULE.captures(&format!("({tail}"))
    {
        module = Some(c[1].to_owned());
        rest = head.trim_end();
    }
    let (mut function, mut file, mut line, mut col) = (rest.to_owned(), None, None, None);
    if let Some((head, last)) = rest.rsplit_once(' ') {
        if last == "<null>" {
            function = head.to_owned();
        } else if let Some(c) = LOCATION.captures(last).filter(|_| !last.starts_with('(')) {
            function = head.to_owned();
            file = Some(c[1].to_owned());
            line = c[2].parse().ok();
            col = c.get(3).and_then(|m| m.as_str().parse().ok());
        }
    }
    if function == "<null>" {
        function.clear();
    }
    let project = file.as_deref().is_some_and(|f| in_project(f, root, cwd));
    Frame { index, function, file, line, col, module, project }
}

pub(crate) fn in_project(file: &str, root: Option<&Path>, cwd: Option<&Path>) -> bool {
    let Some(root) = root else { return false };
    let path = Path::new(file);
    let path = match (path.is_absolute(), cwd) {
        (true, _) => path.to_path_buf(),
        (false, Some(cwd)) => cwd.join(path),
        (false, None) => root.join(path),
    };
    path.starts_with(root) && path.is_file()
}

fn clean_title(sanitizer: Sanitizer, text: &str) -> String {
    let mut t = text.trim();
    for cut in [" at pc ", " (pid="] {
        if let Some(at) = t.find(cut) {
            t = &t[..at];
        }
    }
    match sanitizer {
        Sanitizer::Leak if t == "detected memory leaks" => "Memory leaks".to_owned(),
        _ => t.to_owned(),
    }
}

/// The most output of an unfinished line that is kept: a longer one drops its oldest bytes.
const MAX_PENDING: usize = 64 * 1024;

/// The reports found in a run's output so far.
#[derive(Debug, Default)]
pub struct Reports {
    pub reports: Vec<Report>,
    root: Option<PathBuf>,
    cwd: Option<PathBuf>,
    pending: String,
    /// The report the lines belong to.
    open: Option<usize>,
    /// The last line of the open report that was not a frame: the title of a trace that starts next.
    title: Option<String>,
    in_trace: bool,
}

impl Reports {
    pub fn new(root: Option<PathBuf>, cwd: Option<PathBuf>) -> Self {
        Self { root, cwd, ..Self::default() }
    }

    /// Takes a chunk of output; whether a report was added or grew.
    pub fn push(&mut self, text: &str) -> bool {
        self.pending.push_str(text);
        let mut changed = false;
        while let Some(at) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=at).collect();
            changed |= self.line(&ANSI.replace_all(line.trim_end_matches(['\n', '\r']), ""));
        }
        if let Some(over) = self.pending.len().checked_sub(MAX_PENDING) {
            let cut = (over..=self.pending.len()).find(|&i| self.pending.is_char_boundary(i)).unwrap_or(0);
            self.pending.drain(..cut);
        }
        changed
    }

    pub fn finish(&mut self) -> bool {
        let rest = std::mem::take(&mut self.pending);
        self.line(&ANSI.replace_all(rest.trim_end(), ""))
    }

    fn start(&mut self, report: Report) -> bool {
        self.reports.push(report);
        self.open = Some(self.reports.len() - 1);
        self.title = None;
        self.in_trace = false;
        true
    }

    fn line(&mut self, line: &str) -> bool {
        if let Some(c) = START.captures(line) {
            let sanitizer = Sanitizer::of(&c[1]);
            let title = clean_title(sanitizer, &c[2]);
            return self.start(Report { sanitizer, title, location: None, traces: Vec::new(), summary: None });
        }
        if let Some(c) = RUNTIME_ERROR.captures(line) {
            let location = Some(Frame {
                index: 0,
                function: String::new(),
                file: Some(c[1].to_owned()),
                line: c[2].parse().ok(),
                col: c[3].parse().ok(),
                module: None,
                project: in_project(&c[1], self.root.as_deref(), self.cwd.as_deref()),
            });
            let title = c[4].trim().to_owned();
            return self.start(Report {
                sanitizer: Sanitizer::Undefined,
                title,
                location,
                traces: Vec::new(),
                summary: None,
            });
        }
        if let Some(c) = SUMMARY.captures(line) {
            let sanitizer = Sanitizer::of(&c[1]);
            // A summary closes the open report; UndefinedBehaviorSanitizer's follows a report already closed.
            let at = self.open.or_else(|| {
                let last = self.reports.len().checked_sub(1)?;
                (self.reports[last].summary.is_none()).then_some(last)
            });
            self.open = None;
            if let Some(report) = at.and_then(|i| self.reports.get_mut(i)) {
                let compatible = report.sanitizer == sanitizer
                    || matches!((report.sanitizer, sanitizer), (Sanitizer::Leak, Sanitizer::Address));
                if compatible {
                    report.summary = Some(c[2].trim().to_owned());
                    return true;
                }
            }
            return false;
        }
        let Some(open) = self.open else { return false };
        if let Some(c) = FRAME.captures(line) {
            let index = c[1].parse().unwrap_or(0);
            let frame = frame(index, &c[2], self.root.as_deref(), self.cwd.as_deref());
            let report = &mut self.reports[open];
            if !self.in_trace || index == 0 {
                let title = self.title.take().unwrap_or_else(|| "Stack trace".to_owned());
                report.traces.push(Trace { title, frames: Vec::new() });
                self.in_trace = true;
            }
            report.traces.last_mut().unwrap().frames.push(frame);
            return true;
        }
        self.in_trace = false;
        let text = line.trim();
        if text.is_empty() {
            return false;
        }
        if self.reports[open].sanitizer == Sanitizer::Undefined {
            // Its report is the error line and the frames under it; what follows is the program's own output.
            self.open = None;
            return false;
        }
        if !text.starts_with("==") {
            self.title = Some(text.trim_end_matches(':').to_owned());
        }
        false
    }
}

pub type Feed = Arc<Mutex<Reports>>;

/// Whether a run of `config` can print sanitizer reports: a C/C++ application or a CTest run.
pub fn watches(config: &RunConfig) -> bool {
    matches!(config.kind.as_str(), "cmake-application" | "meson-application" | "ctest")
}

/// A C/C++ configuration's run: the sanitizer options that keep reports symbolised, with a stack trace for
/// UndefinedBehaviorSanitizer, unless the configuration or the IDE's environment sets them.
pub fn with_defaults(mut config: RunConfig) -> RunConfig {
    if !watches(&config) {
        return config;
    }
    for (name, value) in [("ASAN_OPTIONS", "symbolize=1"), ("UBSAN_OPTIONS", "print_stacktrace=1")] {
        if !config.env.contains_key(name) && std::env::var_os(name).is_none() {
            config.env.insert(name.to_owned(), value.to_owned());
        }
    }
    config
}

// --- the tree ------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Row {
    Report(usize),
    Trace(usize, usize),
    Frame(usize, usize, usize),
}

impl Row {
    fn parent(self) -> Option<Row> {
        match self {
            Row::Report(_) => None,
            Row::Trace(r, _) => Some(Row::Report(r)),
            Row::Frame(r, t, _) => Some(Row::Trace(r, t)),
        }
    }
}

pub enum SanitizerEvent {
    Changed,
    Jump(FileTarget),
}

pub struct SanitizerPanel {
    feed: Feed,
    collapsed: HashSet<Row>,
    selected: Option<Row>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _wake: Task<()>,
}

impl EventEmitter<SanitizerEvent> for SanitizerPanel {}

impl Focusable for SanitizerPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SanitizerPanel {
    /// The panel of `feed`; `wake` says when the feed changed.
    pub fn new(feed: Feed, mut wake: futures::channel::mpsc::UnboundedReceiver<()>, cx: &mut Context<Self>) -> Self {
        use futures::StreamExt as _;
        let task = cx.spawn(async move |this, cx| {
            while wake.next().await.is_some() {
                while wake.try_recv().is_ok() {}
                if this
                    .update(cx, |_, cx| {
                        cx.emit(SanitizerEvent::Changed);
                        cx.notify()
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            feed,
            collapsed: HashSet::new(),
            selected: None,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            _wake: task,
        }
    }

    pub fn count(&self) -> usize {
        self.feed.lock().unwrap().reports.len()
    }

    pub fn reports(&self) -> Vec<Report> {
        self.feed.lock().unwrap().reports.clone()
    }

    pub fn selected(&self) -> Option<Row> {
        self.selected
    }

    pub fn rows(&self) -> Vec<Row> {
        let feed = self.feed.lock().unwrap();
        let mut rows = Vec::new();
        for (r, report) in feed.reports.iter().enumerate() {
            rows.push(Row::Report(r));
            if self.collapsed.contains(&Row::Report(r)) {
                continue;
            }
            for (t, trace) in report.traces.iter().enumerate() {
                rows.push(Row::Trace(r, t));
                if !self.collapsed.contains(&Row::Trace(r, t)) {
                    rows.extend((0..trace.frames.len()).map(|f| Row::Frame(r, t, f)));
                }
            }
        }
        rows
    }

    fn has_children(&self, row: Row) -> bool {
        let feed = self.feed.lock().unwrap();
        match row {
            Row::Report(r) => feed.reports.get(r).is_some_and(|x| !x.traces.is_empty()),
            Row::Trace(r, t) => feed.reports.get(r).and_then(|x| x.traces.get(t)).is_some_and(|x| !x.frames.is_empty()),
            Row::Frame(..) => false,
        }
    }

    fn select(&mut self, row: Row, cx: &mut Context<Self>) {
        self.selected = Some(row);
        if let Some(at) = self.rows().iter().position(|r| *r == row) {
            self.scroll.scroll_to_item(at, ScrollStrategy::Top);
        }
        cx.notify();
    }

    pub fn move_by(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.rows();
        if rows.is_empty() {
            return;
        }
        let at = self.selected.and_then(|s| rows.iter().position(|r| *r == s));
        let next = match at {
            Some(at) => (at as isize + delta).clamp(0, rows.len() as isize - 1) as usize,
            None => 0,
        };
        self.select(rows[next], cx);
    }

    fn left(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.selected else { return };
        if self.has_children(row) && !self.collapsed.contains(&row) {
            self.collapsed.insert(row);
            cx.notify();
        } else if let Some(parent) = row.parent() {
            self.select(parent, cx);
        }
    }

    fn right(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.selected else { return };
        if self.collapsed.remove(&row) {
            cx.notify();
        } else if self.has_children(row) {
            self.move_by(1, cx);
        }
    }

    fn toggle(&mut self, row: Row, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&row) {
            self.collapsed.insert(row);
        }
        cx.notify();
    }

    /// Opens a frame's line; a report opens its top project frame, a trace its first frame with a line.
    pub fn open(&mut self, row: Row, cx: &mut Context<Self>) {
        let target = {
            let feed = self.feed.lock().unwrap();
            match row {
                Row::Report(r) => feed.reports.get(r).and_then(|x| x.top_frame()).and_then(Frame::target),
                Row::Trace(r, t) => feed
                    .reports
                    .get(r)
                    .and_then(|x| x.traces.get(t))
                    .and_then(|x| x.frames.iter().find(|f| f.project).or(x.frames.iter().find(|f| f.line.is_some())))
                    .and_then(Frame::target),
                Row::Frame(r, t, f) => feed
                    .reports
                    .get(r)
                    .and_then(|x| x.traces.get(t))
                    .and_then(|x| x.frames.get(f))
                    .and_then(Frame::target),
            }
        };
        if let Some(target) = target {
            cx.emit(SanitizerEvent::Jump(target));
        }
    }

    fn row_element(&self, k: usize, row: Row, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let feed = self.feed.lock().unwrap();
        let (depth, selector, chevron, icon, text, detail, muted) = match row {
            Row::Report(r) => {
                let report = feed.reports.get(r)?;
                let detail = report.summary.clone().or_else(|| report.location.as_ref().map(Frame::place));
                let icon = if report.sanitizer == Sanitizer::Undefined { "warning" } else { "error" };
                let text = format!("{}: {}", report.sanitizer.name(), report.title);
                (0, format!("san-report-{r}"), !report.traces.is_empty(), Some(icon), text, detail, false)
            }
            Row::Trace(r, t) => {
                let trace = feed.reports.get(r)?.traces.get(t)?;
                (1, format!("san-trace-{r}-{t}"), !trace.frames.is_empty(), None, trace.title.clone(), None, false)
            }
            Row::Frame(r, t, f) => {
                let frame = feed.reports.get(r)?.traces.get(t)?.frames.get(f)?;
                let name = if frame.function.is_empty() { "??".to_owned() } else { frame.function.clone() };
                let text = format!("#{} {name}", frame.index);
                (2, format!("san-frame-{r}-{t}-{f}"), false, None, text, Some(frame.place()), !frame.project)
            }
        };
        drop(feed);
        let collapsed = self.collapsed.contains(&row);
        let selected = self.selected == Some(row);
        Some(
            div()
                .id(("san-row", k))
                .debug_selector(move || selector)
                .w_full()
                .h(metrics::row())
                .pl(px(6. + 14. * depth as f32))
                .pr_2()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .cursor_pointer()
                .when(selected, |d| d.bg(p.selected))
                .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                .child(div().id(("san-chevron", k)).w(px(12.)).flex_none().when(chevron, |d| {
                    d.child(icons::icon(if collapsed { "chevron-right" } else { "chevron-down" }, px(12.), cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle(row, cx);
                        }))
                }))
                .children(icon.map(|i| icons::icon(i, px(14.), cx)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .when(muted, |d| d.text_color(p.fg_muted))
                        .child(text),
                )
                .children(detail.map(|d| {
                    div().flex_none().max_w(px(280.)).overflow_hidden().text_ellipsis().text_color(p.fg_muted).child(d)
                }))
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if e.click_count() >= 2 {
                        return this.open(row, cx);
                    }
                    this.selected = Some(row);
                    cx.notify();
                }))
                .into_any_element(),
        )
    }
}

impl Render for SanitizerPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows();
        let list = uniform_list(
            "san-rows",
            rows.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                range.filter_map(|k| this.row_element(k, rows[k], cx)).collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.scroll)
        .size_full();
        div()
            .id("sanitizers")
            .debug_selector(|| "sanitizers".into())
            .size_full()
            .key_context("SanitizerTree")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &Up, _, cx| this.move_by(-1, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.move_by(1, cx)))
            .on_action(cx.listener(|this, _: &Left, _, cx| this.left(cx)))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.right(cx)))
            .on_action(cx.listener(|this, _: &Open, _, cx| {
                if let Some(row) = this.selected {
                    match row {
                        Row::Frame(..) => this.open(row, cx),
                        _ if this.has_children(row) => this.toggle(row, cx),
                        _ => this.open(row, cx),
                    }
                }
            }))
            .child(list)
    }
}

/// The feed of a run's reports and the receiver that wakes its panel.
pub fn feed(
    root: Option<PathBuf>,
    cwd: Option<PathBuf>,
) -> (Feed, Wake, futures::channel::mpsc::UnboundedReceiver<()>) {
    let (tx, rx) = futures::channel::mpsc::unbounded();
    (Arc::new(Mutex::new(Reports::new(root, cwd))), Wake(tx), rx)
}

/// Tells the panel that its feed changed.
#[derive(Clone)]
pub struct Wake(futures::channel::mpsc::UnboundedSender<()>);

impl Wake {
    pub fn wake(&self) {
        self.0.unbounded_send(()).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn parse(text: &str) -> Vec<Report> {
        let mut r = Reports::new(None, None);
        r.push(text);
        r.finish();
        r.reports
    }

    #[test]
    fn an_endless_line_keeps_only_its_last_bytes() {
        let mut r = Reports::new(None, None);
        for _ in 0..100 {
            r.push(&"é".repeat(2000));
        }
        assert!(r.pending.len() <= MAX_PENDING);
        assert!(r.pending.len() > MAX_PENDING - 4);
    }

    fn titles(report: &Report) -> Vec<&str> {
        report.traces.iter().map(|t| t.title.as_str()).collect()
    }

    fn frame(index: u32, line: &str, _: Option<&Path>, _: Option<&Path>) -> Frame {
        let line = format!("    #{index} {line}");
        let c = FRAME.captures(&line).unwrap();
        super::frame(index, &c[2], None, None)
    }

    #[test]
    fn frames_name_their_function_file_line_and_module() {
        let f = frame(0, "0x55e8a058dc83 in main /src/uaf.cpp:6:25", None, None);
        assert_eq!(
            (f.function.as_str(), f.file.as_deref(), f.line, f.col),
            ("main", Some("/src/uaf.cpp"), Some(6), Some(25))
        );
        let f = frame(3, "_start (/src/app+0x2c344) (BuildId: 99d108b04b13bfd3)", None, None);
        assert_eq!((f.function.as_str(), f.file, f.module.as_deref()), ("_start", None, Some("/src/app")));
        let f =
            frame(1, "operator delete[](void*) ../../../../src/libsanitizer/asan/asan_new_delete.cpp:155", None, None);
        assert_eq!((f.function.as_str(), f.line), ("operator delete[](void*)", Some(155)));
        let f = frame(
            1,
            "void std::f<void (*)()>(void (*&&)()) /usr/include/c++/13/bits/invoke.h:61:14 (app+0xe1452)",
            None,
            None,
        );
        assert_eq!(f.function, "void std::f<void (*)()>(void (*&&)())");
        assert_eq!((f.file.as_deref(), f.module.as_deref()), (Some("/usr/include/c++/13/bits/invoke.h"), Some("app")));
        let f = frame(6, "<null> <null> (libstdc++.so.6+0xecdb3)", None, None);
        assert_eq!((f.function.as_str(), f.file, f.module.as_deref()), ("", None, Some("libstdc++.so.6")));
        let f = frame(0, "0x100003f2c in main+0x2c (a.out:arm64+0x100003f2c)", None, None);
        assert_eq!((f.function.as_str(), f.module.as_deref()), ("main+0x2c", Some("a.out:arm64")));
    }

    #[test]
    fn address_sanitizer_reports_of_gcc_and_clang_have_access_free_and_allocation_traces() {
        for text in [include_str!("../data/sanitizers/uaf-gcc.txt"), include_str!("../data/sanitizers/uaf-clang.txt")] {
            let reports = parse(text);
            assert_eq!(reports.len(), 1, "{reports:#?}");
            let r = &reports[0];
            assert_eq!(
                (r.sanitizer, r.title.as_str()),
                (Sanitizer::Address, "heap-use-after-free on address 0x502000000014")
            );
            assert_eq!(
                titles(r),
                [
                    "READ of size 4 at 0x502000000014 thread T0",
                    "freed by thread T0 here",
                    "previously allocated by thread T0 here"
                ]
            );
            assert_eq!((r.traces[0].frames[0].function.as_str(), r.traces[0].frames[0].line), ("main", Some(6)));
            assert_eq!(r.traces[2].frames[1].function, "make()");
            assert!(r.summary.as_deref().unwrap().starts_with("heap-use-after-free /home/dev/demo/uaf.cpp:6"));
        }
    }

    #[test]
    fn leak_sanitizer_lists_each_leak() {
        for text in [include_str!("../data/sanitizers/leak-gcc.txt"), include_str!("../data/sanitizers/leak-clang.txt")]
        {
            let reports = parse(text);
            assert_eq!(reports.len(), 1);
            let r = &reports[0];
            assert_eq!((r.sanitizer, r.title.as_str()), (Sanitizer::Leak, "Memory leaks"));
            assert_eq!(titles(r), ["Direct leak of 32 byte(s) in 1 object(s) allocated from"; 2]);
            assert_eq!(r.traces[0].frames[1].function, "keep()");
            assert_eq!(r.summary.as_deref(), Some("64 byte(s) leaked in 2 allocation(s)."));
        }
    }

    #[test]
    fn thread_sanitizer_reports_both_accesses_and_the_threads() {
        for text in [include_str!("../data/sanitizers/race-gcc.txt"), include_str!("../data/sanitizers/race-clang.txt")]
        {
            let reports = parse(text);
            assert_eq!(reports.len(), 1);
            let r = &reports[0];
            assert_eq!((r.sanitizer, r.title.as_str()), (Sanitizer::Thread, "data race"));
            assert_eq!(r.traces.len(), 4, "{:?}", titles(r));
            assert!(r.traces[1].title.starts_with("Previous "), "{:?}", titles(r));
            assert!(r.traces[2].title.starts_with("Thread T"), "{:?}", titles(r));
            assert_eq!(r.traces[0].frames[0].function, "bump()");
            assert!(r.summary.as_deref().unwrap().starts_with("data race "));
        }
    }

    #[test]
    fn undefined_behavior_reports_end_before_the_programs_output() {
        for text in [include_str!("../data/sanitizers/ub-gcc.txt"), include_str!("../data/sanitizers/ub-clang.txt")] {
            let reports = parse(text);
            assert_eq!(reports.len(), 1);
            let r = &reports[0];
            assert_eq!(r.sanitizer, Sanitizer::Undefined);
            assert_eq!(r.title, "signed integer overflow: 2147483647 + 1 cannot be represented in type 'int'");
            let at = r.location.as_ref().unwrap();
            assert_eq!((at.file.as_deref(), at.line), (Some("ub.cpp"), Some(3)));
            assert_eq!(titles(r), ["Stack trace"]);
            assert_eq!(r.traces[0].frames[0].function, "add(int, int)");
        }
        // Without a stack trace, and twice.
        let text = "a.cpp:3:9: runtime error: division by zero\nout\nb.cpp:1:2: runtime error: shift exponent 40\n";
        let reports = parse(text);
        assert_eq!(
            reports.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
            ["division by zero", "shift exponent 40"]
        );
        assert!(reports.iter().all(|r| r.traces.is_empty()));
    }

    #[test]
    fn project_frames_are_told_apart_and_lines_split_across_chunks_are_whole() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        std::fs::write(root.join("a.cpp"), "").unwrap();
        let mut r = Reports::new(Some(root.clone()), Some(root.clone()));
        let text = format!(
            "==1==ERROR: AddressSanitizer: stack-buffer-overflow on address 0x1 at pc 0x2 bp 0x3 sp 0x4\nWRITE of size 1\n    #0 0x1 in f {0}/a.cpp:4:3\n    #1 0x2 in __libc_start_main ../csu/libc-start.c:360\n\x1b[1mSUMMARY: AddressSanitizer: stack-buffer-overflow {0}/a.cpp:4:3 in f\x1b[0m\n",
            root.display()
        );
        let (head, tail) = text.split_at(90);
        r.push(head);
        r.push(tail);
        let report = &r.reports[0];
        assert_eq!(report.traces[0].frames.iter().map(|f| f.project).collect::<Vec<_>>(), [true, false]);
        assert_eq!(report.top_frame().unwrap().line, Some(4));
        assert!(report.summary.is_some());
    }

    #[test]
    fn cpp_runs_get_symbolised_options_unless_set() {
        let make = |kind: &str| RunConfig {
            id: "c".into(),
            name: "app".into(),
            kind: kind.into(),
            command: "app".into(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: true,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let mut config = make("cmake-application");
        config.env.insert("UBSAN_OPTIONS".into(), "halt_on_error=1".into());
        let config = with_defaults(config);
        assert_eq!(config.env.get("UBSAN_OPTIONS").map(String::as_str), Some("halt_on_error=1"));
        if std::env::var_os("ASAN_OPTIONS").is_none() {
            assert_eq!(config.env.get("ASAN_OPTIONS").map(String::as_str), Some("symbolize=1"));
        }
        let other = with_defaults(make("cargo"));
        assert!(other.env.is_empty());
    }
}
