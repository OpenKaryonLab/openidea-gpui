//! The debugger: sessions fed by `IdeEvent::Debug`, the stopped location, frames, variables, watches, the
//! console, and the Debug tool window. One [`Debugger`] entity (a global, like `Intel`) holds the state; the
//! editor draws its gutter from it and the title bar starts sessions through it.
//!
//! Stepping, resuming and the other session keys are global actions handled here, so the workspace needs
//! no wiring of its own. Starting needs a trusted project; a failed start shows the host's message.

use crate::backend::{Backend, BackendEvent};
use crate::bpdialog::BreakpointsDialog;
use crate::breakpoints::{Breakpoints, InlineWatch, Verified};
use crate::ctxmenu::tip;
use crate::ctxpop::{self, Row};
use crate::dbgdata::{self, Frame, Saved};
use crate::exprfield::{ExprEvent, ExprField};
use crate::goroutines;
use crate::icons;
use crate::javadebug::Module;
use crate::launch;
use crate::links::Link;
use crate::lsp::Intel;
use crate::prompt::Level;
use crate::run::Run;
use crate::theme;
use crate::workspace::{ToolId, Workspace};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{EditorState, Input, InputEvent, InputState, LineDecoration, LineDecorationProvider};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{DebugSessionId, IdeError, IdeEvent, IdeResult, Pos};
use ide_dap::{DebugCapabilities, StackFrame, StepInTarget, StepKind, ThreadInfo, Variable};
use ide_host::ops;
use ide_lsp::jdtls::JavaBuildStatus;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

mod coroutines;
mod dotnettests;
mod edit;
mod gotarget;
mod inline;
mod jvm;
mod marks;
mod memory;
mod pins;
mod snapshot;
mod streams;
mod typesource;
mod xcode;
pub use memory::{Dump, DumpThread, Memory, StackLine, find_source, parse_dump, size, stack_line};

const RESTRICTED: &str = "Debugging is off in restricted mode. Trust the project to debug.";
const MAX_CONSOLE: usize = 2000;
const MAX_ROWS: usize = 400;
/// Stops these sessions and waits until the host no longer lists them; gives up after `STOP_GRACE`.
async fn stop_and_wait(host: &ide_host::Host, window: &str, ids: &[DebugSessionId]) -> IdeResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    for id in ids {
        ops::debug::debug_stop(host, *id).await.ok();
    }
    let end = tokio::time::Instant::now() + STOP_GRACE;
    while ops::debug::debug_sessions(host, window)?.iter().any(|s| ids.contains(&s.id)) {
        if tokio::time::Instant::now() >= end {
            return Err(IdeError::unavailable("the previous session did not stop in time"));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Ok(())
}

const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(15);

actions!(
    debug,
    [
        OpenHeapSnapshot,
        ToggleBreakpoint,
        ToggleFieldWatchpoint,
        ToggleMethodBreakpoint,
        StartDebug,
        AttachToProcess,
        StepOver,
        StepInto,
        StepOut,
        Resume,
        PauseDebug,
        StopDebug,
        RunToCursor,
        SetNextStatement,
        RerunDebug,
        ViewBreakpoints,
        ShowExecutionPoint,
        EvaluateDialog,
        AddInlineWatch,
        MoveWatchUp,
        MoveWatchDown,
        MarkObject,
        PinToTop,
        ReloadChangedClasses
    ]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadState {
    Running,
    Suspended,
    AtBreakpoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Out,
    Err,
    Info,
    Echo,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub text: String,
    pub kind: Kind,
    open: bool,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub value: String,
    pub type_name: Option<String>,
    pub reference: i64,
    pub children: Option<Vec<Node>>,
    pub open: bool,
    /// Where the value is stored (DAP `memoryReference`): the Memory tab reads there.
    pub memory: Option<String>,
    /// The adapter's name of a variable listed under another one (a map entry's `key` and `value`): requests about
    /// it name this.
    pub variable: Option<String>,
    pub evaluate_name: Option<String>,
    pub read_only: bool,
}

impl Node {
    fn from(v: Variable) -> Self {
        Self {
            name: v.name,
            value: v.value,
            type_name: v.type_name,
            reference: v.variables_reference,
            children: None,
            open: false,
            memory: v.memory_reference,
            evaluate_name: v.evaluate_name,
            read_only: v.read_only,
            variable: None,
        }
    }

    fn text(name: &str, value: String) -> Self {
        Self {
            name: name.to_owned(),
            value,
            type_name: None,
            reference: 0,
            children: None,
            open: false,
            memory: None,
            variable: None,
            evaluate_name: None,
            read_only: true,
        }
    }

    /// The name the adapter knows the variable by.
    fn adapter_name(&self) -> &str {
        self.variable.as_deref().unwrap_or(&self.name)
    }
}

/// What a breakpoint or exception stop does besides selecting the stopped session (Debugger page).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnStop {
    /// Bring the Debug tool window to the front.
    pub show: bool,
    /// Bring the IDE's window to the front of the other applications.
    pub focus_app: bool,
    /// Switch the Debug window to Threads & Variables.
    pub variables: bool,
}

impl OnStop {
    pub fn of(settings: &ide_core::workflow_settings::DebuggerSettings) -> Self {
        Self {
            show: settings.show_on_breakpoint,
            focus_app: settings.focus_app_on_breakpoint,
            variables: settings.variables_on_breakpoint,
        }
    }
}

/// Sort values alphabetically: by name, numbers in names (`[2]`, `[10]`) by their value.
pub fn sort_by_name(nodes: &mut [Node]) {
    fn key(name: &str) -> Vec<(bool, u128, String)> {
        let mut out = Vec::new();
        let mut chars = name.chars().peekable();
        while let Some(&c) = chars.peek() {
            let digit = c.is_ascii_digit();
            let mut run = String::new();
            while let Some(&c) = chars.peek().filter(|c| c.is_ascii_digit() == digit) {
                run.push(c);
                chars.next();
            }
            let number = if digit { run.parse().unwrap_or(u128::MAX) } else { 0 };
            out.push((digit, number, if digit { String::new() } else { run.to_lowercase() }));
        }
        out
    }
    nodes.sort_by_cached_key(|n| key(&n.name));
}

/// A map's entry is a `(K, V)` pair: its two fields read as the key and the value.
fn label_entry(children: &mut [Node]) {
    if let [key, value] = children {
        key.variable = Some(std::mem::replace(&mut key.name, "key".into()));
        value.variable = Some(std::mem::replace(&mut value.name, "value".into()));
    }
}

fn node_at<'a>(nodes: &'a mut [Node], path: &[usize]) -> Option<&'a mut Node> {
    let (first, rest) = path.split_first()?;
    let node = nodes.get_mut(*first)?;
    if rest.is_empty() { Some(node) } else { node_at(node.children.as_deref_mut()?, rest) }
}

fn node_in<'a>(nodes: &'a [Node], path: &[usize]) -> Option<&'a Node> {
    let (first, rest) = path.split_first()?;
    let node = nodes.get(*first)?;
    if rest.is_empty() { Some(node) } else { node_in(node.children.as_deref()?, rest) }
}

/// The visible rows of a lazy tree: path, depth and node. The fields in `pins` come first in their object.
pub fn flatten<'a>(nodes: &'a [Node], pins: &pins::Pins) -> Vec<(Vec<usize>, usize, &'a Node)> {
    type Names = std::collections::BTreeSet<String>;
    fn walk<'a>(
        nodes: &'a [Node],
        first: Option<&Names>,
        pins: &pins::Pins,
        path: &mut Vec<usize>,
        out: &mut Vec<(Vec<usize>, usize, &'a Node)>,
    ) {
        let mut order: Vec<(usize, &Node)> = nodes.iter().enumerate().collect();
        if let Some(first) = first {
            order.sort_by_key(|(_, n)| !first.contains(&n.name));
        }
        for (i, node) in order {
            if out.len() >= MAX_ROWS {
                return;
            }
            path.push(i);
            out.push((path.clone(), path.len() - 1, node));
            if node.open
                && let Some(children) = &node.children
            {
                let first = if path.len() > 1 { pins::pinned(pins, node) } else { None };
                walk(children, first, pins, path, out);
            }
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(nodes, None, pins, &mut Vec::new(), &mut out);
    out
}

/// A tab of the Debug tool window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTab {
    pub id: DebugSessionId,
    /// The session its close button ends: its own, or the launch it stands for.
    pub owner: DebugSessionId,
    pub name: String,
    /// The child processes' sessions, their names and depths, from 1.
    pub children: Vec<(DebugSessionId, String, usize)>,
}

type SessionGroup = (DebugSessionId, DebugSessionId, Vec<(DebugSessionId, usize)>);

/// The tabs of `sessions` (each with its parent): a session, the one its close button ends, and those below it. js-debug
/// runs a `page` in a browser as an empty session for the launch and a child for the page: the tab is the child's.
fn grouped_sessions(
    sessions: &[(DebugSessionId, Option<DebugSessionId>)],
    page: impl Fn(DebugSessionId) -> bool,
) -> Vec<SessionGroup> {
    let parent = |id| sessions.iter().find(|s| s.0 == id).and_then(|s| s.1);
    let is_shown = |id| sessions.iter().any(|s| s.0 == id);
    // A child whose launch is gone gets a tab instead of disappearing.
    let is_root = |id: DebugSessionId| parent(id).is_none_or(|p| !is_shown(p));
    let mut groups: Vec<SessionGroup> = Vec::new();
    for root in sessions.iter().map(|s| s.0).filter(|s| is_root(*s)) {
        let depth = |id| {
            let above = std::iter::successors(Some(id), |id| parent(*id)).take(sessions.len() + 1);
            above.enumerate().find(|(_, id)| *id == root).map(|(depth, _)| depth)
        };
        let below = sessions.iter().filter_map(|s| Some((s.0, depth(s.0).filter(|d| *d > 0)?)));
        let below: Vec<_> = below.collect();
        let pages: Vec<_> = below.iter().filter(|(_, depth)| *depth == 1).map(|(id, _)| *id).collect();
        if !pages.iter().any(|id| page(*id)) {
            groups.push((root, root, below));
            continue;
        }
        for page in pages {
            let above = |id| std::iter::successors(Some(id), |id| parent(*id)).take(sessions.len() + 1);
            let own = below.iter().filter(|(id, depth)| *depth > 1 && above(*id).any(|a| a == page));
            groups.push((page, root, own.map(|(id, depth)| (*id, depth - 1)).collect()));
        }
    }
    groups
}

struct Session {
    /// The session whose adapter started this one, for a process of its program.
    parent: Option<DebugSessionId>,
    flutter_ready: bool,
    flutter_service: Option<String>,
    id: DebugSessionId,
    name: String,
    adapter: String,
    running: bool,
    reason: String,
    thread: Option<i64>,
    /// The thread the last stop event named, why, and whether it stopped all the others.
    stopped: Option<(i64, String, bool)>,
    threads: Vec<ThreadInfo>,
    frames: Vec<StackFrame>,
    frame: usize,
    scopes: Vec<Node>,
    watches: Vec<Node>,
    console: Vec<Line>,
    exit: Option<i32>,
    /// The run configuration this session was started from, as it was when it started: Rerun starts that again.
    config: Option<ide_run::RunConfig>,
    stop_run: Option<crate::run::StopAndroidRun>,
    /// Stop ends the test run too; a test host that is done leaves it running, to write its results.
    stop_tests: Option<dotnettests::StopTests>,
    /// The folder a Rust Single File session compiled into: removed with the session.
    rundir: Option<crate::runtypes::RunDir>,
    /// The Java module the program was built from: HotSwap compiles it again.
    module: Option<Module>,
    /// Answers that arrive for a stop or frame the user has moved on from are dropped.
    epoch: u64,
    /// Stops so far; the goroutines' wait reasons are those of stop `waits.0`.
    stops: u64,
    waits: (u64, BTreeMap<i64, &'static str>),
    /// The stop `threads` were listed at; also read by a wait-reason lookup under way, which ends when it moves on.
    threads_stop: u64,
    current_stop: std::sync::Arc<std::sync::atomic::AtomicU64>,
    edit_pending: bool,
    /// Labels of JVM objects, by object id.
    marks: BTreeMap<String, String>,
}

impl Session {
    fn new(id: DebugSessionId) -> Self {
        Self {
            id,
            parent: None,
            name: format!("Session {}", id.0),
            adapter: String::new(),
            running: true,
            reason: String::new(),
            thread: None,
            stopped: None,
            threads: Vec::new(),
            frames: Vec::new(),
            frame: 0,
            scopes: Vec::new(),
            watches: Vec::new(),
            console: Vec::new(),
            exit: None,
            config: None,
            stop_run: None,
            stop_tests: None,
            rundir: None,
            flutter_ready: false,
            flutter_service: None,
            module: None,
            epoch: 0,
            stops: 0,
            waits: (0, BTreeMap::new()),
            threads_stop: 0,
            current_stop: Default::default(),
            edit_pending: false,
            marks: BTreeMap::new(),
        }
    }

    fn say(&mut self, kind: Kind, text: &str) {
        let mut pieces = text.split('\n').peekable();
        let mut first = true;
        while let Some(piece) = pieces.next() {
            let last = pieces.peek().is_none();
            if first && self.console.last().is_some_and(|l| l.open && l.kind == kind) {
                self.console.last_mut().expect("checked").text.push_str(piece);
            } else if !(last && piece.is_empty()) {
                self.console.push(Line { text: piece.to_owned(), kind, open: true });
            }
            if !last && let Some(l) = self.console.last_mut() {
                l.open = false;
            }
            first = false;
        }
        if self.console.len() > MAX_CONSOLE {
            self.console.drain(..self.console.len() - MAX_CONSOLE);
        }
    }

    fn clear_stop(&mut self) {
        self.running = true;
        self.frames.clear();
        self.scopes.clear();
        self.edit_pending = false;
        self.watches.clear();
        self.epoch += 1;
    }

    fn frame(&self) -> Option<&StackFrame> {
        self.frames.get(self.frame)
    }
}

/// What is left of a session that ended: its console and how it exited.
pub struct Finished {
    pub name: String,
    pub(crate) config: Option<ide_run::RunConfig>,
    pub code: Option<i32>,
    pub console: Vec<Line>,
}

/// A debugger the host cannot find, and what can be done about it.
#[derive(Clone, Debug)]
pub struct Missing {
    pub tool: String,
    pub title: String,
    pub note: String,
    pub can_install: bool,
    pub installing: bool,
    request: Option<ide_core::RequestId>,
    retry: Option<Rc<(PathBuf, ide_run::RunConfig)>>,
    pub progress: Option<String>,
    pub error: Option<String>,
}

enum Started {
    /// The session, the Java module it debugs, and CodeLLDB when a Rust program fell back to lldb-dap without it.
    Session(DebugSessionId, Option<Module>, Option<Box<ide_tools::ToolInfo>>),
    Missing(Box<ide_tools::ToolInfo>),
}

/// Told the session a start began, `None` when the debugger attaches later (a build tool's JVM), or why it failed.
pub type DebugReport = Box<dyn FnOnce(Result<Option<DebugSessionId>, String>, &mut App)>;

pub struct Debugger {
    /// Who waits for the start under way (an MCP client).
    report: Option<DebugReport>,
    backend: Backend,
    workspace: Option<WeakEntity<Workspace>>,
    breakpoints: Entity<Breakpoints>,
    intel: Entity<Intel>,
    sessions: Vec<Session>,
    exception_error: Option<String>,
    exception_task: Option<Task<()>>,
    /// Sessions that ended, newest last: a late result or output of one must not bring it back.
    ended: Vec<DebugSessionId>,
    late: Option<Session>,
    active: Option<DebugSessionId>,
    message: Option<String>,
    missing: Option<Missing>,
    finished: Option<Finished>,
    saved: Saved,
    store: PathBuf,
    key: Option<(PathBuf, bool)>,
    /// A start is on its way: another press does nothing.
    starting: bool,
    /// Debug on a Go run target: the first-run answers and the start under way.
    go_target: crate::godebugtarget::State,
    /// The before launch steps of a start are running: another press does not run them again.
    steps_running: bool,
    /// The folder of the Rust Single File start under way, which its session takes.
    pending_rundir: Option<crate::runtypes::RunDir>,
    /// The plugin's device the session about to start runs on, once it is ready.
    device: Option<crate::run::devices::Chosen>,
    /// A tab of the Debug window somebody asked for; the panel takes it on its next frame.
    tab_request: Option<DebugTab>,
    /// The result tree of the Evaluate dialog.
    eval: Option<Node>,
    menu: Option<(Point<Pixels>, DbgMenu)>,
    heap: Memory,
    snapshots: snapshot::Snapshots,
    streams: streams::Streams,
    coroutines: coroutines::Coroutines,
    dump: Option<Dump>,
    /// What tests say the active session can do, in place of asking the host.
    test_caps: Option<DebugCapabilities>,
    /// The row of Variables last clicked: the Memory tab follows it.
    selected_var: Option<Vec<usize>>,
    /// The watch clicked last: Move Watch Up and Down take it.
    selected_watch: Option<usize>,
    /// The focus of the Debug window, set when it is built.
    panel_focus: Option<FocusHandle>,
    pub memory: crate::memview::MemoryView,
    /// Counts what the Memory tab was asked to show, so the answer of an older lookup does not replace a newer one.
    memory_lookup: u64,
    pub disassembly: crate::memview::DisassemblyView,
    /// The tab the Debug window shows: Memory and Disassembly are read again at each stop only while shown.
    shown_tab: DebugTab,
    /// Names of the programs attached to (Attach to Process), the last first.
    attach_history: Vec<String>,
    /// The Goroutines tab's filter text and Show user code only.
    goroutine_filter: (String, bool),
    /// The Thread Dump tab's filter text and Merge identical stack traces.
    dump_filter: (String, bool),
    /// The values of the inline watches at the current stop.
    inline: inline::Values,
    _events: [Subscription; 2],
}

#[derive(Clone)]
pub enum DbgMenu {
    More,
    Frame(usize),
    /// A row of Variables, by its path in the tree.
    Variable(Vec<usize>),
    /// A watch, by its place in the list.
    Watch(usize),
    Inline(InlineWatch),
    Targets(Vec<StepInTarget>),
    Workers(DebugSessionId, Vec<(i64, String, bool)>),
    /// The sessions of the child processes of a tab.
    Processes(SessionTab),
    Receivers {
        session: DebugSessionId,
        path: PathBuf,
        line: u32,
        objects: Vec<(ide_dap::JvmObjectRef, String)>,
        selected: Vec<u64>,
    },
}

const FORCE_OVER: usize = 1;
const FORCE_INTO: usize = 2;
const SMART_INTO: usize = 3;
const RUN_TO: usize = 4;
const FORCE_RUN_TO: usize = 5;
const EXEC_POINT: usize = 6;
pub const EVALUATE: usize = 7;
const RESET_FRAME: usize = 8;
const THREAD_DUMP: usize = 9;
const JUMP_SOURCE: usize = 10;
const RAW_VIEW: usize = 11;
const WATCH_WRITE: usize = 12;
const WATCH_READ: usize = 13;
const STEP_OVER_INSTRUCTION: usize = 14;
const STEP_INTO_INSTRUCTION: usize = 15;
const SHOW_MEMORY: usize = 16;
const SET_VALUE: usize = 17;
const PICK_THREAD: usize = 18;
const SHOW_INSTANCES: usize = 19;
const CLEAR_FILTER: usize = 20;
const OPEN_HEAP: usize = 21;
const CAPTURE_HEAP: usize = 22;
const TRACE_CHAIN: usize = 23;
const TYPE_SOURCE: usize = 24;
const ADD_WATCH: usize = 25;
const WATCH_UP: usize = 26;
const WATCH_DOWN: usize = 27;
const REMOVE_WATCH: usize = 28;
const DOTNET_COUNTERS: usize = 29;
const DOTNET_HEAP: usize = 30;
const MARK_OBJECT: usize = 31;
const ADD_INLINE: usize = 32;
const EDIT_INLINE: usize = 33;
const REMOVE_INLINE: usize = 34;
const SET_NEXT: usize = 35;
const PIN: usize = 36;
const TARGET: usize = 100;

/// How many of the first scopes hold the frame's own variables, opened at a stop and shown at the line ends: the
/// first, and GDB's Locals after its Arguments.
fn local_scopes(scopes: &[Node]) -> usize {
    match scopes {
        [] => 0,
        [args, locals, ..] if args.name == "Arguments" && locals.name == "Locals" => 2,
        _ => 1,
    }
}

/// The rows of the More menu (web `MORE_ITEMS`) and of the frame menu; what the adapter cannot do is disabled.
pub fn menu_rows(menu: &DbgMenu, paused: bool, has_path: bool, caps: &DebugCapabilities) -> Vec<Row> {
    let on = |id, label| Row::item(id, label).when(paused);
    // A core dump has no program to move.
    let movable = paused && !caps.core_dump;
    let step = |id, label| Row::item(id, label).when(movable);
    match menu {
        DbgMenu::More => vec![
            step(FORCE_OVER, "Force Step Over"),
            step(FORCE_INTO, "Force Step Into"),
            step(SMART_INTO, "Smart Step Into"),
            on(STEP_OVER_INSTRUCTION, "Step Over Instruction").when(movable && caps.instruction_stepping),
            on(STEP_INTO_INSTRUCTION, "Step Into Instruction").when(movable && caps.instruction_stepping),
            Row::Sep,
            step(RUN_TO, "Run to Cursor"),
            step(FORCE_RUN_TO, "Force Run to Cursor"),
            on(SET_NEXT, "Set Next Statement").when(movable && caps.goto_targets),
            Row::Sep,
            on(EXEC_POINT, "Show Execution Point"),
            Row::Sep,
            on(EVALUATE, "Evaluate Expression\u{2026}"),
            on(RESET_FRAME, "Reset Frame").when(paused && caps.restart_frame),
            Row::Sep,
            Row::item(THREAD_DUMP, "Dump Threads").when(caps.jvm_memory),
            Row::item(OPEN_HEAP, "Open Heap Snapshot…"),
            Row::item(CAPTURE_HEAP, "Capture Heap Snapshot").when(caps.jvm_memory),
        ],
        DbgMenu::Frame(_) => vec![
            Row::item(JUMP_SOURCE, "Jump to Source").when(has_path),
            on(RESET_FRAME, "Reset Frame").when(paused && caps.restart_frame),
        ],
        DbgMenu::Variable(path) => {
            let mut rows = vec![];
            if paused && caps.set_value && path.len() > 1 {
                rows.push(on(SET_VALUE, "Set Value…"));
                rows.push(Row::Sep);
            }
            rows.extend([
                on(WATCH_WRITE, "Break When Value Changes").when(paused && caps.data_breakpoints),
                on(WATCH_READ, "Break When Value Is Read").when(paused && caps.data_breakpoints),
                Row::Sep,
                on(SHOW_MEMORY, "Show in Memory View").when(paused && caps.read_memory),
            ]);
            rows
        }
        DbgMenu::Watch(_) => vec![
            on(EVALUATE, "Evaluate Expression\u{2026}"),
            Row::Sep,
            Row::item(WATCH_UP, "Move Watch Up"),
            Row::item(WATCH_DOWN, "Move Watch Down"),
            Row::Sep,
            Row::item(REMOVE_WATCH, "Remove Watch"),
        ],
        DbgMenu::Inline(_) => vec![
            on(EVALUATE, "Evaluate Expression\u{2026}"),
            Row::Sep,
            Row::item(EDIT_INLINE, "Edit Inline Watch\u{2026}"),
            Row::item(REMOVE_INLINE, "Remove Inline Watch"),
        ],
        DbgMenu::Workers(_, threads) => threads
            .iter()
            .enumerate()
            .map(|(i, (id, name, frozen))| {
                let action = if *frozen { "Thaw" } else { "Freeze" };
                Row::item(TARGET + i, format!("{action} {name} · {id}"))
            })
            .collect(),
        DbgMenu::Processes(tab) => {
            let row = |(i, (_, name, depth)): (usize, &(_, String, usize))| {
                Row::data(i, format!("{}{name}", "\u{2003}".repeat(depth - 1)))
            };
            tab.children.iter().enumerate().map(row).collect()
        }
        DbgMenu::Receivers { objects, selected, .. } => {
            let mut rows = vec![Row::item(SHOW_INSTANCES, "Show Live Instances…")];
            if !selected.is_empty() {
                let ids = selected.iter().map(|id| format!("@{id:x}")).collect::<Vec<_>>().join(", ");
                rows.push(Row::item(CLEAR_FILTER, format!("Clear Instance Filter ({ids})")));
            }
            if !objects.is_empty() {
                rows.push(Row::Sep);
                rows.extend(objects.iter().enumerate().map(|(i, (object, label))| {
                    Row::data(TARGET + i, label.clone())
                        .hint(&format!("@{:x}", object.id))
                        .active(selected.contains(&object.id))
                }));
            }
            rows
        }
        DbgMenu::Targets(list) => {
            list.iter().enumerate().map(|(i, t)| Row::data(TARGET + i, t.label.clone())).collect()
        }
    }
}

impl Debugger {
    pub fn new(
        backend: Backend,
        breakpoints: Entity<Breakpoints>,
        intel: Entity<Intel>,
        cx: &mut Context<Self>,
    ) -> Debugger {
        let events = cx.subscribe(&backend.events.clone(), |this: &mut Debugger, _, event: &BackendEvent, cx| {
            if let BackendEvent::Ide(IdeEvent::Debug { session, event }) = event {
                this.on_event(*session, event, cx);
            }
        });
        let inline_events = cx.subscribe(&breakpoints, |this, _, _: &crate::breakpoints::InlineChanged, cx| {
            this.evaluate_inline(false, cx)
        });
        let store = backend.dirs.config.join("debugger.json");
        Debugger {
            backend,
            workspace: None,
            breakpoints,
            intel,
            sessions: Vec::new(),
            exception_error: None,
            exception_task: None,
            ended: Vec::new(),
            late: None,
            active: None,
            message: None,
            missing: None,
            finished: None,
            saved: Saved::default(),
            inline: Default::default(),
            store,
            key: None,
            starting: false,
            go_target: Default::default(),
            steps_running: false,
            pending_rundir: None,
            device: None,
            report: None,
            tab_request: None,
            eval: None,
            menu: None,
            heap: Memory::default(),
            snapshots: Default::default(),
            streams: Default::default(),
            coroutines: Default::default(),
            dump: None,
            test_caps: None,
            selected_var: None,
            selected_watch: None,
            panel_focus: None,
            memory: crate::memview::MemoryView { follow: true, ..Default::default() },
            memory_lookup: 0,
            disassembly: Default::default(),
            shown_tab: DebugTab::Threads,
            attach_history: Vec::new(),
            goroutine_filter: (String::new(), false),
            dump_filter: (String::new(), false),
            _events: [events, inline_events],
        }
    }

    pub fn attach(&mut self, workspace: WeakEntity<Workspace>) {
        self.workspace = Some(workspace);
    }

    /// Follows the project and its trust: breakpoints are loaded and given to the host when either changes.
    pub fn sync(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = &self.workspace else { return };
        let key = workspace.read_with(cx, |w, _| w.project().map(|p| (p.root.clone(), p.trusted))).ok().flatten();
        if key == self.key {
            return;
        }
        let root_changed = key.as_ref().map(|k| &k.0) != self.key.as_ref().map(|k| &k.0);
        self.key = key.clone();
        // The host closes project snapshots. Forget their rows and any trace text as
        // well, so neither can be displayed in another project or in restricted mode.
        if root_changed || key.as_ref().is_none_or(|(_, trusted)| !trusted) {
            self.snapshots = Default::default();
            self.streams = Default::default();
            self.menu = None;
        }
        if root_changed {
            self.saved = self.key.as_ref().map(|k| dbgdata::load(&self.store, &k.0)).unwrap_or_default();
        }
        let (root, trusted) = key.map_or((None, false), |(r, t)| (Some(r), t));
        if trusted {
            self.send_exception_choices(cx);
        }
        self.breakpoints.update(cx, |b, cx| b.set_project(root, trusted, cx));
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn missing(&self) -> Option<&Missing> {
        self.missing.as_ref()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn end_session_for_test(&mut self, name: &str, config: ide_run::RunConfig, cx: &mut Context<Self>) {
        self.finished = Some(Finished { name: name.into(), config: Some(config), code: Some(0), console: Vec::new() });
        cx.notify();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn started_for_test(&mut self, id: DebugSessionId, config: ide_run::RunConfig, cx: &mut Context<Self>) {
        self.started(Ok(Started::Session(id, None, None)), Some(config), cx);
    }

    pub fn finished(&self) -> Option<&Finished> {
        self.finished.as_ref()
    }

    pub fn is_live(&self) -> bool {
        !self.sessions.is_empty()
    }

    pub fn exception_choices(&self) -> &BTreeMap<String, bool> {
        &self.saved.exceptions
    }

    pub fn exception_error(&self) -> Option<&str> {
        self.exception_error.as_deref()
    }

    /// Records one filter choice and sends every choice to the host; sends follow each other in order.
    pub fn set_exception_choice(&mut self, filter: &str, on: bool, cx: &mut Context<Self>) {
        self.saved.exceptions.insert(filter.to_owned(), on);
        self.persist();
        self.send_exception_choices(cx);
        cx.notify();
    }

    fn send_exception_choices(&mut self, cx: &mut Context<Self>) {
        let choices = self.saved.exceptions.clone();
        let before = self.exception_task.take();
        self.exception_task = Some(cx.spawn(async move |this, cx| {
            if let Some(before) = before {
                before.await;
            }
            let Ok(task) = this.update(cx, |this, cx| {
                this.backend.call_trusted(cx, move |host, _| async move {
                    ops::debug::debug_set_exception_breakpoints(&host, choices).await
                })
            }) else {
                return;
            };
            let result = task.await;
            this.update(cx, |this, cx| {
                this.exception_error = result.err().map(|e| e.message);
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn sessions(&self) -> Vec<(DebugSessionId, String)> {
        self.sessions.iter().map(|s| (s.id, s.name.clone())).collect()
    }

    /// One tab per launch, with the sessions of its child processes and how deep each is below it.
    pub fn session_tabs(&self) -> Vec<SessionTab> {
        let parents: Vec<_> = self.sessions.iter().map(|s| (s.id, s.parent)).collect();
        let page = |id| self.backend.host.debugger.capabilities(id).is_ok_and(|c| c.js_page);
        let named = |id| self.sessions.iter().find(|s| s.id == id).map(|s| s.name.clone()).unwrap_or_default();
        let tab = |(id, owner, children): (_, _, Vec<_>)| SessionTab {
            id,
            owner,
            name: named(id),
            children: children.into_iter().map(|(id, depth)| (id, named(id), depth)).collect(),
        };
        grouped_sessions(&parents, page).into_iter().map(tab).collect()
    }

    pub fn active(&self) -> Option<DebugSessionId> {
        self.active
    }

    /// The active session when it debugs a .NET program on this machine, and its name.
    pub fn dotnet_session(&self) -> Option<(DebugSessionId, String)> {
        let s = self.current().filter(|s| s.adapter == "netcoredbg" && s.exit.is_none())?;
        self.backend.host.debugger.debuggee_pid(s.id).ok().flatten()?;
        Some((s.id, s.name.clone()))
    }

    fn current(&self) -> Option<&Session> {
        self.sessions.iter().find(|s| Some(s.id) == self.active)
    }

    fn session_mut(&mut self, id: DebugSessionId) -> &mut Session {
        if self.ended.contains(&id) {
            return self.late.insert(Session::new(id));
        }
        let i = match self.sessions.iter().position(|s| s.id == id) {
            Some(i) => i,
            None => {
                self.sessions.push(Session::new(id));
                self.sessions.len() - 1
            }
        };
        &mut self.sessions[i]
    }

    /// A session stopped at `path:line` without an adapter, for tests of what the editor and the window show.
    #[doc(hidden)]
    pub fn stand_at(&mut self, path: PathBuf, line: u32, cx: &mut Context<Self>) {
        let id = DebugSessionId(u32::MAX);
        let s = self.session_mut(id);
        s.running = false;
        s.frames = vec![StackFrame {
            id: 1,
            name: "main".into(),
            path: Some(ide_core::IpcPath(path)),
            line,
            column: 0,
            presentation_hint: None,
            instruction_pointer_reference: None,
            adapter_source: false,
            missing_source: None,
        }];
        self.activate(Some(id));
        cx.notify();
    }

    pub fn is_stopped(&self) -> bool {
        self.current().is_some_and(|s| !s.running)
    }

    /// Where the active session stands: the file and the 0-based line of the selected frame.
    pub fn location(&self) -> Option<(PathBuf, u32)> {
        let s = self.current().filter(|s| !s.running)?;
        let frame = s.frame()?;
        Some((frame.path.as_ref()?.to_path_buf(), frame.line))
    }

    pub fn frames(&self) -> Vec<(String, Option<PathBuf>, u32)> {
        self.current().map_or_else(Vec::new, |s| {
            s.frames.iter().map(|f| (f.name.clone(), f.path.as_ref().map(|p| p.to_path_buf()), f.line)).collect()
        })
    }

    pub fn frame_index(&self) -> usize {
        self.current().map_or(0, |s| s.frame)
    }

    pub fn threads(&self) -> Vec<(i64, String)> {
        self.current().map_or_else(Vec::new, |s| s.threads.iter().map(|t| (t.id, t.name.clone())).collect())
    }

    /// The variables tree as `(depth, name, value)` rows.
    pub fn variable_rows(&self) -> Vec<(usize, String, String)> {
        self.current().map_or_else(Vec::new, |s| {
            flatten(&s.scopes, self.pins()).into_iter().map(|(_, d, n)| (d, n.name.clone(), s.labelled(n))).collect()
        })
    }

    pub fn watch_rows(&self) -> Vec<(String, String)> {
        let value = |e: &String| {
            let s = self.current()?;
            s.watches.iter().find(|n| &n.name == e).map(|n| s.labelled(n))
        };
        self.saved.watches.iter().map(|e| (e.clone(), value(e).unwrap_or_default())).collect()
    }

    pub fn console(&self) -> Vec<Line> {
        match (self.current(), &self.finished) {
            (Some(s), _) => s.console.clone(),
            (None, Some(f)) => f.console.clone(),
            _ => Vec::new(),
        }
    }

    /// Empties the console of the selected session, or of the one that ended last.
    pub fn clear_console(&mut self, cx: &mut Context<Self>) {
        let active = self.active;
        match (self.sessions.iter_mut().find(|s| Some(s.id) == active), &mut self.finished) {
            (Some(s), _) => s.console.clear(),
            (None, Some(f)) => f.console.clear(),
            _ => return,
        }
        cx.notify();
    }

    pub fn console_text(&self) -> String {
        self.console().iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }

    fn tell(&self, level: Level, text: String, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.clone() else { return };
        cx.spawn(async move |_, cx| {
            workspace.update(cx, |w, cx| w.notify(level, text, cx)).ok();
        })
        .detach();
    }

    fn fail(&mut self, text: String, cx: &mut Context<Self>) {
        self.pending_rundir = None;
        if let Some(report) = self.report.take() {
            report(Err(text.clone()), cx);
        }
        self.tell(Level::Error, text.clone(), cx);
        self.message = Some(text);
        cx.notify();
    }

    fn show(&self, cx: &mut Context<Self>) {
        self.intel.update(cx, |i, cx| i.show(ToolId::Debug, cx));
    }

    // --- events -------------------------------------------------------------------------------

    #[doc(hidden)]
    pub fn deliver(&mut self, id: DebugSessionId, event: &ide_core::event::DebugEvent, cx: &mut Context<Self>) {
        self.on_event(id, event, cx)
    }

    fn on_event(&mut self, id: DebugSessionId, event: &ide_core::event::DebugEvent, cx: &mut Context<Self>) {
        use ide_core::event::DebugEvent as E;
        match event {
            E::Started { name, adapter, parent } => {
                let s = self.session_mut(id);
                s.parent = *parent;
                s.name.clone_from(name);
                s.adapter.clone_from(adapter);
                self.finished = None;
                if self.active.is_none() {
                    self.activate(Some(id));
                }
                self.breakpoints.update(cx, |b, cx| b.set_live(true, cx));
                self.show(cx);
            }
            E::Stopped { thread_id, reason, description, all_threads_stopped, .. } => {
                self.breakpoints.update(cx, |b, cx| b.verify_others(cx));
                let s = self.session_mut(id);
                s.clear_stop();
                s.running = false;
                s.stops += 1;
                s.current_stop.store(s.stops, std::sync::atomic::Ordering::Relaxed);
                s.thread = Some(*thread_id);
                s.stopped = Some((*thread_id, reason.clone(), *all_threads_stopped));
                s.reason = description.clone().unwrap_or_else(|| reason.clone());
                self.activate(Some(id));
                let on_stop = OnStop::of(&self.backend.effective().debugger);
                if on_stop.show {
                    self.show(cx);
                }
                if on_stop.variables && (reason.contains("breakpoint") || reason == "exception") {
                    self.tab_request = Some(DebugTab::Threads);
                }
                if on_stop.focus_app {
                    cx.activate(true);
                }
                self.fetch_stack(id, *thread_id, cx);
                self.heap_on_stop(id, cx);
            }
            E::Thread { thread_id, started: false } => {
                self.session_mut(id).threads.retain(|t| t.id != *thread_id);
            }
            E::FlutterAppStarted => self.session_mut(id).flutter_ready = true,
            E::FlutterVmService { uri, .. } => self.session_mut(id).flutter_service = Some(uri.clone()),
            E::FlutterNavigate { path, line, column } => {
                self.intel.update(cx, |i, cx| i.open(path.to_path_buf(), Some(Pos::new(*line, *column)), cx));
            }
            E::Continued { .. } => self.session_mut(id).clear_stop(),
            E::Output { category, output } => {
                let kind = match category.as_str() {
                    "stderr" => Kind::Err,
                    "console" | "important" => Kind::Info,
                    "telemetry" => return,
                    _ => Kind::Out,
                };
                self.session_mut(id).say(kind, output);
                return cx.notify();
            }
            E::BreakpointsChanged { path } => {
                let path = path.to_path_buf();
                self.breakpoints.update(cx, |b, cx| b.refresh_states(path, cx));
            }
            E::Exited { code, signal } => {
                let s = self.session_mut(id);
                s.exit = Some(*code);
                s.say(Kind::Info, &exit_line(*code, *signal));
            }
            E::Terminated => self.end(id, cx),
            _ => return,
        }
        self.sync_values(cx);
        cx.notify();
    }

    fn end(&mut self, id: DebugSessionId, cx: &mut Context<Self>) {
        let Some(i) = self.sessions.iter().position(|s| s.id == id) else { return };
        let s = self.sessions.remove(i);
        if let Some(stop) = s.stop_run {
            stop(cx);
        }
        self.ended.push(id);
        if self.ended.len() > 64 {
            self.ended.remove(0);
        }
        self.finished = Some(Finished { name: s.name, config: s.config, code: s.exit, console: s.console });
        if self.active == Some(id) {
            self.activate(self.sessions.first().map(|s| s.id));
        }
        let live = self.is_live();
        self.breakpoints.update(cx, |b, cx| b.set_live(live, cx));
        if !live && self.backend.effective().debugger.hide_on_termination {
            self.hide_window(cx);
        }
    }

    /// Hides the Debug tool window (Hide debug window on process termination).
    fn hide_window(&self, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.clone() else { return };
        cx.spawn(async move |_, cx| {
            workspace
                .update(cx, |w, cx| {
                    if w.tool_shown(ToolId::Debug) {
                        w.toggle_tool(ToolId::Debug, cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    // --- stop: frames, scopes, variables ----------------------------------------------------

    fn fetch_stack(&mut self, id: DebugSessionId, thread: i64, cx: &mut Context<Self>) {
        let epoch = self.session_mut(id).epoch;
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            let threads = ops::debug::debug_threads(&host, id).await.unwrap_or_default();
            let frames = ops::debug::debug_stack_trace(&host, id, thread, None).await?;
            Ok((threads, frames))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok((threads, frames)) => this.got_stack(id, epoch, threads, frames, cx),
                Err(e) => this.session_mut(id).say(Kind::Err, &format!("{}\n", e.message)),
            })
            .ok();
        })
        .detach();
    }

    fn got_stack(
        &mut self,
        id: DebugSessionId,
        epoch: u64,
        threads: Vec<ThreadInfo>,
        frames: Vec<StackFrame>,
        cx: &mut Context<Self>,
    ) {
        let s = self.session_mut(id);
        if s.epoch != epoch {
            return;
        }
        s.threads = threads;
        s.threads_stop = s.stops;
        let core = s.config.as_ref().and_then(|c| c.extras.params.get("goKind")).is_some_and(|k| k == "core");
        let reason = s.stopped.as_ref().map_or("", |(_, reason, _)| reason.as_str());
        let crashed = s.adapter == "delve" && (matches!(reason, "panic" | "exception") || core);
        let first = first_frame(&frames, crashed);
        s.frames = frames;
        self.select_frame(first, cx);
    }

    pub fn select_frame(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let s = self.session_mut(id);
        let Some(frame) = s.frames.get(index).cloned() else { return };
        // A coroutine's suspended caller (or the separator above them) has no variables: only its source.
        if ide_dap::coroutines::is_async_frame(frame.id) {
            if let Some(path) = &frame.path {
                self.intel.update(cx, |i, cx| i.open(path.to_path_buf(), Some(Pos::new(frame.line, 0)), cx));
            }
            return cx.notify();
        }
        s.frame = index;
        s.scopes.clear();
        s.edit_pending = false;
        s.watches.clear();
        s.epoch += 1;
        let epoch = s.epoch;
        self.selected_var = None;
        self.refresh_low_level(cx);
        if let Some(path) = frame.path.as_ref().filter(|_| frame.missing_source.as_deref() == Some("file")) {
            let note = crate::locale::message("Source file not found: {path}", "path", &path.to_string_lossy());
            self.session_mut(id).say(Kind::Info, &format!("{note}\n"));
        } else if let Some(path) = &frame.path {
            let (path, at) = (path.to_path_buf(), Some(Pos::new(frame.line, 0)));
            self.intel.update(cx, |i, cx| match frame.adapter_source {
                true => i.open_read_only(path, at, cx),
                false => i.open(path, at, cx),
            });
        }
        let scopes = self
            .backend
            .call_trusted(cx, move |host, _| async move { ops::debug::debug_scopes(&host, id, frame.id).await });
        self.evaluate_inline(false, cx);
        let exprs = self.saved.watches.clone();
        let frame_id = frame.id;
        let context = self.eval_context(id);
        let watches = self.backend.call_trusted(cx, move |host, _| async move {
            let mut out = Vec::new();
            for expr in exprs {
                let asked = ops::debug::debug_evaluate_in(&host, id, Some(frame_id), expr.clone(), context.clone());
                let node = match asked.await {
                    Ok(v) => Node { name: expr, ..Node::from(v) },
                    Err(e) => Node::text(&expr, e.message),
                };
                out.push(node);
            }
            Ok(out)
        });
        cx.spawn(async move |this, cx| {
            let (scopes, watches) = (scopes.await, watches.await);
            this.update(cx, |this, cx| {
                let s = this.session_mut(id);
                if s.epoch != epoch {
                    return;
                }
                match scopes {
                    Ok(scopes) => {
                        s.scopes = scopes
                            .into_iter()
                            .map(|sc| Node { reference: sc.variables_reference, ..Node::text(&sc.name, String::new()) })
                            .collect();
                    }
                    Err(e) => s.say(Kind::Err, &format!("{}\n", e.message)),
                }
                s.watches = watches.unwrap_or_default();
                for scope in 0..local_scopes(&s.scopes) {
                    this.toggle_node(vec![scope], cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn select_thread(&mut self, thread: i64, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let s = self.session_mut(id);
        if s.thread != Some(thread) {
            s.frames.clear();
            s.scopes.clear();
            s.watches.clear();
        }
        s.edit_pending = false;
        s.thread = Some(thread);
        s.epoch += 1;
        self.fetch_stack(id, thread, cx);
    }

    /// Delve's session: its threads are goroutines.
    pub fn is_go(&self) -> bool {
        self.current().is_some_and(|s| s.adapter == "delve")
    }

    /// The goroutines of the paused Go session with their status: the reason of the stop for the goroutine that
    /// stopped, `running` for one that was on a thread, else why it waits (once [`Self::fetch_waits`] has looked).
    pub fn goroutines(&self) -> Vec<(goroutines::Goroutine, String)> {
        let Some(s) = self.current().filter(|s| s.adapter == "delve" && !s.running) else { return Vec::new() };
        let waits = (s.waits.0 == s.stops).then_some(&s.waits.1);
        s.threads
            .iter()
            .filter_map(|t| goroutines::parse(&t.name))
            .map(|g| {
                let status = match &s.stopped {
                    Some((id, reason, _)) if *id == g.id => reason.clone(),
                    _ if g.thread.is_some() => "running".to_owned(),
                    _ => waits.and_then(|w| w.get(&g.id)).copied().unwrap_or("waiting").to_owned(),
                };
                (g, status)
            })
            .collect()
    }

    /// [`Self::goroutines`] as the Goroutines tab lists them: matching its filter text and Show user code only.
    pub fn goroutine_rows(&self) -> Vec<(goroutines::Goroutine, String)> {
        let all = self.goroutines();
        let (query, user_only) = &self.goroutine_filter;
        let list: Vec<goroutines::Goroutine> = all.iter().map(|(g, _)| g.clone()).collect();
        let keep: Vec<i64> = goroutines::filter(&list, query, *user_only).iter().map(|g| g.id).collect();
        all.into_iter().filter(|(g, _)| keep.contains(&g.id)).collect()
    }

    pub fn goroutine_filter(&self) -> (&str, bool) {
        (&self.goroutine_filter.0, self.goroutine_filter.1)
    }

    pub fn set_goroutine_filter(&mut self, query: String, user_only: bool, cx: &mut Context<Self>) {
        self.goroutine_filter = (query, user_only);
        cx.notify();
    }

    /// Looks at the stacks of the paused goroutines (once a stop) for why each one waits.
    pub fn fetch_waits(&mut self, cx: &mut Context<Self>) {
        const MOST: usize = 500;
        // The wait reason is in the runtime frames at the top of a blocked goroutine's stack.
        const WAIT_FRAMES: u32 = 8;
        let Some(id) = self.active else { return };
        let s = self.session_mut(id);
        // The goroutines of this stop: the list of the last one may lack those that started since.
        if s.running
            || s.adapter != "delve"
            || s.threads.is_empty()
            || s.waits.0 == s.stops
            || s.threads_stop != s.stops
        {
            return;
        }
        let stop = s.stops;
        s.waits = (stop, BTreeMap::new());
        let ids: Vec<i64> = s.threads.iter().map(|t| t.id).take(MOST).collect();
        let current = s.current_stop.clone();
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            let mut out = BTreeMap::new();
            for g in ids {
                if current.load(std::sync::atomic::Ordering::Relaxed) != stop {
                    break;
                }
                let Ok(frames) = ops::debug::debug_stack_trace(&host, id, g, Some(WAIT_FRAMES)).await else { continue };
                if let Some(reason) = goroutines::wait_reason(frames.iter().map(|f| f.name.as_str())) {
                    out.insert(g, reason);
                }
            }
            Ok(out)
        });
        cx.spawn(async move |this, cx| {
            let Ok(waits) = task.await else { return };
            this.update(cx, |this, cx| {
                let s = this.session_mut(id);
                if s.stops == stop && !s.running {
                    s.waits.1 = waits;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Makes `id` the active session; the memory and disassembly views belong to the one they were read from.
    fn activate(&mut self, id: Option<DebugSessionId>) {
        if self.active != id {
            self.memory_lookup += 1;
            self.memory.address = None;
            self.memory.label.clear();
            self.memory.offset = 0;
            self.memory.block = None;
            self.memory.error = None;
            self.disassembly = crate::memview::DisassemblyView { session: id, ..Default::default() };
        }
        self.active = id;
    }

    pub fn select_session(&mut self, id: DebugSessionId, cx: &mut Context<Self>) {
        if self.sessions.iter().any(|s| s.id == id) {
            self.activate(Some(id));
            self.refresh_low_level(cx);
            cx.notify();
        }
    }

    /// Opens or closes a node of the variables tree; its children are asked for the first time it opens.
    pub fn toggle_node(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let s = self.session_mut(id);
        let epoch = s.epoch;
        let Some(node) = node_at(&mut s.scopes, &path) else { return };
        node.open = !node.open;
        if node.open && node.children.is_none() && node.reference > 0 {
            let reference = node.reference;
            let sort = self.backend.effective().debugger.sort_values;
            let task = self.backend.call_trusted(cx, move |host, _| async move {
                ops::debug::debug_variables(&host, id, reference).await
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    let s = this.session_mut(id);
                    if s.epoch != epoch {
                        return;
                    }
                    let entry = path.len() > 1
                        && node_at(&mut s.scopes, &path[..path.len() - 1])
                            .is_some_and(|p| p.type_name.as_deref().is_some_and(crate::dbgdata::is_map));
                    if let Some(node) = node_at(&mut s.scopes, &path) {
                        let mut children: Vec<Node> = match result {
                            Ok(vars) => vars.into_iter().map(Node::from).collect(),
                            Err(e) => vec![Node::text("error", e.message)],
                        };
                        if sort {
                            sort_by_name(&mut children);
                        }
                        if entry {
                            label_entry(&mut children);
                        }
                        node.children = Some(children);
                    }
                    this.sync_values(cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    // --- evaluate and watches ---------------------------------------------------------------

    fn frame_id(&self) -> Option<i64> {
        self.current().and_then(|s| s.frame()).map(|f| f.id)
    }

    /// The context of an evaluation that is not typed into the console: GDB reads `repl` input as a CLI command, so
    /// its watches, Evaluate Expression and hovers ask in `watch` (web: `DebugToolWindow`, `Overlays`).
    fn eval_context(&self, id: DebugSessionId) -> Option<String> {
        self.sessions.iter().find(|s| s.id == id).filter(|s| s.adapter == "gdb").map(|_| "watch".to_owned())
    }

    /// Evaluates in the selected frame; the console shows the expression and its value.
    pub fn evaluate(&mut self, expr: String, cx: &mut Context<Self>) {
        let (Some(id), expr) = (self.active, expr.trim().to_owned()) else { return };
        if expr.is_empty() {
            return;
        }
        self.session_mut(id).say(Kind::Echo, &format!("> {expr}\n"));
        let frame = self.frame_id();
        let asked = expr.clone();
        let task = self
            .backend
            .call_trusted(cx, move |host, _| async move { ops::debug::debug_evaluate(&host, id, frame, asked).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let (kind, text) = match result {
                    Ok(v) => (Kind::Info, v.value),
                    Err(e) => (Kind::Err, e.message),
                };
                this.session_mut(id).say(kind, &format!("{text}\n"));
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Evaluates for the Evaluate dialog: the result is a tree that opens like the variables.
    pub fn evaluate_tree(&mut self, expr: String, cx: &mut Context<Self>) {
        let (Some(id), expr) = (self.active, expr.trim().to_owned()) else { return };
        let frame = self.frame_id();
        self.remember(false, &expr);
        let (asked, context) = (expr.clone(), self.eval_context(id));
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_evaluate_in(&host, id, frame, asked, context).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.eval = Some(match result {
                    Ok(v) => Node { name: expr, ..Node::from(v) },
                    Err(e) => Node::text(&expr, e.message),
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn eval_rows(&self) -> Vec<(Vec<usize>, usize, String, String, bool, bool)> {
        self.eval.as_ref().map_or_else(Vec::new, |n| {
            flatten(std::slice::from_ref(n), &Default::default())
                .into_iter()
                .map(|(p, d, n)| {
                    let value = self.current().map_or_else(|| n.value.clone(), |s| s.labelled(n));
                    (p, d, n.name.clone(), value, n.reference > 0, n.open)
                })
                .collect()
        })
    }

    pub fn toggle_eval(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let Some(root) = self.eval.as_mut() else { return };
        let Some(node) = node_at(std::slice::from_mut(root), &path) else { return };
        node.open = !node.open;
        if node.open && node.children.is_none() && node.reference > 0 {
            let reference = node.reference;
            let task = self.backend.call_trusted(cx, move |host, _| async move {
                ops::debug::debug_variables(&host, id, reference).await
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    if let Some(root) = this.eval.as_mut()
                        && let Some(node) = node_at(std::slice::from_mut(root), &path)
                    {
                        node.children = Some(match result {
                            Ok(vars) => vars.into_iter().map(Node::from).collect(),
                            Err(e) => vec![Node::text("error", e.message)],
                        });
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    pub fn add_watch(&mut self, expr: String, cx: &mut Context<Self>) {
        let expr = expr.trim().to_owned();
        if expr.is_empty() || self.saved.watches.contains(&expr) {
            return;
        }
        self.saved.watches.push(expr);
        self.persist();
        self.refresh_frame(cx);
    }

    pub fn remove_watch(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.saved.watches.len() {
            self.saved.watches.remove(index);
            self.selected_watch = None;
            self.persist();
            self.refresh_frame(cx);
        }
    }

    /// Move Watch Up (-1) and Down (1): the watch changes places with its neighbour and stays selected. Values are not
    /// evaluated again, a watch can have side effects.
    pub fn move_watch(&mut self, index: usize, delta: isize, cx: &mut Context<Self>) {
        let Some(to) = index.checked_add_signed(delta).filter(|to| *to < self.saved.watches.len()) else { return };
        if index >= self.saved.watches.len() {
            return;
        }
        self.saved.watches.swap(index, to);
        self.selected_watch = Some(to);
        self.persist();
        cx.notify();
    }

    /// [`Self::move_watch`] on the selected watch.
    pub fn move_selected_watch(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(index) = self.selected_watch {
            self.move_watch(index, delta, cx);
        }
    }

    pub fn select_watch(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected_watch = Some(index);
        self.selected_var = None;
        cx.notify();
    }

    /// The expression whose value the row a menu was opened on shows.
    fn menu_expression(&self, menu: &DbgMenu) -> Option<String> {
        match menu {
            DbgMenu::Watch(i) => self.saved.watches.get(*i).cloned(),
            DbgMenu::Inline(watch) => Some(watch.expression.clone()),
            DbgMenu::Variable(path) if path.len() > 1 => {
                let node = node_in(&self.current()?.scopes, path)?;
                let local = path.len() == 2 && path[0] < local_scopes(&self.current()?.scopes);
                let own = || (local && node.variable.is_none()).then(|| node.name.clone());
                node.evaluate_name.clone().filter(|e| !e.is_empty()).or_else(own)
            }
            _ => None,
        }
    }

    /// Replaces the expression of a watch; an empty text removes it.
    pub fn edit_watch(&mut self, index: usize, text: String, cx: &mut Context<Self>) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return self.remove_watch(index, cx);
        }
        if let Some(w) = self.saved.watches.get_mut(index) {
            *w = text;
            self.persist();
            self.refresh_frame(cx);
        }
    }

    fn persist(&self) {
        if let Some((root, _)) = &self.key {
            dbgdata::save(&self.store, root, &self.saved);
        }
    }

    /// Past expressions of the field `kind` (`evaluate` or `console`), newest first.
    pub fn history(&self, console: bool) -> &[String] {
        if console { &self.saved.console } else { &self.saved.evaluate }
    }

    pub fn remember(&mut self, console: bool, expr: &str) {
        let list = if console { &mut self.saved.console } else { &mut self.saved.evaluate };
        Saved::remember(list, expr);
        self.persist();
    }

    /// The adapter's completions for `text` with the caret at byte `caret`, in the selected frame.
    pub fn complete(
        &self,
        text: String,
        caret: usize,
        cx: &mut Context<Self>,
    ) -> Option<Task<Vec<ide_dap::DebugCompletion>>> {
        let id = self.active.filter(|_| self.is_stopped())?;
        let frame = self.frame_id();
        let column = text[..caret].encode_utf16().count() as u32;
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_completions(&host, id, frame, text, 0, column).await
        });
        Some(cx.spawn(async move |_, _| task.await.unwrap_or_default()))
    }

    /// Puts the values of the selected frame's locals after the line ends of the file the session stands in,
    /// and takes them out of every other tab (and of all of them while the program runs).
    fn sync_values(&self, cx: &mut Context<Self>) {
        let Some(workspace) = &self.workspace else { return };
        // Settings › Debugger › Data Views › Show values inline.
        let shown = self.backend.effective().debugger.inline_values;
        let stopped_at = self.location();
        let scopes = self.current().map_or(&[][..], |s| s.scopes.as_slice());
        let locals: Vec<(String, String)> = scopes[..local_scopes(scopes)]
            .iter()
            .filter_map(|scope| scope.children.as_ref())
            .flatten()
            .filter_map(|n| Some((n.name.clone(), self.current()?.labelled(n))))
            .collect();
        let Ok(tabs) = workspace.read_with(cx, |w, cx| w.editors().read(cx).tabs().to_vec()) else { return };
        for view in tabs {
            let values = match &stopped_at {
                Some((path, line)) if view.read(cx).path == *path => {
                    let text = view.read(cx).text(cx);
                    let shown = if shown {
                        dbgdata::inline_lines(&text, *line as usize, dbgdata::dollar_names(path), &locals)
                    } else {
                        Vec::new()
                    };
                    self.with_inline_watches(shown, cx)
                }
                _ => Vec::new(),
            };
            view.update(cx, |v, cx| v.set_debug_values(values, cx));
        }
    }

    pub fn thread_states(&self) -> Vec<(i64, String, ThreadState)> {
        let Some(s) = self.current() else { return Vec::new() };
        s.threads
            .iter()
            .map(|t| {
                let state = match &s.stopped {
                    _ if s.running => ThreadState::Running,
                    Some((id, reason, _)) if *id == t.id => {
                        if reason.contains("breakpoint") {
                            ThreadState::AtBreakpoint
                        } else {
                            ThreadState::Suspended
                        }
                    }
                    Some((_, _, true)) => ThreadState::Suspended,
                    _ => ThreadState::Running,
                };
                (t.id, thread_title(&t.name).to_owned(), state)
            })
            .collect()
    }

    pub fn selected_thread(&self) -> Option<i64> {
        self.current().and_then(|s| s.thread)
    }

    /// The frames with whether they are library code; `root` is the project folder.
    pub fn frame_list(&self) -> Vec<Frame> {
        let root = self.key.as_ref().map(|k| k.0.as_path());
        self.current().map_or_else(Vec::new, |s| {
            s.frames
                .iter()
                .enumerate()
                .map(|(index, f)| {
                    let path = f.path.as_ref().map(|p| p.to_path_buf());
                    let library = dbgdata::is_library(f.presentation_hint.as_deref(), path.as_deref(), root);
                    Frame { index, name: f.name.clone(), path, line: f.line, library }
                })
                .collect()
        })
    }

    pub fn copy_stack(&self, cx: &mut Context<Self>) {
        let text = self.frame_list().iter().map(dbgdata::label).collect::<Vec<_>>().join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn refresh_frame(&mut self, cx: &mut Context<Self>) {
        match self.current().filter(|s| !s.running).map(|s| s.frame) {
            Some(frame) => self.select_frame(frame, cx),
            None => cx.notify(),
        }
    }

    /// Evaluates the identifier under the mouse for a hover; `None` unless a session stands at a frame.
    pub fn hover_value(&self, expr: String, cx: &mut Context<Self>) -> Option<Task<Option<String>>> {
        let id = self.active.filter(|_| self.is_stopped())?;
        if !self.backend.effective().debugger.value_tooltip {
            return None;
        }
        let (frame, context) = (self.frame_id(), self.eval_context(id));
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_evaluate_in(&host, id, frame, expr.clone(), context).await
        });
        Some(cx.spawn(async move |this, cx| {
            let node = Node::from(task.await.ok()?);
            let labelled = this.read_with(cx, |d, _| d.current().map(|s| s.labelled(&node)));
            Some(labelled.ok().flatten().unwrap_or(node.value))
        }))
    }

    // --- control ----------------------------------------------------------------------------

    /// Lets the program go on with `call` once the debugger has every change of the breakpoints: one that was just
    /// removed must not stop it again.
    fn go_on<Fut>(
        &self,
        call: impl FnOnce(Arc<ide_host::Host>, Arc<str>) -> Fut + Send + 'static,
        cx: &mut Context<Self>,
    ) where
        Fut: Future<Output = IdeResult<()>> + Send + 'static,
    {
        let (sent, all_sent) = futures::channel::oneshot::channel();
        self.breakpoints.update(cx, |b, cx| b.when_flushed(move |_, _| _ = sent.send(()), cx));
        cx.spawn(async move |this, cx| {
            all_sent.await.ok();
            this.update(cx, |this, cx| this.report(this.backend.call_trusted(cx, call), cx)).ok();
        })
        .detach();
    }

    fn report(&self, task: Task<IdeResult<()>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                this.update(cx, |this, cx| this.fail(e.message, cx)).ok();
            }
        })
        .detach();
    }

    pub fn flutter_service(&self) -> Option<String> {
        self.current()?.flutter_service.clone()
    }

    pub fn flutter_restart(&mut self, full: bool, save: bool, cx: &mut Context<Self>) {
        let Some(id) = self.current().filter(|s| s.flutter_ready).map(|s| s.id) else {
            if !save {
                self.fail("No Flutter debug session is ready for hot reload.".into(), cx);
            }
            return;
        };
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            if full {
                ops::debug::debug_hot_restart(&host, id).await
            } else {
                use ide_dap::HotReloadReason;
                let reason = if save { HotReloadReason::Save } else { HotReloadReason::Manual };
                ops::debug::debug_hot_reload(&host, id, reason).await
            }
        });
        self.report(task, cx);
    }

    fn stopped(&self) -> Option<(DebugSessionId, i64)> {
        let s = self.current().filter(|s| !s.running && !self.streams.running(s.id))?;
        Some((s.id, s.thread?))
    }

    /// Whether the program is stopped and can go on: that of a core dump cannot.
    pub fn can_move(&self) -> bool {
        self.is_stopped() && !self.caps().core_dump
    }

    pub fn step(&mut self, kind: StepKind, cx: &mut Context<Self>) {
        if let Some((id, thread)) = self.stopped().filter(|_| self.can_move()) {
            self.go_on(move |host, _| async move { ops::debug::debug_step(&host, id, thread, kind).await }, cx);
        }
    }

    pub fn resume(&mut self, cx: &mut Context<Self>) {
        if let Some((id, thread)) = self.stopped().filter(|_| self.can_move()) {
            self.go_on(move |host, _| async move { ops::debug::debug_resume(&host, id, thread).await }, cx);
        }
    }

    pub fn pause(&mut self, cx: &mut Context<Self>) {
        let Some(s) = self.current().filter(|s| s.running) else { return };
        let (id, thread) = (s.id, s.thread);
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            let thread = match thread {
                Some(t) => t,
                None => ops::debug::debug_threads(&host, id).await?.first().map_or(1, |t| t.id),
            };
            ops::debug::debug_pause(&host, id, thread).await
        });
        self.report(task, cx);
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.go_target.cancel();
        let ids: Vec<DebugSessionId> = self.sessions.iter().map(|s| s.id).collect();
        for id in ids {
            self.stop_session(id, cx);
        }
    }

    /// The close button of a session tab: stops the session when its program still runs, then drops it.
    pub fn close_session(&mut self, id: DebugSessionId, cx: &mut Context<Self>) {
        match self.sessions.iter().find(|s| s.id == id) {
            Some(s) if s.exit.is_some() => {
                // An adapter may never report `terminated` (kotlin-lsp's): the host still lists the session.
                let stopped =
                    self.backend.call(cx, move |host, _| async move { ops::debug::debug_stop(&host, id).await });
                cx.spawn(async move |_, _| {
                    stopped.await.ok();
                })
                .detach();
                self.end(id, cx);
                cx.notify();
            }
            Some(_) => self.stop_session(id, cx),
            None => {}
        }
    }

    /// The icon of a session tab: running, paused at a stop, or ended (its program exited).
    pub fn session_icon(&self, id: DebugSessionId) -> &'static str {
        match self.sessions.iter().find(|s| s.id == id) {
            Some(s) if s.exit.is_some() => "stop",
            Some(s) if s.running => "thread-running",
            _ => "thread-suspended",
        }
    }

    fn stop_session(&mut self, id: DebugSessionId, cx: &mut Context<Self>) {
        let tests = self.sessions.iter_mut().find(|s| s.id == id).and_then(|s| s.stop_tests.take());
        if let Some(stop) = tests.and_then(|t| t.take()) {
            stop(cx);
        }
        // An adapter may never report `terminated` (kotlin-lsp's): a session the host no longer lists is over.
        let gone = self.backend.call(cx, move |host, w| async move {
            let stopped = ops::debug::debug_stop(&host, id).await;
            let listed = ops::debug::debug_sessions(&host, &w)?.iter().any(|s| s.id == id);
            match stopped {
                Err(e) if listed => Err(e),
                _ => Ok(!listed),
            }
        });
        // An adapter that never answers must not leave the window stuck: after a while the session is dropped here.
        let wait = self.backend.call(cx, |_, _| async {
            tokio::time::sleep(STOP_GRACE).await;
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            match gone.await {
                Ok(true) => {
                    this.update(cx, |this, cx| {
                        this.end(id, cx);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                Ok(false) => {}
                Err(e) => {
                    this.update(cx, |this, cx| this.fail(e.message, cx)).ok();
                }
            }
            if wait.await.is_ok() {
                this.update(cx, |this, cx| {
                    if this.sessions.iter().any(|s| s.id == id) {
                        this.session_mut(id).say(
                            Kind::Err,
                            "The adapter did not confirm the stop; the program may still be running.\n",
                        );
                        this.end(id, cx);
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn run_to_cursor(&mut self, cx: &mut Context<Self>) {
        self.run_to(false, cx)
    }

    fn run_to(&mut self, force: bool, cx: &mut Context<Self>) {
        let (Some((id, thread)), Some((path, line))) =
            (self.stopped().filter(|_| self.can_move()), self.cursor_line(cx))
        else {
            return;
        };
        self.go_on(
            move |host, _| async move { ops::debug::debug_run_to(&host, id, thread, path, line, force).await },
            cx,
        );
    }

    /// Set Next Statement: the program continues from the caret's line, without running the code in between.
    pub fn set_next_statement(&mut self, cx: &mut Context<Self>) {
        let (Some((id, thread)), Some((path, line))) = (self.stopped(), self.cursor_line(cx)) else { return };
        if !self.caps().goto_targets {
            let text = crate::locale::text("The debugger of this program cannot set the next statement.");
            return self.tell(Level::Info, text.to_string(), cx);
        }
        // The adapter moves the thread's top frame and doesn't compare its file with the caret's. A thread that didn't
        // report the stop may be blocked in native code: it would take the jump later.
        let here = self.current().is_some_and(|s| {
            let reported = s.stopped.as_ref().is_some_and(|(t, ..)| *t == thread);
            let top = s.frames.first().and_then(|f| f.path.as_ref());
            reported && s.frame == 0 && top.is_some_and(|p| p.0 == path)
        });
        if !here {
            let text = crate::locale::text(
                "Select the thread that stopped and its top frame, and put the caret in the function shown there.",
            );
            return self.tell(Level::Info, text.to_string(), cx);
        }
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_set_next_statement(&host, id, thread, path, line).await
        });
        self.report(task, cx);
    }

    /// What the active session can do in place of what the host says, for tests of sessions without an adapter.
    #[doc(hidden)]
    pub fn set_test_caps(&mut self, caps: DebugCapabilities) {
        self.test_caps = Some(caps);
    }

    pub fn caps(&self) -> DebugCapabilities {
        if let Some(caps) = self.test_caps.clone() {
            return caps;
        }
        self.active.and_then(|id| ops::debug::debug_capabilities(&self.backend.host, id).ok()).unwrap_or_default()
    }

    pub fn open_menu(&mut self, at: Point<Pixels>, menu: DbgMenu, cx: &mut Context<Self>) {
        if let DbgMenu::Frame(i) = menu {
            self.select_frame(i, cx);
        }
        if matches!(&menu, DbgMenu::More | DbgMenu::Frame(_)) {
            self.find_streams(cx);
        }
        self.menu = Some((at, menu));
        cx.notify();
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    fn reset_frame(&mut self, cx: &mut Context<Self>) {
        let Some(frame) = self.current().and_then(|s| s.frames.get(s.frame)).map(|f| f.id) else { return };
        let Some(id) = self.active.filter(|_| self.caps().restart_frame) else { return };
        let task = self
            .backend
            .call_trusted(cx, move |host, _| async move { ops::debug::debug_restart_frame(&host, id, frame).await });
        self.report(task, cx);
    }

    /// Smart Step Into: one call (or none) on the line steps straight in, several are picked from a menu.
    fn smart_step_into(&mut self, cx: &mut Context<Self>) {
        let Some((id, thread)) = self.stopped() else { return };
        let frame = self.current().and_then(|s| s.frames.get(s.frame)).map(|f| f.id);
        let Some(frame) = frame.filter(|_| self.caps().step_in_targets) else { return self.step(StepKind::Into, cx) };
        let task = self
            .backend
            .call_trusted(cx, move |host, _| async move { ops::debug::debug_step_in_targets(&host, id, frame).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(list) if list.len() <= 1 => match list.first() {
                    Some(t) => this.step_in_target(id, thread, t.id, cx),
                    None => this.step(StepKind::Into, cx),
                },
                Ok(list) => {
                    let at = this.menu.as_ref().map_or_else(Point::default, |m| m.0);
                    this.menu = Some((at, DbgMenu::Targets(list)));
                    cx.notify();
                }
                Err(e) => this.fail(e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    fn step_in_target(&mut self, id: DebugSessionId, thread: i64, target: i64, cx: &mut Context<Self>) {
        self.go_on(move |host, _| async move { ops::debug::debug_step_in_target(&host, id, thread, target).await }, cx);
    }

    /// Watches the variable at `path` of the tree: the adapter says how it can be watched (`dataBreakpointInfo` in the
    /// container it was listed in), and the watchpoint joins the Breakpoints dialog's list.
    pub fn add_watchpoint(&mut self, path: Vec<usize>, access: &'static str, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let frame = self.frame_id();
        let s = self.session_mut(id);
        if path.len() < 2 {
            return;
        }
        let Some(container) = node_at(&mut s.scopes, &path[..path.len() - 1]).map(|n| n.reference) else { return };
        let names: Vec<String> =
            (2..=path.len()).filter_map(|n| node_at(&mut s.scopes, &path[..n]).map(|v| v.name.clone())).collect();
        let Some(name) = node_at(&mut s.scopes, &path).map(|n| n.adapter_name().to_owned()) else { return };
        let adapter = s.adapter.clone();
        let label = watch_label(&names);
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_data_breakpoint_info(&host, id, container, name, frame).await
        });
        let breakpoints = self.breakpoints.clone();
        cx.spawn(async move |this, cx| {
            let info = task.await;
            this.update(cx, |this, cx| {
                let problem = match info {
                    Ok(info) => match info.data_id {
                        Some(data) if info.access_types.is_empty() || info.access_types.iter().any(|a| a == access) => {
                            breakpoints.update(cx, |b, cx| b.add_watchpoint(data, label, access, Some(&adapter), cx));
                            return;
                        }
                        Some(_) => format!("{label} cannot be watched for reads"),
                        None if info.description.is_empty() => format!("{label} cannot be watched"),
                        None => format!("{label} cannot be watched: {}", info.description),
                    },
                    Err(e) => e.message,
                };
                this.fail(problem, cx);
            })
            .ok();
        })
        .detach();
    }

    // --- Memory and Disassembly ------------------------------------------------------------

    /// The Debug window shows `tab`: Memory and Disassembly are read for the stop when they show.
    pub fn tab_shown(&mut self, tab: DebugTab, cx: &mut Context<Self>) {
        if self.shown_tab != tab {
            self.shown_tab = tab;
            self.refresh_low_level(cx);
        }
    }

    fn refresh_low_level(&mut self, cx: &mut Context<Self>) {
        if !self.is_stopped() {
            return;
        }
        match self.shown_tab {
            DebugTab::Memory if self.memory.address.is_some() => self.read_memory(cx),
            DebugTab::Disassembly => self.refresh_disassembly(cx),
            _ => {}
        }
    }

    /// A row of Variables was clicked: the Memory tab follows it while no address was typed.
    pub fn select_var(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        self.selected_var = Some(path.clone());
        self.selected_watch = None;
        if self.memory.follow && self.caps().read_memory {
            self.show_memory_of(path, cx);
        }
    }

    pub fn selected_var(&self) -> Option<&[usize]> {
        self.selected_var.as_deref()
    }

    /// The Memory tab reads the variable at `path` of Variables: where a pointer points, where a slice's or a
    /// vector's items start, or else where the value itself is stored.
    pub fn show_memory_of(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        use crate::memview::{is_sequence, pointee, reference};
        let Some(id) = self.active else { return };
        self.memory_lookup += 1;
        let lookup = self.memory_lookup;
        let s = self.session_mut(id);
        let names: Vec<String> =
            (2..=path.len()).filter_map(|n| node_at(&mut s.scopes, &path[..n]).map(|v| v.name.clone())).collect();
        let Some(node) = node_at(&mut s.scopes, &path) else { return };
        let label = watch_label(&names);
        if let Some(at) = pointee(&node.value, node.type_name.as_deref()) {
            return self.set_memory(reference(at), label, cx);
        }
        let own = node.memory.clone();
        if is_sequence(&node.value, node.type_name.as_deref()) && node.reference > 0 {
            if let Some(first) = node.children.as_ref().and_then(|c| c.first()).and_then(|c| c.memory.clone()) {
                return self.set_memory(first, label, cx);
            }
            let reference = node.reference;
            let task = self.backend.call_trusted(cx, move |host, _| async move {
                ops::debug::debug_variables(&host, id, reference).await
            });
            cx.spawn(async move |this, cx| {
                let first = task.await.ok().and_then(|v| v.into_iter().next()).and_then(|v| v.memory_reference);
                this.update(cx, |this, cx| match first.or(own) {
                    _ if this.memory_lookup != lookup => {}
                    Some(at) => this.set_memory(at, label, cx),
                    None => this.memory_problem(format!("{label} has no address"), cx),
                })
                .ok();
            })
            .detach();
            return;
        }
        match own {
            Some(at) => self.set_memory(at, label, cx),
            None => self.memory_problem(format!("{label} has no address"), cx),
        }
    }

    /// The Memory tab's field: an address (`0x7ffd…`), or an expression whose value is a pointer or has an address.
    pub fn show_memory_at(&mut self, text: String, cx: &mut Context<Self>) {
        use crate::memview::{address_value, pointee, reference};
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        self.memory.follow = false;
        self.memory_lookup += 1;
        let lookup = self.memory_lookup;
        if let Some(at) = address_value(&text) {
            return self.set_memory(reference(at), text, cx);
        }
        let Some(id) = self.active else { return };
        let frame = self.frame_id();
        let expr = text.clone();
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_evaluate_in(&host, id, frame, expr, Some("watch".into())).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                _ if this.memory_lookup != lookup => {}
                Ok(v) => match pointee(&v.value, v.type_name.as_deref()).map(reference).or(v.memory_reference) {
                    Some(at) => this.set_memory(at, text, cx),
                    None => this.memory_problem(format!("{text} has no address"), cx),
                },
                Err(e) => this.memory_problem(e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Show in Memory View: the variable's memory, followed from then on.
    fn show_in_memory_view(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        self.memory.follow = true;
        self.selected_var = Some(path.clone());
        self.show_memory_of(path, cx);
        self.show_tab(DebugTab::Memory, cx);
    }

    fn set_memory(&mut self, address: String, label: String, cx: &mut Context<Self>) {
        self.memory.address = Some(address);
        self.memory.label = label;
        self.memory.offset = 0;
        self.memory.block = None;
        self.memory.error = None;
        self.read_memory(cx);
    }

    fn memory_problem(&mut self, problem: String, cx: &mut Context<Self>) {
        self.memory.error = Some(problem);
        cx.notify();
    }

    /// Previous (`-1`) or Next (`1`) page of the Memory tab.
    pub fn memory_page(&mut self, pages: i64, cx: &mut Context<Self>) {
        if self.memory.address.is_some() {
            self.memory.offset += pages * i64::from(crate::memview::PAGE);
            self.read_memory(cx);
        }
    }

    fn read_memory(&mut self, cx: &mut Context<Self>) {
        let (Some(id), Some(address)) = (self.active, self.memory.address.clone()) else { return };
        let offset = self.memory.offset;
        let at = address.clone();
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_read_memory(&host, id, at, offset, crate::memview::PAGE).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.active != Some(id)
                    || this.memory.address.as_ref() != Some(&address)
                    || this.memory.offset != offset
                {
                    return;
                }
                match result {
                    Ok(block) => (this.memory.block, this.memory.error) = (Some(block), None),
                    Err(e) => (this.memory.block, this.memory.error) = (None, Some(e.message)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The instructions around the selected frame's pc. While the pc stays among the rows shown, only its marker moves.
    pub fn refresh_disassembly(&mut self, cx: &mut Context<Self>) {
        use crate::memview::{BEFORE, INSTRUCTIONS};
        let Some(id) = self.active else { return };
        if self.disassembly.session != Some(id) {
            self.disassembly = crate::memview::DisassemblyView { session: Some(id), ..Default::default() };
        }
        let pc = self
            .current()
            .filter(|s| !s.running)
            .and_then(|s| s.frame())
            .and_then(|f| f.instruction_pointer_reference.clone());
        let Some(pc) = pc else {
            self.disassembly = crate::memview::DisassemblyView {
                session: Some(id),
                error: Some("The selected frame has no instruction pointer".into()),
                ..Default::default()
            };
            return cx.notify();
        };
        self.disassembly.pc = Some(pc.clone());
        let near_end = |row: usize, len: usize| row + (BEFORE as usize) >= len;
        if self.disassembly.pc_row().is_some_and(|row| !near_end(row, self.disassembly.rows.len())) {
            return cx.notify();
        }
        let at = pc.clone();
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_disassemble(&host, id, at, BEFORE, INSTRUCTIONS).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.active != Some(id) || this.disassembly.pc.as_ref() != Some(&pc) {
                    return;
                }
                match result {
                    Ok(rows) => (this.disassembly.rows, this.disassembly.error) = (rows, None),
                    Err(e) => (this.disassembly.rows, this.disassembly.error) = (Vec::new(), Some(e.message)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Step Over / Into Instruction.
    pub fn step_instruction(&mut self, kind: StepKind, cx: &mut Context<Self>) {
        if let Some((id, thread)) = self.stopped() {
            self.go_on(
                move |host, _| async move { ops::debug::debug_step_instruction(&host, id, thread, kind).await },
                cx,
            );
        }
    }

    /// `Some(raw)` while the active session debugs a Cargo build: whether Rust values show without the toolchain's
    /// formatters (`languages.rust.debugRawView`).
    pub fn rust_raw_view(&self, _: &App) -> Option<bool> {
        let rust = matches!(self.current()?.config.as_ref()?.kind.as_str(), "cargo" | "rustc");
        rust.then(|| self.backend.effective().languages.rust.debug_raw_view)
    }

    /// Show Raw Rust Values: stored for the project (later sessions start that way) and applied to this one at once,
    /// by turning the formatters' lldb category off or on; the variables are then asked again.
    pub fn toggle_rust_raw_view(&mut self, cx: &mut Context<Self>) {
        let (Some(raw), Some(id)) = (self.rust_raw_view(cx), self.active) else { return };
        let raw = !raw;
        let verb = if raw { "disable" } else { "enable" };
        let command = format!("`type category {verb} {}", ide_dap::rust_formatters::CATEGORY);
        let frame = self.frame_id();
        let task = self.backend.call(cx, move |host, w| async move {
            use ide_workspace::SettingsScope::Project;
            ops::project::settings_set(&host, &w, Project, "languages.rust.debugRawView".into(), raw.to_string())?;
            if let Err(e) = ops::debug::debug_evaluate(&host, id, frame, command).await {
                tracing::debug!("cannot {verb} the Rust formatters now: {}", e.message);
            }
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.session_mut(id).say(Kind::Err, &format!("{}\n", e.message));
                }
                let index = this.current().filter(|s| s.stopped.is_some()).map(|s| s.frame);
                if let Some(index) = index.filter(|_| this.active == Some(id)) {
                    this.select_frame(index, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs a row of the More, frame or targets menu. Evaluate needs a window and is run by the panel.
    pub fn menu_pick(&mut self, id: usize, cx: &mut Context<Self>) {
        let menu = self.menu.take();
        let expression = menu.as_ref().and_then(|(_, m)| self.menu_expression(m));
        if let Some((_, receivers @ DbgMenu::Receivers { .. })) = menu {
            return self.receiver_pick(receivers, id, cx);
        }
        if let Some((_, DbgMenu::Processes(tab))) = menu {
            if let Some(child) = tab.children.get(id) {
                self.select_session(child.0, cx);
            }
            return cx.notify();
        }
        match id {
            PICK_THREAD => {
                if let Some((at, _)) = menu {
                    self.thread_picker(at, cx);
                }
            }
            FORCE_OVER => {
                if let Some((s, thread)) = self.stopped() {
                    let task = self.backend.call_trusted(cx, move |host, _| async move {
                        ops::debug::debug_force_step_over(&host, s, thread).await
                    });
                    self.report(task, cx);
                }
            }
            FORCE_INTO => self.step(StepKind::Into, cx),
            SMART_INTO => self.smart_step_into(cx),
            RUN_TO => self.run_to(false, cx),
            FORCE_RUN_TO => self.run_to(true, cx),
            SET_NEXT => self.set_next_statement(cx),
            EXEC_POINT => self.show_execution_point(cx),
            RESET_FRAME => self.reset_frame(cx),
            THREAD_DUMP => self.thread_dump(cx),
            OPEN_HEAP => self.open_heap_snapshot(cx),
            CAPTURE_HEAP => self.load_snapshot(None, cx),
            TRACE_CHAIN => self.choose_stream(cx),
            RAW_VIEW => self.toggle_rust_raw_view(cx),
            SET_VALUE => {
                if let Some((_, DbgMenu::Variable(path))) = menu {
                    self.edit_variable(path, cx);
                }
            }
            WATCH_WRITE | WATCH_READ => {
                if let Some((_, DbgMenu::Variable(path))) = menu {
                    self.add_watchpoint(path, if id == WATCH_READ { "read" } else { "write" }, cx);
                }
            }
            TYPE_SOURCE => {
                if let Some((_, DbgMenu::Variable(path))) = menu
                    && let Some(text) = self.type_source_of(&path)
                {
                    self.jump_to_type_source(text, cx);
                }
            }
            MARK_OBJECT => {
                if let Some((_, menu)) = &menu {
                    self.mark_object(menu, cx);
                }
            }
            ADD_WATCH => self.add_watch(expression.unwrap_or_default(), cx),
            ADD_INLINE => self.add_inline_at_stop(&expression.unwrap_or_default(), cx),
            REMOVE_INLINE => {
                if let Some((_, DbgMenu::Inline(watch))) = menu {
                    self.remove_inline(&watch, cx);
                }
            }
            WATCH_UP | WATCH_DOWN | REMOVE_WATCH => {
                if let Some((_, DbgMenu::Watch(i))) = menu {
                    match id {
                        WATCH_UP => self.move_watch(i, -1, cx),
                        WATCH_DOWN => self.move_watch(i, 1, cx),
                        _ => self.remove_watch(i, cx),
                    }
                }
            }
            JUMP_SOURCE => self.show_execution_point(cx),
            PIN => {
                if let Some((_, DbgMenu::Variable(path))) = menu {
                    self.toggle_pin(&path, cx);
                }
            }
            STEP_OVER_INSTRUCTION => self.step_instruction(StepKind::Over, cx),
            STEP_INTO_INSTRUCTION => self.step_instruction(StepKind::Into, cx),
            SHOW_MEMORY => {
                if let Some((_, DbgMenu::Variable(path))) = menu {
                    self.show_in_memory_view(path, cx);
                }
            }
            n if n >= TARGET => {
                if let Some((_, DbgMenu::Workers(session, threads))) = &menu
                    && let Some((thread, _, frozen)) = threads.get(n - TARGET)
                {
                    self.freeze_thread(*session, *thread, !frozen, cx);
                } else if let (Some((_, DbgMenu::Targets(list))), Some((id, thread))) = (menu, self.stopped())
                    && let Some(t) = list.get(n - TARGET)
                {
                    self.step_in_target(id, thread, t.id, cx);
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn cursor_line(&self, cx: &App) -> Option<(PathBuf, u32)> {
        let view = self.workspace.as_ref()?.read_with(cx, |w, cx| w.active_editor(cx)).ok().flatten()?;
        let view = view.read(cx);
        Some((view.path.clone(), view.cursor(cx).line))
    }

    fn rerunnable(&self) -> Option<ide_run::RunConfig> {
        self.current().map_or_else(|| self.finished.as_ref()?.config.clone(), |s| s.config.clone())
    }

    pub fn can_rerun(&self) -> bool {
        self.rerunnable().is_some()
    }

    /// Starts the session's own configuration again; the old session of it stops first.
    pub fn rerun(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.rerunnable() else { return };
        self.start_with(Some(config), cx);
    }

    /// Opens the Debug window on `tab`.
    pub fn show_tab(&mut self, tab: DebugTab, cx: &mut Context<Self>) {
        self.tab_shown(tab, cx);
        self.tab_request = Some(tab);
        self.show(cx);
        cx.notify();
    }

    /// After a successful build: reloads the changed classes into the Java sessions that can take them, or offers
    /// to, as Debugger › HotSwap says. Returns what it did.
    pub fn after_compile(&mut self, cx: &mut Context<Self>) -> Option<HotSwapAfter> {
        let capable = self
            .sessions
            .iter()
            .any(|s| ops::debug::debug_capabilities(&self.backend.host, s.id).is_ok_and(|c| c.hot_code_replace));
        let action = hot_swap_after(self.backend.effective().debugger.hot_swap_after_compile, capable)?;
        match action {
            HotSwapAfter::Reload => self.reload_changed_classes(cx),
            HotSwapAfter::Ask => {
                let Some(workspace) = self.workspace.clone() else { return Some(action) };
                let debugger = cx.entity().downgrade();
                cx.spawn(async move |_, cx| {
                    workspace
                        .update(cx, |w, cx| {
                            let reload = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                                debugger.update(cx, |d, cx| d.reload_changed_classes(cx)).ok();
                            });
                            let text = "Classes changed. Reload them into the debug session?";
                            let actions = vec![("Reload", reload as _)];
                            w.overlay().update(cx, |o, cx| o.notify_with(Level::Info, text, actions, cx));
                        })
                        .ok();
                })
                .detach();
            }
        }
        Some(action)
    }

    /// HotSwap (`reloadChangedClasses`): compiles the modules of the sessions that can reload classes, then reloads them.
    pub fn reload_changed_classes(&mut self, cx: &mut Context<Self>) {
        let sessions: Vec<(DebugSessionId, Module)> = self
            .sessions
            .iter()
            .filter(|s| ops::debug::debug_capabilities(&self.backend.host, s.id).is_ok_and(|c| c.hot_code_replace))
            .map(|s| (s.id, s.module.clone().unwrap_or_default()))
            .collect();
        if sessions.is_empty() {
            return self.tell(Level::Info, "No debug session can reload classes".into(), cx);
        }
        if let Some(workspace) = self.workspace.clone() {
            workspace.update(cx, |w, cx| w.editors().update(cx, |a, cx| a.save_all(cx))).ok();
        }
        self.tell(Level::Info, "Compiling changed classes\u{2026}".into(), cx);
        let configs: std::collections::HashMap<DebugSessionId, String> =
            self.sessions.iter().filter_map(|s| Some((s.id, s.config.as_ref()?.id.clone()))).collect();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            // One build per module: the way its launch built it, or the jdtls workspace java-debug follows.
            let mut built = std::collections::BTreeMap::new();
            for (_, module) in &sessions {
                if built.contains_key(module) {
                    continue;
                }
                let (status, outputs) = if module.own_build {
                    let info = ops::java::java_resolve_launch(
                        &host,
                        &w,
                        PathBuf::from(&module.dir),
                        module.test,
                        ide_run::BuildPolicy::Make,
                        ide_core::RequestId::next(),
                        false,
                        ops::Channel::new(|_: ide_build::compile::BuildEvent| {}),
                    )
                    .await?;
                    let files = (!info.written_classes.is_empty()).then_some(info.written_classes);
                    (info.build.unwrap_or(JavaBuildStatus::Failed), (Some(info.output_dirs), files))
                } else {
                    let dir = PathBuf::from(&module.dir);
                    (ops::java::java_build_workspace(&host, &w, dir, None).await?, (None, None))
                };
                built.insert(module.clone(), outputs);
                match status {
                    JavaBuildStatus::Succeeded => {}
                    JavaBuildStatus::Cancelled => {
                        return Ok((Level::Info, "Hot Swap cancelled".to_owned(), Vec::new()));
                    }
                    _ => {
                        return Ok((
                            Level::Error,
                            "Hot Swap failed: compilation failed, fix the errors and reload again.".into(),
                            Vec::new(),
                        ));
                    }
                }
            }
            let (mut changed, mut errors) = (std::collections::BTreeSet::new(), Vec::new());
            let mut events = Vec::new();
            for (id, module) in sessions {
                let (dirs, files) = built.get(&module).cloned().unwrap_or_default();
                let result = ops::debug::debug_redefine_classes(&host, id, dirs, files).await;
                events.extend(redefined(id, configs.get(&id), &result));
                match result {
                    Ok(r) => {
                        changed.extend(r.changed_classes);
                        errors.extend(r.error_message);
                    }
                    Err(e) => errors.push(e.message),
                }
            }
            let (level, text) = hot_swap_message(changed.len(), &errors);
            Ok((level, text, events))
        });
        cx.spawn(async move |this, cx| {
            let (level, text, events) = match task.await {
                Ok(m) => m,
                Err(e) => (Level::Error, format!("Hot Swap failed: {}", e.message), Vec::new()),
            };
            this.update(cx, |this, cx| {
                this.tell(level, text, cx);
                if let Some(workspace) = this.workspace.clone() {
                    crate::plugins::events::classes_redefined(&workspace, events, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn show_execution_point(&mut self, cx: &mut Context<Self>) {
        if let Some((path, line)) = self.location() {
            self.intel.update(cx, |i, cx| i.open(path, Some(Pos::new(line, 0)), cx));
        }
    }

    pub fn toggle_at_cursor(&mut self, cx: &mut Context<Self>) {
        if let Some((path, line)) = self.cursor_line(cx) {
            self.breakpoints.update(cx, |b, cx| b.toggle(&path, line, cx));
        }
    }

    /// Set or remove a function breakpoint on the Swift declaration at the caret.
    pub fn toggle_method_breakpoint(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.as_ref();
        let Some(view) = workspace.and_then(|w| w.read_with(cx, |w, cx| w.active_editor(cx)).ok().flatten()) else {
            return;
        };
        let method = view.read_with(cx, |v, cx| crate::swift::method_at(&v.path, &v.text(cx), v.cursor(cx).line));
        if let Some(name) = method {
            self.breakpoints.update(cx, |b, cx| {
                if let Some(i) = b.functions().iter().position(|f| f.name == name) {
                    b.remove_function(i, cx);
                } else {
                    b.add_function(&name, cx);
                }
            });
        }
    }

    /// A watchpoint on the Java or Kotlin field the caret's line declares: it stops where the field is assigned.
    pub fn toggle_field_watchpoint(&mut self, cx: &mut Context<Self>) {
        let workspace = self.workspace.as_ref();
        let Some(view) = workspace.and_then(|w| w.read_with(cx, |w, cx| w.active_editor(cx)).ok().flatten()) else {
            return;
        };
        let (path, text, line) = view.read_with(cx, |v, cx| (v.path.clone(), v.text(cx), v.cursor(cx).line));
        if let Some(field) = crate::jvmfield::field_at(&path, &text, line) {
            self.breakpoints.update(cx, |b, cx| b.toggle_watchpoint(field.data_id(), field.label(), cx));
        }
    }

    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    /// Programs attached to before, the last first: Attach to Process lists their processes at the top.
    pub fn attach_history(&self) -> &[String] {
        &self.attach_history
    }

    /// Attaches the debugger of a process Attach to Process listed; the editor's breakpoints go with it.
    pub fn attach_process(&mut self, process: ide_dap::attach::AttachableProcess, cx: &mut Context<Self>) {
        if self.starting {
            return;
        }
        let root = self
            .workspace
            .as_ref()
            .and_then(|w| w.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok())
            .flatten();
        self.message = None;
        self.missing = None;
        self.attach_history.retain(|n| *n != process.name);
        self.attach_history.insert(0, process.name.clone());
        self.attach_history.truncate(8);
        self.starting = true;
        self.show(cx);
        let launch = crate::attachdlg::launch(&process, root.as_deref());
        let files = self.breakpoints.read(cx).for_host();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let launch = if launch.adapter == crate::javadebug::JAVA_ADAPTER {
                let root = root.unwrap_or_default();
                if ops::java::java_debug_adapter(&host, &w, PathBuf::new()).await? == crate::javadebug::JAVA_ANALYZER {
                    crate::attachdlg::with_analyzer(launch, &root)
                } else {
                    let server = ops::java::java_debug_server(&host, &w, PathBuf::new()).await?;
                    crate::attachdlg::with_debug_server(
                        launch,
                        server,
                        Some(crate::javadebug::java_project_name(&root)),
                    )
                }
            } else {
                launch
            };
            let mut launch = launch;
            crate::python::apply_debugger_settings(
                &mut launch,
                &crate::backend::effective_settings(&host, &w).debugger,
            );
            ops::debug::debug_replace_breakpoints(&host, &w, files).await?;
            let adapter = launch.adapter.clone();
            match ops::debug::debug_start(&host, &w, launch).await {
                Ok(id) => Ok(Started::Session(id, None, None)),
                Err(e) => match missing_tool(&host, &w, &adapter).await {
                    Some(info) => Ok(Started::Missing(Box::new(info))),
                    None => Err(e),
                },
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|mut e| {
                let scope = std::fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope").ok();
                e.message.push_str(attach_hint(&e.message, scope.as_deref()));
                e
            });
            this.update(cx, |this, cx| this.started(result, None, cx)).ok();
        })
        .detach();
    }

    /// Debugs the configuration the Run picker shows.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.start_with(None, cx)
    }

    /// Debugs `config` as the Debug action would, and tells `report` the session it started or why it did not.
    pub fn start_reporting(&mut self, config: ide_run::RunConfig, report: DebugReport, cx: &mut Context<Self>) {
        if self.starting || self.steps_running {
            return report(Err("A debug session is already starting".to_owned()), cx);
        }
        self.report = Some(report);
        self.start_with(Some(config), cx);
    }

    /// Debugs `config`, or the configuration the Run picker shows.
    pub fn start_with(&mut self, config: Option<ide_run::RunConfig>, cx: &mut Context<Self>) {
        self.start_checked(config, true, false, cx)
    }

    /// Debugs `config` whose before launch steps have just run; the session keeps them for a rerun.
    pub fn start_after_steps(
        &mut self,
        config: ide_run::RunConfig,
        rundir: Option<crate::runtypes::RunDir>,
        cx: &mut Context<Self>,
    ) {
        if self.starting {
            return;
        }
        self.pending_rundir = rundir;
        self.start_checked(Some(config), false, true, cx)
    }

    /// `check`: a native program that is still running is found first, since the build would rewrite its binary.
    fn start_checked(
        &mut self,
        config: Option<ide_run::RunConfig>,
        check: bool,
        steps_done: bool,
        cx: &mut Context<Self>,
    ) {
        if self.starting || (self.steps_running && !steps_done) {
            return;
        }
        if steps_done {
            self.steps_running = false;
        }
        let Some(workspace) = self.workspace.clone() else { return };
        self.message = None;
        self.missing = None;
        let Ok(Some((root, trusted, run))) = workspace.read_with(cx, |w, cx| {
            w.project().map(|p| (p.root.clone(), p.trusted, w.run_bar().read(cx).run().clone()))
        }) else {
            return;
        };
        if !trusted {
            return self.fail(RESTRICTED.into(), cx);
        }
        let Some(config) = config.or_else(|| run.read(cx).selected_config().cloned()) else {
            return self.fail("No run configuration selected.".into(), cx);
        };
        let config = crate::targets::with_project_cargo_options(config, &self.backend.host, &self.backend.window);
        let mut config = crate::swift::for_debug(config);
        // Rerun prepares it again: a Flutter session reruns on the device chosen then, not the one it ran on.
        let rerun = config.clone();
        crate::flutter::prepare(&mut config, run.read(cx).flutter_device());
        if !steps_done && !config.extras.before_launch.is_empty() {
            if config.kind != "xcode" && config.debug_adapter.is_none() && !crate::jvmagent::debuggable(&config) {
                return self.fail(
                    format!(
                        "\"{}\" has no debugger. Debugging is not supported yet for this kind of configuration.",
                        config.name
                    ),
                    cx,
                );
            }
            // A program that is still running would be rebuilt over: its session stops before the steps run.
            let stale: Vec<DebugSessionId> = self
                .sessions
                .iter()
                .filter(|s| s.config.as_ref().is_some_and(|c| c.id == config.id))
                .map(|s| s.id)
                .collect();
            for id in stale {
                self.stop_session(id, cx);
            }
            // The steps run first (a build, another configuration); the session starts when they succeed.
            // Until they end (or are dropped unfinished), another press does not run them again.
            self.steps_running = true;
            let (ended, end) = futures::channel::oneshot::channel::<bool>();
            cx.spawn(async move |this, cx| {
                end.await.ok();
                this.update(cx, |d, _| d.steps_running = false).ok();
            })
            .detach();
            let done = Box::new(move |_: &mut crate::run::Run, ok: bool, _: &mut Context<crate::run::Run>| {
                ended.send(ok).ok();
            });
            return run.update(cx, |r, cx| r.debug_after_steps(rerun, done, cx));
        }
        let asks_first = check
            && config.kind != "xcode"
            && matches!(config.debug_adapter.as_deref(), Some("codelldb" | "lldb-dap" | "gdb"));
        if let Some(device) = self.device.take() {
            crate::run::devices::on_device(&mut config, &device, true);
        } else if let Some(chosen) = run.read(cx).chosen_device(&config).filter(|_| !asks_first) {
            return self.start_on_device(rerun, chosen, run, cx);
        }
        if config.kind == "xcode" {
            return self.start_xcode(config, root, run, cx);
        }
        if crate::dotnettests::is_test_run(&config) && config.debug_adapter.as_deref() == Some("netcoredbg") {
            return self.start_dotnet_tests(config, root, run, cx);
        }
        if crate::godebugtarget::target_of(&config).is_some() {
            return self.start_go_target(config, root, run, cx);
        }
        if config.debug_adapter.is_none() && crate::jvmagent::debuggable(&config) {
            return self.start_agent(config, root, run, cx);
        }
        if asks_first {
            return self.check_running(config, &root, cx);
        }
        let files = self.breakpoints.read(cx).for_host();
        self.show(cx);
        self.starting = true;
        // A program that is still running would be rebuilt over: its session stops first.
        let stale: Vec<DebugSessionId> = self
            .sessions
            .iter()
            .filter(|s| s.config.as_ref().is_some_and(|c| c.id == config.id))
            .map(|s| s.id)
            .collect();
        let launched = rerun;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            stop_and_wait(&host, &w, &stale).await?;
            let mut config = crate::python::with_project_interpreter(&host, &w, config).await;
            if config.extras.env_files.iter().any(|f| !f.trim().is_empty()) {
                let mut env = ops::run::run_env_files(&host, &w, config.clone()).await?;
                env.extend(std::mem::take(&mut config.env));
                config.env = env;
            }
            if crate::run::is_local_dotnet(&config) && config.debug_adapter.as_deref() == Some("netcoredbg") {
                config = ops::run::run_dotnet_resolve(&host, &w, config, true).await?;
            }
            let root = root.to_string_lossy();
            let jvm = crate::javarun::needs_resolve(&config)
                && config.debug_adapter.as_deref().is_none_or(crate::javadebug::is_jvm_adapter);
            let mut module = None;
            let mut launch = if jvm {
                match crate::javadebug::java_launch(
                    &host,
                    &w,
                    Path::new(root.as_ref()),
                    config.clone(),
                    crate::javadebug::has_kotlin_breakpoint(&files),
                )
                .await
                {
                    Ok((launch, m)) => {
                        module = Some(m);
                        launch
                    }
                    Err(e) if e.message.contains("java-debug") => {
                        return Ok(match missing_tool(&host, &w, "java-debug").await {
                            Some(info) => Started::Missing(Box::new(info)),
                            None => return Err(e),
                        });
                    }
                    Err(e) => return Err(e),
                }
            } else {
                launch::launch_config(&config, &root).map_err(IdeError::unavailable)?
            };
            // CodeLLDB is what a detected configuration names; the host picks lldb-dap for its own adapter.
            let mut codelldb_missing = None;
            if launch.adapter == "codelldb" {
                codelldb_missing = missing_tool(&host, &w, "codelldb").await;
                if codelldb_missing.is_some() {
                    config.debug_adapter = Some("lldb-dap".into());
                    launch = launch::launch_config(&config, &root).map_err(IdeError::unavailable)?;
                }
            }
            if matches!(config.kind.as_str(), "cargo" | "rustc")
                && crate::backend::effective_settings(&host, &w).languages.rust.debug_raw_view
            {
                launch::raw_rust_values(&mut launch);
            }
            crate::python::apply_debugger_settings(
                &mut launch,
                &crate::backend::effective_settings(&host, &w).debugger,
            );
            let adapter = launch.adapter.clone();
            // The session starts with exactly this window's list, even if a push is still on its way.
            ops::debug::debug_replace_breakpoints(&host, &w, files).await?;
            match ops::debug::debug_start(&host, &w, launch).await {
                Ok(id) => {
                    let rust = matches!(config.kind.as_str(), "cargo" | "rustc");
                    Ok(Started::Session(id, module, codelldb_missing.filter(|_| rust).map(Box::new)))
                }
                Err(e) => {
                    let tool = match codelldb_missing {
                        Some(info) => e.message.starts_with(ide_dap::native::NO_NATIVE_DEBUGGER).then_some(info),
                        None => match crate::python::missing_debugpy(&host, &w, &e.message).await {
                            Some(info) => Some(info),
                            None => missing_tool(&host, &w, &adapter).await,
                        },
                    };
                    tool.map_or(Err(e), |info| Ok(Started::Missing(Box::new(info))))
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.started(result, Some(launched), cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// Gets the device ready and then starts the session of `config`, whose steps have run.
    fn start_on_device(
        &mut self,
        config: ide_run::RunConfig,
        chosen: crate::run::devices::Chosen,
        run: Entity<crate::run::Run>,
        cx: &mut Context<Self>,
    ) {
        self.starting = true;
        let task = run.update(cx, |r, cx| r.prepare_device(chosen, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.starting = false;
                match result {
                    Ok(device) => {
                        this.device = Some(device);
                        this.start_checked(Some(config), false, true, cx);
                        this.device = None;
                    }
                    Err(e) => this.fail(crate::run::devices::prepare_failed(&config.name, &e), cx),
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Asks to stop the processes of the binary `config` builds or starts, then debugs it. lldb-dap can hang when
    /// the build rewrites a binary that is still running (#32).
    fn check_running(&mut self, config: ide_run::RunConfig, root: &Path, cx: &mut Context<Self>) {
        let Ok(launch) = launch::launch_config(&config, &root.to_string_lossy()) else {
            return self.start_checked(Some(config), false, false, cx);
        };
        // Starting until the look ends: Debug pressed again meanwhile asks nothing twice.
        self.starting = true;
        // A program one of the IDE's own sessions debugs is not asked about: a session of the same configuration is
        // replaced (and stopped) anyway, and one of another configuration keeps running.
        let found = self.backend.call(cx, move |host, _| async move {
            let ours = host.debugger.debuggee_pids();
            let found = ide_dap::rebuild::running_debuggees(&launch).await?;
            Ok(found.into_iter().filter(|d| !ours.contains(&d.pid)).collect::<Vec<_>>())
        });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| match found {
                Ok(list) if !list.is_empty() => {
                    this.starting = false;
                    this.ask_stop_running(config, list, cx)
                }
                Ok(_) => {
                    this.starting = false;
                    this.start_checked(Some(config), false, false, cx)
                }
                Err(e) => {
                    tracing::debug!("cannot look for a running debuggee: {}", e.message);
                    this.starting = false;
                    this.start_checked(Some(config), false, false, cx)
                }
            })
            .ok();
        })
        .detach();
    }

    fn ask_stop_running(
        &mut self,
        config: ide_run::RunConfig,
        running: Vec<ide_dap::rebuild::RunningDebuggee>,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.clone() else { return };
        let (Some(handle), Ok(overlay)) =
            (Workspace::window_of(&workspace, cx), workspace.read_with(cx, |w, _| w.overlay().clone()))
        else {
            return;
        };
        let file = |d: &ide_dap::rebuild::RunningDebuggee| {
            d.exe.file_name().map_or_else(|| d.exe.display().to_string(), |n| n.to_string_lossy().into_owned())
        };
        let pids: Vec<String> = running.iter().map(|d| d.pid.to_string()).collect();
        let prompt = crate::prompt::Prompt {
            title: crate::locale::message("\"{name}\" is running", "name", &file(&running[0])),
            body: crate::locale::messages(
                "Debugging builds {exe} again while it runs (process {pids}). Stop it and debug?",
                &[("exe", &running[0].exe.display().to_string()), ("pids", &pids.join(", "))],
            ),
            input: None,
            choices: vec![
                crate::prompt::Choice::new("Stop and Debug", {
                    let debugger = cx.entity();
                    move |_, _, cx| debugger.update(cx, |d, cx| d.stop_then_start(config, running, cx))
                })
                .primary(),
                crate::prompt::Choice::cancel(),
            ],
        };
        cx.spawn(async move |_, cx| {
            handle.update(cx, |_, window, cx| overlay.update(cx, |o, cx| o.ask(prompt, window, cx))).ok();
        })
        .detach();
    }

    fn stop_then_start(
        &mut self,
        config: ide_run::RunConfig,
        running: Vec<ide_dap::rebuild::RunningDebuggee>,
        cx: &mut Context<Self>,
    ) {
        if self.starting {
            return;
        }
        self.starting = true;
        let stopped = self.backend.call(cx, move |_, _| async move {
            let pids = ide_dap::rebuild::recheck(running).await?;
            ide_dap::rebuild::stop_debuggees(pids, std::time::Duration::from_secs(3)).await
        });
        cx.spawn(async move |this, cx| {
            let stopped = stopped.await;
            this.update(cx, |this, cx| {
                this.starting = false;
                match stopped {
                    Ok(()) => this.start_checked(Some(config), false, false, cx),
                    Err(e) => this.fail(format!("Cannot debug: {}", e.message), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// `config`: what Rerun starts again; an attach has none.
    fn started(&mut self, result: IdeResult<Started>, config: Option<ide_run::RunConfig>, cx: &mut Context<Self>) {
        match result {
            Ok(Started::Session(id, module, codelldb)) => {
                self.starting = false;
                if let Some(report) = self.report.take() {
                    report(Ok(Some(id)), cx);
                }
                if let Some(info) = codelldb {
                    self.missing = Some(Missing::lldb_dap_instead(&info));
                }
                let rundir = self.pending_rundir.take();
                if self.ended.contains(&id) {
                    // A program that exits at once ends its session before the start is reported;
                    // Rerun still needs its configuration.
                    if let Some(finished) = self.finished.as_mut().filter(|_| self.ended.last() == Some(&id)) {
                        finished.config = config;
                    }
                    return cx.notify();
                }
                let session = self.session_mut(id);
                session.config = config;
                session.module = module;
                session.rundir = rundir;
                self.activate(Some(id));
                self.finished = None;
                cx.notify();
            }
            Ok(Started::Missing(info)) => {
                self.starting = false;
                self.pending_rundir = None;
                if let Some(report) = self.report.take() {
                    report(Err(format!("{} is not installed", info.display_name)), cx);
                }
                self.prune(cx);
                let mut missing = Missing::of(&info);
                if missing.tool == "js-debug"
                    && missing.can_install
                    && let Some(config) = config
                    && let Ok(project) = self.backend.host.project(&self.backend.window)
                {
                    missing.retry = Some(Rc::new((project.root.clone(), config)));
                    missing.note = "Install the debugger to retry this configuration.".into();
                }
                self.missing = Some(missing);
                cx.notify();
            }
            Err(e) => {
                self.starting = false;
                self.pending_rundir = None;
                self.prune(cx);
                self.fail(format!("Cannot debug: {}", e.message), cx)
            }
        }
    }

    /// Debugs a Maven or Gradle run: the build tool starts the JVM with a waiting agent, and the debugger attaches to
    /// each port the output announces.
    fn start_agent(&mut self, config: ide_run::RunConfig, root: PathBuf, run: Entity<Run>, cx: &mut Context<Self>) {
        self.show(cx);
        self.starting = true;
        let stale: Vec<DebugSessionId> = self
            .sessions
            .iter()
            .filter(|s| s.config.as_ref().is_some_and(|c| c.id == config.id))
            .map(|s| s.id)
            .collect();
        let prepared = config.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            stop_and_wait(&host, &w, &stale).await?;
            let pinned = match crate::jvmagent::needs_pinned_port(&prepared) {
                true => Some(ops::debug::debug_free_port(&host, &w).await?),
                false => None,
            };
            let script = match crate::jvmagent::needs_script(&prepared) {
                true => Some(
                    ops::run::run_gradle_init_script(
                        crate::jvmagent::GRADLE_SCRIPT_NAME.into(),
                        crate::jvmagent::gradle_script(),
                    )
                    .await?,
                ),
                false => None,
            };
            let launch = crate::jvmagent::launch(&prepared, pinned, script.as_deref())
                .ok_or_else(|| IdeError::unavailable(format!("\"{}\" starts no JVM to debug.", prepared.name)))?;
            Ok((launch, pinned))
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let (launch, pinned) = match task.await {
                Ok(prepared) => prepared,
                Err(e) => {
                    this.update(cx, |this, cx| this.started(Err(e), Some(config.clone()), cx)).ok();
                    return;
                }
            };
            let (tx, mut ports) = futures::channel::mpsc::unbounded();
            let Ok(mut stop) = this.update(cx, |_, cx| run.update(cx, |r, cx| r.start_watched(launch, tx, pinned, cx)))
            else {
                return;
            };
            let mut seen = Vec::new();
            while let Some(port) = ports.next().await {
                if !seen.contains(&port) {
                    seen.push(port);
                    this.update(cx, |this, cx| this.attach_jvm(config.clone(), root.clone(), port, stop.take(), cx))
                        .ok();
                }
            }
            if seen.is_empty() {
                let none = IdeError::unavailable("the run ended without starting a JVM that waits for a debugger");
                this.update(cx, |this, cx| this.started(Err(none), Some(config.clone()), cx)).ok();
            }
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn attach_android(
        &mut self,
        config: ide_run::RunConfig,
        root: PathBuf,
        port: u16,
        stop: crate::run::StopAndroidRun,
        cx: &mut Context<Self>,
    ) {
        if self.starting {
            return stop(cx);
        }
        self.starting = true;
        self.message = None;
        self.missing = None;
        self.attach_jvm(config, root, port, Some(stop), cx);
    }

    fn attach_jvm(
        &mut self,
        config: ide_run::RunConfig,
        root: PathBuf,
        port: u16,
        stop_android_run: Option<crate::run::StopAndroidRun>,
        cx: &mut Context<Self>,
    ) {
        let files = self.breakpoints.read(cx).for_host();
        let kotlin_breakpoint = crate::javadebug::has_kotlin_breakpoint(&files);
        // Attaching to an already running app does not give Rerun permission to reinstall it.
        let launched = (config.id != "android:attach").then(|| config.clone());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let (launch, module) =
                match crate::javadebug::attach_launch(&host, &w, &root, &config, port, kotlin_breakpoint).await {
                    Ok(attach) => attach,
                    Err(e) if e.message.contains("java-debug") => {
                        return Ok(match missing_tool(&host, &w, "java-debug").await {
                            Some(info) => Started::Missing(Box::new(info)),
                            None => return Err(e),
                        });
                    }
                    Err(e) => return Err(e),
                };
            let mut launch = launch;
            crate::python::apply_debugger_settings(
                &mut launch,
                &crate::backend::effective_settings(&host, &w).debugger,
            );
            ops::debug::debug_replace_breakpoints(&host, &w, files).await?;
            Ok(Started::Session(
                ops::debug::debug_start(&host, &w, launch).await?,
                Some(Module { dir: module, ..Default::default() }),
                None,
            ))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(stop) = stop_android_run {
                    match &result {
                        Ok(Started::Session(id, ..)) if !this.ended.contains(id) => {
                            this.session_mut(*id).stop_run = Some(stop);
                        }
                        _ => stop(cx),
                    }
                }
                this.started(result, launched, cx);
            })
            .ok();
        })
        .detach();
    }

    /// A start that failed can leave the sessions its events announced: keep only what the host still has.
    fn prune(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, w| async move { ops::debug::debug_sessions(&host, &w) });
        cx.spawn(async move |this, cx| {
            let Ok(live) = task.await else { return };
            this.update(cx, |this, cx| {
                this.sessions.retain(|s| live.iter().any(|l| l.id == s.id));
                if this.active.is_none_or(|a| !this.sessions.iter().any(|s| s.id == a)) {
                    this.active = this.sessions.first().map(|s| s.id);
                }
                let alive = this.is_live();
                this.breakpoints.update(cx, |b, cx| b.set_live(alive, cx));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Installs the debugger the last start missed; this is the only place that downloads anything.
    pub fn install_missing(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.missing.as_mut().filter(|m| m.can_install && !m.installing) else { return };
        let request = ide_core::RequestId::next();
        m.request = Some(request);
        m.installing = true;
        m.error = None;
        m.progress = Some("Starting\u{2026}".into());
        let name = m.tool.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<ide_tools::InstallEvent>();
        let task = self.backend.call(cx, move |host, w| async move {
            let channel = ops::Channel::new(move |e| {
                tx.unbounded_send(e).ok();
            });
            ops::tools::tools_install(&host, &w, name, request, channel).await.map(|_| ())
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(event) = rx.next().await {
                let text = match event {
                    ide_tools::InstallEvent::Line { text } => text,
                    ide_tools::InstallEvent::Progress { message, .. } => message,
                };
                this.update(cx, |this, cx| {
                    if let Some(m) = this.missing.as_mut().filter(|m| m.request == Some(request)) {
                        m.progress = Some(text);
                    }
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.install_done(request, result.map_err(|e| e.message), cx)).ok();
        })
        .detach();
        cx.notify();
    }

    fn install_done(&mut self, request: ide_core::RequestId, result: Result<(), String>, cx: &mut Context<Self>) {
        // The user may have selected another configuration during the install.
        let Some(missing) = self.missing.as_mut().filter(|m| m.request == Some(request)) else { return };
        match result {
            Ok(()) => {
                let retry = missing.retry.take();
                let tool = missing.tool.clone();
                self.missing = None;
                if let Some(retry) = retry
                    && self.backend.host.project_root(&self.backend.window).is_ok_and(|p| p == retry.0)
                {
                    // Before-launch tasks ran on the first attempt.
                    self.start_after_steps(retry.1.clone(), None, cx);
                } else {
                    self.tell(Level::Info, format!("{tool} installed. Press Debug to start."), cx);
                }
            }
            Err(e) => {
                missing.request = None;
                missing.installing = false;
                missing.error = Some(e);
            }
        }
        cx.notify();
    }

    /// An install of js-debug that offered `retry` ends with `result`, without downloading anything.
    #[cfg(any(test, feature = "test-support"))]
    pub fn finish_install_for_test(
        &mut self,
        retry: (PathBuf, ide_run::RunConfig),
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        let request = ide_core::RequestId::next();
        self.missing = Some(Missing {
            tool: "js-debug".into(),
            title: String::new(),
            note: String::new(),
            can_install: true,
            installing: true,
            request: Some(request),
            retry: Some(Rc::new(retry)),
            progress: None,
            error: None,
        });
        self.install_done(request, result, cx);
    }
}

/// What to change when the system refused an attach: Yama's `ptrace_scope` on Linux (`scope`: the file's text),
/// Developer Mode on macOS.
fn attach_hint(message: &str, scope: Option<&str>) -> &'static str {
    let m = message.to_lowercase();
    if !["not permitted", "ptrace", "permission", "denied"].iter().any(|w| m.contains(w)) {
        return "";
    }
    if cfg!(target_os = "macos") {
        return " Enable Developer Mode for debugging: sudo DevToolsSecurity -enable.";
    }
    match scope.map(str::trim) {
        Some(s) if s != "0" => {
            " The kernel allows tracing only child processes (/proc/sys/kernel/yama/ptrace_scope is not 0): \
             run sudo sysctl kernel.yama.ptrace_scope=0, or debug the program from the IDE."
        }
        _ => " The process may belong to another user.",
    }
}

/// The adapters the host can install; `lldb-dap` and the like come with the system.
async fn missing_tool(host: &ide_host::Host, window: &str, name: &str) -> Option<ide_tools::ToolInfo> {
    if !matches!(name, "codelldb" | "debugpy" | "js-debug" | "delve" | "java-debug") {
        return None;
    }
    let list = ops::tools::tools_list(host, window).await.ok()?;
    list.into_iter().find(|t| t.name == name && t.status == ide_tools::ToolStatus::Missing)
}

impl Missing {
    /// A Rust program debugged with lldb-dap because CodeLLDB is not installed: it works, but evaluates C.
    fn lldb_dap_instead(info: &ide_tools::ToolInfo) -> Self {
        Self {
            title: crate::locale::message(
                "Debugging with lldb-dap: {tool} is not installed",
                "tool",
                &info.display_name,
            ),
            note: "lldb-dap evaluates breakpoint conditions and watches as C, so Rust expressions such as \
                   `v.len()` are refused. Install it to use Rust expressions from the next session."
                .into(),
            ..Self::of(info)
        }
    }

    fn of(info: &ide_tools::ToolInfo) -> Self {
        let how = match (info.can_install, &info.unavailable_reason, &info.install_hint) {
            (true, ..) => crate::locale::text("It can be installed from here.").to_string(),
            (false, reason, hint) => [reason.clone(), hint.as_ref().map(|h| format!("To get it: {h}"))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" "),
        };
        Self {
            tool: info.name.clone(),
            title: crate::locale::message("{tool} is not installed", "tool", &info.display_name),
            note: how,
            can_install: info.can_install,
            installing: false,
            request: None,
            retry: None,
            progress: None,
            error: None,
        }
    }
}

// --- the editor's gutter -------------------------------------------------------------------------

/// Handlers of the debug actions on the workspace root, each present only while it can run (so the
/// menu greys the rest). They run later, outside the workspace's own update, because the debugger
/// reads the workspace.
pub fn attach(mut root: Div, ws: &Workspace, cx: &Context<Workspace>) -> Div {
    let debugger = ws.debugger().clone();
    let (stopped, movable, live, rerunnable, can_stop) = {
        let d = debugger.read(cx);
        (d.is_stopped(), d.can_move(), d.is_live(), d.can_rerun(), d.can_stop())
    };
    let (can_run, ..) = ws.run_state(cx);
    let editor = ws.active_editor(cx).is_some();
    macro_rules! on {
        ($cond:expr, $action:ty, $call:expr) => {
            if $cond {
                let debugger = debugger.clone();
                root = root.on_action(cx.listener(move |_, _: &$action, window, cx| {
                    let debugger = debugger.clone();
                    window.defer(cx, move |_, cx| debugger.update(cx, $call));
                }));
            }
        };
    }
    on!(editor, ToggleBreakpoint, |d, cx| d.toggle_at_cursor(cx));
    on!(editor, ToggleFieldWatchpoint, |d, cx| d.toggle_field_watchpoint(cx));
    let swift = ws.active_editor(cx).is_some_and(|v| v.read(cx).language.as_str() == "swift");
    on!(swift, ToggleMethodBreakpoint, |d, cx| d.toggle_method_breakpoint(cx));
    if ws.project().is_some() {
        let debugger = debugger.clone();
        root = root.on_action(cx.listener(move |_, _: &AttachToProcess, window, cx| {
            let debugger = debugger.clone();
            window.defer(cx, move |window, cx| {
                crate::attachdlg::open(debugger, window, cx);
            });
        }));
    }
    on!(can_run, StartDebug, |d, cx| d.start(cx));
    on!(movable, StepOver, |d, cx| d.step(StepKind::Over, cx));
    on!(movable, StepInto, |d, cx| d.step(StepKind::Into, cx));
    on!(movable, StepOut, |d, cx| d.step(StepKind::Out, cx));
    on!(movable, Resume, |d, cx| d.resume(cx));
    on!(live && !stopped, PauseDebug, |d, cx| d.pause(cx));
    on!(can_stop, StopDebug, |d, cx| d.stop(cx));
    on!(movable && editor, RunToCursor, |d, cx| d.run_to_cursor(cx));
    on!(movable && editor, SetNextStatement, |d, cx| d.set_next_statement(cx));
    on!(live, ReloadChangedClasses, |d, cx| d.reload_changed_classes(cx));
    on!(rerunnable, RerunDebug, |d, cx| d.rerun(cx));
    root = root.on_action(cx.listener({
        let debugger = debugger.clone();
        move |_, _: &ViewBreakpoints, window, cx| {
            let debugger = debugger.clone();
            window.defer(cx, move |window, cx| open_breakpoints(debugger, window, cx));
        }
    }));
    if stopped {
        let debugger = debugger.clone();
        root = root.on_action(cx.listener(move |_, _: &EvaluateDialog, window, cx| {
            let debugger = debugger.clone();
            window.defer(cx, move |window, cx| open_evaluate(debugger, None, window, cx));
        }));
    }
    if stopped && editor {
        let debugger = debugger.clone();
        root = root.on_action(cx.listener(move |_, _: &AddInlineWatch, window, cx| {
            let debugger = debugger.clone();
            window.defer(cx, move |window, cx| inline::add(debugger, window, cx));
        }));
    }
    on!(stopped, ShowExecutionPoint, |d, cx| d.show_execution_point(cx));
    root
}

/// The notification of a reload (`hotSwapMessage`, IDEA's wording).
/// What a successful build does to the running Java debug sessions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotSwapAfter {
    Reload,
    Ask,
}

/// `capable`: a running session can reload classes.
pub fn hot_swap_after(policy: ide_core::workflow_settings::HotSwapPolicy, capable: bool) -> Option<HotSwapAfter> {
    use ide_core::workflow_settings::HotSwapPolicy as P;
    match policy {
        _ if !capable => None,
        P::Always => Some(HotSwapAfter::Reload),
        P::Ask => Some(HotSwapAfter::Ask),
        P::Never => None,
    }
}

/// What plugins hear of the reload in one session; nothing when it had nothing to reload.
fn redefined(
    session: DebugSessionId,
    config: Option<&String>,
    result: &IdeResult<ide_dap::HotSwapResult>,
) -> Option<ide_plugin::JavaClassesRedefined> {
    let (classes, error) = match result {
        Ok(r) => (r.changed_classes.clone(), r.error_message.clone()),
        Err(e) => (Vec::new(), Some(e.message.clone())),
    };
    let session = session.0.to_string();
    (!classes.is_empty() || error.is_some()).then(|| ide_plugin::JavaClassesRedefined {
        session,
        config: config.cloned(),
        classes,
        error,
    })
}

fn hot_swap_message(changed: usize, errors: &[String]) -> (Level, String) {
    // java-debug reports this after redefineClasses succeeded.
    let obsolete = |e: &String| e.trim() == "JVM contains obsolete methods";
    if errors.iter().any(|e| !obsolete(e)) {
        return (Level::Error, format!("Hot Swap failed: {}", errors.join("\n")));
    }
    if !errors.is_empty() {
        return (
            Level::Warning,
            "Classes reloaded. Active frames keep running the old code until they return. New calls use the reloaded code."
                .into(),
        );
    }
    match changed {
        0 => (Level::Info, "Loaded classes are up to date. Nothing to reload.".into()),
        1 => (Level::Info, "1 class reloaded".into()),
        n => (Level::Info, format!("{n} classes reloaded")),
    }
}

/// Cmd-Shift-F8: the breakpoints by type and the exception filters of the live sessions.
pub fn open_breakpoints(debugger: Entity<Debugger>, window: &mut Window, cx: &mut App) {
    let (backend, breakpoints, intel) = {
        let d = debugger.read(cx);
        (d.backend.clone(), d.breakpoints.clone(), d.intel.clone())
    };
    let owner = debugger.clone();
    let body = cx.new(|cx| {
        BreakpointsDialog::new(
            owner,
            backend,
            breakpoints.clone(),
            intel,
            move |path, line, window, cx| {
                window.close_dialog(cx);
                let breakpoints = breakpoints.clone();
                window.defer(cx, move |window, cx| edit_breakpoint(breakpoints, path, line, window, cx));
            },
            window,
            cx,
        )
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let field = body.clone();
        // Enter in the function field adds the breakpoint; it does not close the dialog.
        let on_ok = move |_: &ClickEvent, window: &mut Window, cx: &mut App| !field.read(cx).typing(window, cx);
        dialog.title("Breakpoints").w(px(560.)).on_ok(on_ok).child(body.clone())
    });
}

/// Alt-F8: an expression field with history and completion, and the result as a tree. It opens with `seed`, else with
/// the expression of the selected variable or watch when the Debug window has the focus.
pub fn open_evaluate(debugger: Entity<Debugger>, seed: Option<String>, window: &mut Window, cx: &mut App) {
    let seed = seed.or_else(|| {
        let d = debugger.read(cx);
        d.panel_focus.as_ref().filter(|f| f.contains_focused(window, cx))?;
        let watch = d.selected_watch.map(DbgMenu::Watch);
        d.menu_expression(&watch.or_else(|| d.selected_var.clone().map(DbgMenu::Variable))?)
    });
    debugger.update(cx, |d, _| d.eval = None);
    let field = cx.new(|cx| ExprField::new("Expression", false, false, debugger.clone(), window, cx));
    if let Some(seed) = seed {
        field.update(cx, |f, cx| f.set_text(&seed, window, cx));
    }
    let target = debugger.clone();
    cx.subscribe(&field, move |_, event: &ExprEvent, cx| {
        if let ExprEvent::Submit(text) = event {
            target.update(cx, |d, cx| d.evaluate_tree(text.clone(), cx));
        }
    })
    .detach();
    let focus = field.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let theme = cx.theme().clone();
        let rows = debugger.read(cx).eval_rows().into_iter().enumerate().map(
            |(i, (path, depth, name, value, expandable, open))| {
                let debugger = debugger.clone();
                div()
                    .id(("eval-row", i))
                    .pl(px(8. + 12. * depth as f32))
                    .flex()
                    .flex_row()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .child(div().w(px(10.)).child(if !expandable {
                        ""
                    } else if open {
                        "\u{25be}"
                    } else {
                        "\u{25b8}"
                    }))
                    .child(div().child(name))
                    .child(div().flex_1().text_color(theme.muted_foreground).child(value))
                    .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.toggle_eval(path.clone(), cx)))
            },
        );
        dialog.title("Evaluate").w(px(560.)).on_ok(|_, _, _| false).child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(field.clone())
                .child(div().id("eval-tree").min_h(px(120.)).max_h(px(320.)).overflow_y_scroll().children(rows)),
        )
    });
    window.defer(cx, move |window, cx| focus.update(cx, |f, cx| f.input().update(cx, |s, cx| s.focus(window, cx))));
}

/// Breakpoint dots and the band of the line the session stands at, for one file.
struct Gutter {
    path: PathBuf,
    breakpoints: Entity<Breakpoints>,
    bookmarks: Entity<crate::bookmarks::Bookmarks>,
    has_bookmarks: std::cell::Cell<bool>,
    debugger: Entity<Debugger>,
    marks: Rc<crate::decor::Marks>,
    /// The execution point has an arrow in the gutter, over a breakpoint there.
    arrow: bool,
}

/// The languages whose gutter shows the next statement's arrow, as CLion, RustRover and Rider do.
fn draws_arrow(language: &str) -> bool {
    matches!(language, "c" | "cpp" | "objective-c" | "objective-cpp" | "rust" | "csharp" | "fsharp" | "vb")
}

fn execution_point(line: usize, arrow: bool, slot: usize, look: &theme::Palette) -> LineDecoration {
    let point = LineDecoration::new(line).with_background(look.debug_line);
    if !arrow {
        return point;
    }
    point.with_gutter_icon(crate::icons::GUTTER_NEXT_STATEMENT, look.wave_warning).with_slot(slot)
}

impl Gutter {
    /// The icons of the most crowded row: run and inheritance share one area, the breakpoint has its own slot.
    fn area_slots(&self) -> usize {
        self.marks.most_per_row().max(1)
    }
}

impl LineDecorationProvider for Gutter {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let theme = cx.theme();
        let breakpoints = self.breakpoints.read(cx);
        let live = breakpoints.is_live();
        let area = self.area_slots();
        let look = *theme::palette(cx);
        let stopped =
            self.debugger.read(cx).location().filter(|(path, _)| *path == self.path).map(|(_, line)| line as usize);
        let mut out: Vec<LineDecoration> = Vec::new();
        let mut taken: BTreeMap<usize, usize> = BTreeMap::new();
        let mut put = |out: &mut Vec<LineDecoration>, row: usize, icon: SharedString, color: Hsla| {
            let slot = taken.entry(row).or_default();
            out.push(LineDecoration::new(row).with_gutter_icon(icon, color).with_slot(*slot));
            *slot += 1;
        };
        self.marks.for_rows(rows.clone(), |m| {
            if let crate::decor::MarkKind::Plugin(mark) = &m.kind {
                let (icon, color) = mark.look(cx);
                return put(&mut out, m.row as usize, icon, color);
            }
            let (icon, color) = match m.kind {
                crate::decor::MarkKind::Feature { on: true, .. } => {
                    (crate::icons::GUTTER_CHECKBOX_ON, theme::palette(cx).fg_icon)
                }
                crate::decor::MarkKind::Feature { .. } => (crate::icons::GUTTER_CHECKBOX, theme::palette(cx).fg_icon),
                crate::decor::MarkKind::Color(color, _) => (crate::icons::GUTTER_COLOR, color),
                crate::decor::MarkKind::Run(_) => self.marks.run_look(m.row, cx),
                crate::decor::MarkKind::Implemented(_) => {
                    (crate::icons::GUTTER_IMPLEMENTED, theme::palette(cx).fg_icon)
                }
                crate::decor::MarkKind::Overrides(_) => (crate::icons::GUTTER_OVERRIDING, theme::palette(cx).fg_icon),
                crate::decor::MarkKind::Endpoint(_) => (crate::icons::GUTTER_ENDPOINT, theme::palette(cx).accent),
                crate::decor::MarkKind::Recursive => (crate::icons::GUTTER_RECURSIVE, theme::palette(cx).fg_icon),
                crate::decor::MarkKind::Command(_) => (crate::icons::GUTTER_RUN, theme::palette(cx).success),
                crate::decor::MarkKind::Plugin(_) => return,
                crate::decor::MarkKind::Stub { .. } => (crate::icons::GUTTER_STUB, theme::palette(cx).fg_icon),
            };
            put(&mut out, m.row as usize, icon.into(), color);
        });
        for bp in breakpoints.in_file(&self.path).iter().filter(|b| rows.contains(&(b.line as usize))) {
            let (icon, color) = match &bp.state {
                _ if !bp.enabled || breakpoints.is_muted() => {
                    (crate::icons::GUTTER_BP_DISABLED, theme.muted_foreground)
                }
                Some(Verified { ok: false, .. }) if live => (crate::icons::GUTTER_BP_INVALID, theme.warning),
                _ => (crate::icons::GUTTER_BREAKPOINT, theme.danger),
            };
            let mut decoration = LineDecoration::new(bp.line as usize).with_gutter_icon(icon, color).with_slot(area);
            if bp.enabled && !breakpoints.is_muted() && stopped != Some(bp.line as usize) {
                decoration = decoration.with_background(look.breakpoint_line);
            }
            out.push(decoration);
        }
        let marked = self.bookmarks.read(cx).lines_in(&self.path);
        self.has_bookmarks.set(!marked.is_empty());
        for line in marked.into_iter().filter(|l| rows.contains(&(*l as usize))) {
            out.push(
                LineDecoration::new(line as usize)
                    .with_gutter_icon(crate::icons::GUTTER_BOOKMARK, look.accent)
                    .with_slot(area + 1),
            );
        }
        if let Some(line) = stopped.filter(|line| rows.contains(line)) {
            out.push(execution_point(line, self.arrow, area, &look));
        }
        out
    }

    fn has_gutter_icons(&self) -> bool {
        true
    }

    fn gutter_icon_slots(&self) -> usize {
        self.area_slots() + 1 + usize::from(self.has_bookmarks.get())
    }
}

/// Paints breakpoints and the current-line band in `state`'s gutter.
#[allow(clippy::too_many_arguments)]
pub fn install_gutter(
    state: &mut EditorState,
    path: PathBuf,
    breakpoints: Entity<Breakpoints>,
    bookmarks: Entity<crate::bookmarks::Bookmarks>,
    debugger: Entity<Debugger>,
    marks: Rc<crate::decor::Marks>,
    language: &str,
    cx: &mut Context<EditorState>,
) {
    let arrow = draws_arrow(language);
    let provider =
        Rc::new(Gutter { path, breakpoints, bookmarks, has_bookmarks: Default::default(), debugger, marks, arrow });
    state.create_line_decorations_collection(provider, cx);
}

/// The popup of a gutter right click: condition, hit count, log message, description, enable and remove.
pub fn edit_breakpoint(breakpoints: Entity<Breakpoints>, path: PathBuf, line: u32, window: &mut Window, cx: &mut App) {
    if !breakpoints.read(cx).in_file(&path).iter().any(|b| b.line == line) {
        breakpoints.update(cx, |b, cx| b.toggle(&path, line, cx));
    }
    let Some(bp) = breakpoints.read(cx).in_file(&path).iter().find(|b| b.line == line).cloned() else { return };
    let field = |value: &Option<String>, placeholder: &'static str, window: &mut Window, cx: &mut App| {
        let value = value.clone().unwrap_or_default();
        cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
    };
    let condition = field(&bp.condition, "Condition, e.g. i == 3", window, cx);
    let hits = field(&bp.hit_condition, "Hit count, e.g. 5", window, cx);
    let log = field(&bp.log_message, "Log message instead of stopping", window, cx);
    let note = field(&bp.description, "Shown in the Breakpoints dialog", window, cx);
    window.open_dialog(cx, move |dialog, _, cx| {
        let (save, toggle, remove) = (
            (breakpoints.clone(), path.clone(), [condition.clone(), hits.clone(), log.clone(), note.clone()]),
            (breakpoints.clone(), path.clone()),
            (breakpoints.clone(), path.clone()),
        );
        let row = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(90.)).text_color(cx.theme().muted_foreground).child(label))
                .child(div().flex_1().child(Input::new(input)))
        };
        dialog
            .title(format!("Breakpoint at line {}", line + 1))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(row("Condition", &condition))
                    .child(row("Hit count", &hits))
                    .child(row("Log message", &log))
                    .child(row("Description", &note)),
            )
            .footer(
                DialogFooter::new()
                    .child(Button::new("bp-remove").label("Remove").on_click(move |_, window, cx| {
                        remove.0.update(cx, |b, cx| b.remove(&remove.1, line, cx));
                        window.close_dialog(cx);
                    }))
                    .child(Button::new("bp-toggle").label(if bp.enabled { "Disable" } else { "Enable" }).on_click(
                        move |_, window, cx| {
                            toggle.0.update(cx, |b, cx| b.update(&toggle.1, line, |bp| bp.enabled = !bp.enabled, cx));
                            window.close_dialog(cx);
                        },
                    ))
                    .child(Button::new("bp-save").primary().label("Save").on_click(move |_, window, cx| {
                        let [c, h, l, d] = save.2.each_ref().map(|s| {
                            Some(s.read(cx).value().to_string()).map(|t| t.trim().to_owned()).filter(|t| !t.is_empty())
                        });
                        save.0.update(cx, |b, cx| {
                            b.update(
                                &save.1,
                                line,
                                |bp| {
                                    bp.condition = c;
                                    bp.hit_condition = h;
                                    bp.log_message = l;
                                    bp.description = d;
                                },
                                cx,
                            )
                        });
                        window.close_dialog(cx);
                    })),
            )
    });
}

// --- the tool window -------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DebugTab {
    Threads,
    Goroutines,
    Coroutines,
    Console,
    Breakpoints,
    Memory,
    Heap,
    Snapshot,
    Streams,
    Dump,
    Disassembly,
}

pub struct DebugPanel {
    workspace: WeakEntity<Workspace>,
    debugger: Entity<Debugger>,
    breakpoints: Entity<Breakpoints>,
    eval: Entity<ExprField>,
    console_eval: Entity<ExprField>,
    /// The Memory tab's address field.
    memory_field: Entity<InputState>,
    /// The console line under the pointer and its logger classes that the project has.
    classes: (String, Vec<Link>),
    goroutine_query: Entity<InputState>,
    dump_query: Entity<InputState>,
    show_all: bool,
    threads_open: bool,
    editing: Option<(usize, Entity<InputState>)>,
    tab: DebugTab,
    console_scroll: ScrollHandle,
    console_len: usize,
    focus: FocusHandle,
    memory_filter: Entity<InputState>,
    snapshot_filter: Entity<InputState>,
    memory_scroll: UniformListScrollHandle,
    memory_focus: FocusHandle,
    dump_scroll: ScrollHandle,
    dump_focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl DebugPanel {
    /// Looks the logger classes of the console line under the pointer up, once while it stays there.
    fn hover_classes(&mut self, text: String, cx: &mut Context<Self>) {
        if self.classes.0 == text {
            return;
        }
        let found = crate::loggerlinks::find(&text, &crate::links::find_links(&text));
        self.classes = (text.clone(), Vec::new());
        if found.is_empty() {
            return;
        }
        let known = crate::loggerlinks::known(found, &self.debugger.read(cx).backend, cx);
        cx.spawn(async move |this, cx| {
            let known = known.await;
            this.update(cx, |this, cx| {
                if this.classes.0 == text && !known.is_empty() {
                    this.classes.1 = known;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn new(
        workspace: WeakEntity<Workspace>,
        debugger: Entity<Debugger>,
        breakpoints: Entity<Breakpoints>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        debugger.update(cx, |d, _| d.attach(workspace.clone()));
        let eval = cx.new(|cx| ExprField::new("Evaluate expression", false, true, debugger.clone(), window, cx));
        let console_eval = cx.new(|cx| {
            ExprField::new("Evaluate an expression, Enter to run", true, false, debugger.clone(), window, cx)
        });
        let memory_field =
            cx.new(|cx| InputState::new(window, cx).placeholder("Address or expression, such as 0x7ffd5a10 or bytes"));
        let goroutine_query = cx.new(|cx| InputState::new(window, cx).placeholder("Filter goroutines"));
        let dump_query = cx.new(|cx| InputState::new(window, cx).placeholder(crate::locale::text("Filter threads")));
        let memory_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter classes"));
        let snapshot_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter snapshot classes"));
        let subscriptions = vec![
            cx.subscribe(&snapshot_filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&memory_filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&dump_query, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.debugger.update(cx, |d, cx| d.set_dump_filter(text, cx));
                }
            }),
            cx.subscribe(&goroutine_query, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.debugger.update(cx, |d, cx| {
                        let user_only = d.goroutine_filter().1;
                        d.set_goroutine_filter(text, user_only, cx)
                    });
                }
            }),
            // The workspace decides which debug actions exist from the debugger's state.
            cx.observe(&debugger, |this, _, cx| {
                let workspace = this.workspace.clone();
                cx.spawn(async move |_, cx| {
                    workspace.update(cx, |_, cx| cx.notify()).ok();
                })
                .detach();
                cx.notify()
            }),
            cx.observe(&breakpoints, |_, _, cx| cx.notify()),
            cx.subscribe(&eval, |this, _, event: &ExprEvent, cx| match event {
                ExprEvent::Submit(text) => this.debugger.update(cx, |d, cx| d.evaluate_tree(text.clone(), cx)),
                ExprEvent::Watch(text) => this.debugger.update(cx, |d, cx| d.add_watch(text.clone(), cx)),
            }),
            cx.subscribe(&console_eval, |this, _, event: &ExprEvent, cx| {
                if let ExprEvent::Submit(text) = event {
                    this.debugger.update(cx, |d, cx| d.evaluate(text.clone(), cx));
                }
            }),
            cx.subscribe(&memory_field, |this, input, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let text = input.read(cx).value().to_string();
                    this.debugger.update(cx, |d, cx| d.show_memory_at(text, cx));
                }
            }),
        ];
        let focus = cx.focus_handle();
        debugger.update(cx, |d, _| d.panel_focus = Some(focus.clone()));
        Self {
            focus,
            workspace,
            debugger,
            breakpoints,
            eval,
            console_eval,
            memory_field,
            classes: Default::default(),
            goroutine_query,
            dump_query,
            show_all: false,
            threads_open: false,
            editing: None,
            tab: DebugTab::Threads,
            console_scroll: ScrollHandle::new(),
            console_len: 0,
            memory_filter,
            snapshot_filter,
            memory_scroll: UniformListScrollHandle::new(),
            memory_focus: cx.focus_handle(),
            dump_scroll: ScrollHandle::new(),
            dump_focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn tool(
        &self,
        id: &'static str,
        icon: &'static str,
        tip: impl Into<SharedString>,
        on: bool,
        pressed: bool,
        tint: Option<Hsla>,
        cx: &mut Context<Self>,
        f: impl Fn(&mut Debugger, &mut Context<Debugger>) + 'static,
    ) -> impl IntoElement {
        let p = *theme::palette(cx);
        let debugger = self.debugger.clone();
        div().debug_selector(move || id.into()).child(
            div()
                .id(id)
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .when(pressed, |d| d.bg(p.selected))
                .when(on, |d| {
                    d.cursor_pointer()
                        .hover(|d| d.bg(p.toolbar_hover))
                        .on_click(cx.listener(move |_, _, _, cx| debugger.update(cx, |d, cx| f(d, cx))))
                })
                .when(!on, |d| d.opacity(0.4))
                .tooltip(theme::tooltip(tip))
                .child(icons::icon_tinted(icon, px(16.), tint, cx)),
        )
    }

    /// The Goroutines tab's list: a filter field, Show user code only, and a row per goroutine (id, status, user
    /// frame, labels); a click shows that goroutine's frames.
    fn goroutines_pane(&self, selected: Option<i64>, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let d = self.debugger.read(cx);
        let rows = d.goroutine_rows();
        let (total, user_only) = (d.goroutines().len(), d.goroutine_filter().1);
        let debugger = self.debugger.clone();
        let user_box = Checkbox::new("dbg-goroutines-user").label("Show user code only").checked(user_only).on_click(
            move |_, _, cx| {
                debugger.update(cx, |d, cx| {
                    let query = d.goroutine_filter().0.to_owned();
                    d.set_goroutine_filter(query, !user_only, cx)
                })
            },
        );
        let icon = |status: &str| match status {
            "running" => "thread-running",
            "waiting" => "thread-suspended",
            s if goroutines::is_wait_reason(s) => "thread-suspended",
            _ => "thread-breakpoint",
        };
        let shown = rows.len();
        let list = rows.into_iter().map(|(g, status)| {
            let (debugger, id) = (self.debugger.clone(), g.id);
            div()
                .debug_selector(move || format!("dbg-goroutine-{id}"))
                .id(("dbg-goroutine", id as usize))
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .when(Some(id) == selected, |d| d.bg(theme.list_active))
                .hover(|s| s.bg(theme.list_hover))
                .child(icons::icon(icon(&status), px(16.), cx))
                .child(div().whitespace_nowrap().child(format!("Goroutine {id}")))
                .child(div().whitespace_nowrap().text_color(theme.muted_foreground).child(status))
                .child(div().flex_1().min_w_0().truncate().child(g.function))
                .when(!g.label.is_empty(), |d| {
                    d.child(div().whitespace_nowrap().text_color(theme.muted_foreground).child(g.label))
                })
                .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.select_thread(id, cx)))
        });
        let count =
            if shown == total { format!("{total} goroutines") } else { format!("{shown} of {total} goroutines") };
        self.pane("Goroutines", cx)
            .child(
                div()
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .debug_selector(|| "dbg-goroutines-filter".into())
                            .child(Input::new(&self.goroutine_query).small()),
                    )
                    .child(div().debug_selector(|| "dbg-goroutines-user".into()).child(user_box)),
            )
            .child(div().px_2().text_sm().text_color(theme.muted_foreground).child(count))
            .child(div().id("dbg-goroutines").flex_1().overflow_y_scroll().children(list))
    }

    fn pane(&self, title: &'static str, cx: &Context<Self>) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(cx.theme().border)
            .child(div().px_2().text_color(cx.theme().muted_foreground).text_sm().child(title))
    }

    /// The Memory tab: the address field, Previous/Next, and the page as address, hex and text columns.
    fn memory_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let d = self.debugger.read(cx);
        let view = &d.memory;
        let shown = view.address.is_some();
        let (prev, next) = (self.debugger.clone(), self.debugger.clone());
        let place = view.address.as_ref().map(|a| {
            let at = match view.offset {
                0 => a.clone(),
                o => format!("{a} {} {}", if o < 0 { "-" } else { "+" }, o.unsigned_abs()),
            };
            if view.label.is_empty() || view.label == *a { at } else { format!("{} at {at}", view.label) }
        });
        let rows = view.block.as_ref().map(crate::memview::rows).unwrap_or_default();
        let lines = rows.into_iter().enumerate().map(|(i, (address, hex, text))| {
            div()
                .debug_selector(move || format!("dbg-mem-row-{i}"))
                .px_2()
                .flex()
                .flex_row()
                .gap_4()
                .whitespace_nowrap()
                .child(div().text_color(theme.muted_foreground).child(address))
                .child(div().debug_selector(move || format!("dbg-mem-hex-{i}")).child(hex))
                .child(div().debug_selector(move || format!("dbg-mem-text-{i}")).child(text))
        });
        let hint = (!shown && view.error.is_none()).then(|| {
            div()
                .debug_selector(|| "dbg-mem-hint".into())
                .px_2()
                .text_color(theme.muted_foreground)
                .child("Type an address or an expression, or right-click a variable and choose Show in Memory View")
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .debug_selector(|| "dbg-mem-field".into())
                            .child(Input::new(&self.memory_field).small()),
                    )
                    .child(
                        div().debug_selector(|| "dbg-mem-prev".into()).child(
                            Button::new("dbg-mem-prev")
                                .ghost()
                                .small()
                                .label("Previous")
                                .disabled(!shown)
                                .on_click(move |_, _, cx| prev.update(cx, |d, cx| d.memory_page(-1, cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "dbg-mem-next".into()).child(
                            Button::new("dbg-mem-next")
                                .ghost()
                                .small()
                                .label("Next")
                                .disabled(!shown)
                                .on_click(move |_, _, cx| next.update(cx, |d, cx| d.memory_page(1, cx))),
                        ),
                    ),
            )
            .children(place.map(|p| {
                div().debug_selector(|| "dbg-mem-place".into()).px_2().text_color(theme.muted_foreground).child(p)
            }))
            .children(
                view.error
                    .clone()
                    .map(|e| div().debug_selector(|| "dbg-mem-error".into()).px_2().text_color(theme.danger).child(e)),
            )
            .children(hint)
            .child(
                div()
                    .id("dbg-mem")
                    .flex_1()
                    .overflow_y_scroll()
                    .font_family(theme.mono_font_family.clone())
                    .children(lines),
            )
            .into_any_element()
    }

    /// The Disassembly tab: the instructions around the selected frame's pc, the pc's row marked.
    fn disassembly_body(&self, stepping: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let d = self.debugger.read(cx);
        let stopped = d.is_stopped();
        let view = &d.disassembly;
        let pc_row = view.pc_row();
        let mut symbol: Option<&str> = None;
        let mut lines: Vec<AnyElement> = Vec::new();
        for (i, ins) in view.rows.iter().enumerate() {
            if let Some(s) = ins.symbol.as_deref().filter(|s| Some(*s) != symbol) {
                symbol = Some(s);
                lines.push(
                    div().px_2().pt_1().text_color(theme.muted_foreground).child(format!("{s}:")).into_any_element(),
                );
            }
            let at_pc = pc_row == Some(i);
            lines.push(
                div()
                    .debug_selector(move || format!("dbg-asm-row-{i}"))
                    .px_2()
                    .flex()
                    .flex_row()
                    .gap_4()
                    .whitespace_nowrap()
                    .when(at_pc, |d| d.bg(theme.list_active))
                    .child(
                        div()
                            .w(px(12.))
                            .text_color(theme.primary)
                            .when(at_pc, |d| d.debug_selector(|| "dbg-asm-pc".into()))
                            .child(if at_pc { "\u{25b6}" } else { "" }),
                    )
                    .child(div().text_color(theme.muted_foreground).child(ins.address.clone()))
                    .children(ins.bytes.clone().map(|b| div().text_color(theme.muted_foreground).child(b)))
                    .child(div().child(ins.instruction.clone()))
                    .into_any_element(),
            );
        }
        let (over, into) = (self.debugger.clone(), self.debugger.clone());
        let on = stopped && stepping;
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "dbg-asm-over".into()).child(
                            Button::new("dbg-asm-over")
                                .ghost()
                                .small()
                                .label("Step Over Instruction")
                                .disabled(!on)
                                .on_click(move |_, _, cx| {
                                    over.update(cx, |d, cx| d.step_instruction(StepKind::Over, cx))
                                }),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "dbg-asm-into".into()).child(
                            Button::new("dbg-asm-into")
                                .ghost()
                                .small()
                                .label("Step Into Instruction")
                                .disabled(!on)
                                .on_click(move |_, _, cx| {
                                    into.update(cx, |d, cx| d.step_instruction(StepKind::Into, cx))
                                }),
                        ),
                    ),
            )
            .children(view.error.clone().map(|e| div().px_2().text_color(theme.danger).child(e)))
            .when(!stopped, |d| {
                d.child(
                    div().px_2().text_color(theme.muted_foreground).child("Pause the program to see its instructions"),
                )
            })
            .child(
                div()
                    .id("dbg-asm")
                    .flex_1()
                    .overflow_y_scroll()
                    .font_family(theme.mono_font_family.clone())
                    .children(lines),
            )
            .into_any_element()
    }
}

fn short(path: &Path) -> String {
    path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned())
}

impl Render for DebugPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let (live, stopped, sessions, active, message, missing) = {
            let d = self.debugger.read(cx);
            (
                d.is_live(),
                d.is_stopped(),
                d.session_tabs(),
                d.active(),
                d.message().map(str::to_owned),
                d.missing().cloned(),
            )
        };
        let running = live && !stopped;
        let (can_rerun, can_stop) = {
            let d = self.debugger.read(cx);
            (d.can_rerun(), d.can_stop())
        };
        let movable = self.debugger.read(cx).can_move();
        let (frames, frame_index, threads, selected_thread, variables, watches, console, finished_name) = {
            let d = self.debugger.read(cx);
            let finished = d.finished().map(|f| format!("{} finished", f.name));
            (
                d.frame_list(),
                d.frame_index(),
                d.thread_states(),
                d.selected_thread(),
                d.current_rows(),
                d.watch_rows(),
                d.console(),
                finished,
            )
        };
        if console.len() != self.console_len {
            self.console_len = console.len();
            self.console_scroll.scroll_to_bottom();
        }
        let status = match (live, stopped) {
            (false, _) => {
                finished_name.unwrap_or_else(|| "No debug session. Press Debug in the title bar (shift-F9).".into())
            }
            (true, true) => self.debugger.read(cx).reason().unwrap_or_default(),
            (true, false) => "Running".into(),
        };
        if let Some(tab) = self.debugger.update(cx, |d, _| d.tab_request.take()) {
            self.tab = tab;
        }
        let (has_heap, has_dump) = {
            let d = self.debugger.read(cx);
            (live && d.has_heap(), d.dump().is_some())
        };
        let has_snapshot = self.debugger.read(cx).snapshots.visible();
        let has_streams = self.debugger.read(cx).streams.visible;
        if (self.tab == DebugTab::Heap && !has_heap)
            || (self.tab == DebugTab::Dump && !has_dump)
            || (self.tab == DebugTab::Snapshot && !has_snapshot)
            || (self.tab == DebugTab::Streams && !has_streams)
        {
            self.tab = DebugTab::Threads;
        }
        let heap_on = self.tab == DebugTab::Heap;
        if self.debugger.read(cx).heap().visible != heap_on {
            self.debugger.update(cx, |d, cx| d.set_heap_visible(heap_on, cx));
        }
        let go = self.debugger.read(cx).is_go();
        if self.tab == DebugTab::Goroutines {
            if go {
                self.debugger.update(cx, |d, cx| d.fetch_waits(cx));
            } else {
                self.tab = DebugTab::Threads;
            }
        }
        let kotlin = self.debugger.read(cx).is_kotlin();
        if self.tab == DebugTab::Coroutines && !kotlin {
            self.tab = DebugTab::Threads;
        }
        let p = *theme::palette(cx);
        let muted = self.breakpoints.read(cx).is_muted();
        let sep = || div().w(px(1.)).h(px(16.)).mx_1().bg(p.border_popup);
        let breakpoints = self.breakpoints.clone();
        let tab = |id: &'static str, label: &'static str, which: DebugTab| {
            div().debug_selector(move || id.into()).child(
                div()
                    .id(id)
                    .px_2()
                    .py_0p5()
                    .cursor_pointer()
                    .rounded(px(4.))
                    .when(self.tab == which, |d| d.bg(p.tab_selected))
                    .when(self.tab != which, |d| d.hover(|d| d.bg(p.tab_hover)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.tab = which;
                        this.debugger.update(cx, |d, cx| d.tab_shown(which, cx));
                        cx.notify();
                    })),
            )
        };
        let caps = self.debugger.read(cx).caps();
        let tabs = [
            Some(tab("dbg-tab-threads", "Threads & Variables", DebugTab::Threads)),
            go.then(|| tab("dbg-tab-goroutines", "Goroutines", DebugTab::Goroutines)),
            kotlin.then(|| tab("dbg-tab-coroutines", "Coroutines", DebugTab::Coroutines)),
            Some(tab("dbg-tab-console", "Console", DebugTab::Console)),
            (caps.read_memory || self.tab == DebugTab::Memory)
                .then(|| tab("dbg-tab-memory", "Memory", DebugTab::Memory)),
            (caps.disassemble || self.tab == DebugTab::Disassembly)
                .then(|| tab("dbg-tab-disassembly", "Disassembly", DebugTab::Disassembly)),
            (self.tab == DebugTab::Breakpoints).then(|| tab("dbg-tab-bps", "Breakpoints", DebugTab::Breakpoints)),
            has_heap.then(|| tab("dbg-tab-heap", "Heap", DebugTab::Heap)),
            has_dump.then(|| tab("dbg-tab-dump", "Thread Dump", DebugTab::Dump)),
            has_snapshot.then(|| tab("dbg-tab-snapshot", "Heap Snapshots", DebugTab::Snapshot)),
            has_streams.then(|| tab("dbg-tab-stream", "Stream Trace", DebugTab::Streams)),
        ];
        let menu = self.debugger.read(cx).menu.clone().map(|(at, which)| {
            let d = self.debugger.read(cx);
            let has_path =
                matches!(which, DbgMenu::Frame(i) if d.frame_list().get(i).is_some_and(|f| f.path.is_some()));
            let mut caps = d.caps();
            if let DbgMenu::Variable(path) = &which {
                caps.set_value &= d.variable_edit(path).is_some();
            }
            let mut rows = menu_rows(&which, stopped, has_path, &caps);
            if let DbgMenu::Variable(path) = &which {
                if d.type_source_of(path).is_some() {
                    rows.extend([Row::Sep, Row::item(TYPE_SOURCE, "Jump to Type Source")]);
                }
                if stopped && d.menu_expression(&which).is_some() {
                    rows.extend([
                        Row::Sep,
                        Row::item(EVALUATE, "Evaluate Expression\u{2026}"),
                        Row::item(ADD_WATCH, "Add to Watches"),
                        Row::item(ADD_INLINE, "Add as Inline Watch").when(d.location().is_some()),
                    ]);
                }
            }
            if let DbgMenu::Watch(at) = &which {
                let last = d.saved.watches.len().saturating_sub(1);
                rows = rows
                    .into_iter()
                    .map(|r| match &r {
                        Row::Item { id, .. } if *id == WATCH_UP => r.when(*at > 0),
                        Row::Item { id, .. } if *id == WATCH_DOWN => r.when(*at < last),
                        _ => r,
                    })
                    .collect();
            }
            rows.extend(d.mark_rows(&which).into_iter().flatten());
            if let DbgMenu::Variable(path) = &which
                && let Some(pinned) = d.is_pinned(path)
            {
                rows.extend([Row::Sep, Row::item(PIN, if pinned { "Unpin" } else { "Pin to Top" })]);
            }
            if matches!(which, DbgMenu::More | DbgMenu::Frame(_)) && caps.stream_trace {
                rows.push(Row::item(TRACE_CHAIN, "Trace Current Stream Chain…").when(d.can_trace()));
            }
            if matches!(which, DbgMenu::More)
                && d.active.is_some_and(|id| d.backend.host.debugger.supports_jvm_controls(id))
            {
                rows.push(Row::item(PICK_THREAD, "Freeze or Thaw Thread…"));
            }
            if matches!(which, DbgMenu::More)
                && let Some(raw) = d.rust_raw_view(cx)
            {
                rows.extend([Row::Sep, Row::item(RAW_VIEW, "Show Raw Rust Values").active(raw)]);
            }
            let dotnet = matches!(which, DbgMenu::More).then(|| d.dotnet_session()).flatten();
            if dotnet.is_some() {
                rows.extend([
                    Row::Sep,
                    Row::item(DOTNET_COUNTERS, "Show .NET Counters"),
                    Row::item(DOTNET_HEAP, "Capture .NET Heap Snapshot"),
                ]);
            }
            let workspace = d.workspace.clone();
            let (pick, close) = (self.debugger.clone(), self.debugger.clone());
            ctxpop::menu(
                "dbg-menu",
                at,
                &rows,
                move |id| {
                    let (debugger, workspace, dotnet) = (pick.clone(), workspace.clone(), dotnet.clone());
                    Box::new(move |_, window, cx| {
                        if let Some((session, name)) =
                            dotnet.as_ref().filter(|_| matches!(id, DOTNET_COUNTERS | DOTNET_HEAP))
                        {
                            debugger.update(cx, |d, cx| d.close_menu(cx));
                            let target = ide_profiler::dotnet_diag::DotnetTarget::Debug { session: *session };
                            let show = |w: &mut Workspace, cx: &mut Context<Workspace>| match id {
                                DOTNET_COUNTERS => crate::dotnetdiag::show_counters(w, target, name, cx),
                                _ => crate::dotnetdiag::capture_heap(w, target, name, window, cx),
                            };
                            workspace.as_ref().map(|w| w.update(cx, show));
                        } else if id == EVALUATE {
                            let menu = debugger.update(cx, |d, _| d.menu.take());
                            let seed = menu.and_then(|(_, m)| debugger.read(cx).menu_expression(&m));
                            open_evaluate(debugger.clone(), seed, window, cx);
                        } else if id == EDIT_INLINE {
                            let menu = debugger.update(cx, |d, _| d.menu.take());
                            inline::edit(&debugger, menu.map(|(_, m)| m), window, cx);
                        } else {
                            debugger.update(cx, |d, cx| d.menu_pick(id, cx));
                        }
                    })
                },
                move |_, cx| close.update(cx, |d, cx| d.close_menu(cx)),
                cx,
            )
            .into_any_element()
        });
        let about = {
            let d = self.debugger.read(cx);
            let of = |s: &Session| Some((s.id.0.to_string(), s.config.clone()?, s.exit.is_none()));
            d.current().and_then(of).map(|run| (run, d.backend.clone()))
        };
        let plugin_tools = about.map(|((id, config, live), backend)| {
            crate::plugins::ui::run_toolbar(id, &config, live, true, &backend, cx)
        });
        let plugin_tools = plugin_tools.unwrap_or_default();
        // Wraps in a narrow window: the sessions and their processes have no other place.
        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_0p5()
            .px_2()
            .py_0p5()
            .border_b_1()
            .border_color(theme.border)
            .child(self.tool(
                "dbg-rerun",
                "rerun",
                tip("Rerun", &RerunDebug, cx),
                can_rerun,
                false,
                None,
                cx,
                |d, cx| d.rerun(cx),
            ))
            .when(self.debugger.read(cx).current().is_some_and(|s| s.flutter_ready), |d| {
                d.child(self.tool("dbg-flutter-reload", "refresh", "Hot Reload", true, false, None, cx, |d, cx| {
                    d.flutter_restart(false, false, cx)
                }))
                .child(self.tool(
                    "dbg-flutter-restart",
                    "rerun",
                    "Hot Restart",
                    true,
                    false,
                    None,
                    cx,
                    |d, cx| d.flutter_restart(true, false, cx),
                ))
            })
            .child(self.tool(
                "dbg-stop",
                "stop",
                tip("Stop", &StopDebug, cx),
                can_stop,
                false,
                Some(p.danger),
                cx,
                |d, cx| d.stop(cx),
            ))
            .child(sep())
            .child(self.tool("dbg-resume", "resume", tip("Resume", &Resume, cx), movable, false, None, cx, |d, cx| {
                d.resume(cx)
            }))
            .child(self.tool("dbg-pause", "pause", "Pause", running, false, None, cx, |d, cx| d.pause(cx)))
            .child(self.tool(
                "dbg-over",
                "step-over",
                tip("Step Over", &StepOver, cx),
                movable,
                false,
                None,
                cx,
                |d, cx| d.step(StepKind::Over, cx),
            ))
            .child(self.tool(
                "dbg-into",
                "step-into",
                tip("Step Into", &StepInto, cx),
                movable,
                false,
                None,
                cx,
                |d, cx| d.step(StepKind::Into, cx),
            ))
            .child(self.tool(
                "dbg-out",
                "step-out",
                tip("Step Out", &StepOut, cx),
                movable,
                false,
                None,
                cx,
                |d, cx| d.step(StepKind::Out, cx),
            ))
            .child(sep())
            .child(self.tool(
                "dbg-view-bps",
                "view-breakpoints",
                tip("View Breakpoints", &ViewBreakpoints, cx),
                true,
                self.tab == DebugTab::Breakpoints,
                None,
                cx,
                |d, cx| d.show_tab(DebugTab::Breakpoints, cx),
            ))
            .child(self.tool(
                "dbg-mute",
                "mute-breakpoint",
                if muted { "Unmute Breakpoints" } else { "Mute Breakpoints" },
                true,
                muted,
                None,
                cx,
                move |_, cx| breakpoints.update(cx, |b, cx| b.set_muted(!b.is_muted(), cx)),
            ))
            .child(self.tool(
                "dbg-to",
                "run-to-cursor",
                tip("Run to Cursor", &RunToCursor, cx),
                stopped,
                false,
                None,
                cx,
                |d, cx| d.run_to_cursor(cx),
            ))
            .child(self.tool(
                "dbg-point",
                "show-execution-point",
                tip("Show Execution Point", &ShowExecutionPoint, cx),
                stopped,
                false,
                None,
                cx,
                |d, cx| d.show_execution_point(cx),
            ))
            .children(plugin_tools)
            .child(
                div().debug_selector(|| "dbg-more".into()).child(
                    div()
                        .id("dbg-more")
                        .size(px(22.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(|d| d.bg(p.toolbar_hover))
                        .tooltip(theme::tooltip("More".to_owned()))
                        .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                            let at = e.position() + point(px(0.), px(12.));
                            this.debugger.update(cx, |d, cx| d.open_menu(at, DbgMenu::More, cx));
                        }))
                        .child(icons::icon_tinted("more", px(16.), None, cx)),
                ),
            )
            .child(sep())
            .children(tabs.into_iter().flatten())
            .children(sessions.into_iter().flat_map(|session| {
                let (id, owner, name) = (session.id, session.owner, session.name.clone());
                let child = session.children.iter().find(|c| active == Some(c.0)).map(|c| c.1.clone());
                let shown = active == Some(id) || child.is_some();
                let processes = (shown && !session.children.is_empty()).then(|| {
                    let label = child.unwrap_or_else(|| crate::locale::text("Processes").to_string());
                    let debugger = self.debugger.clone();
                    div()
                        .id(("dbg-processes", id.0 as usize))
                        .debug_selector(|| "dbg-processes".into())
                        .flex_none()
                        .h(px(22.))
                        .px(px(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .rounded(theme::metrics::control_radius())
                        .cursor_pointer()
                        .hover(|d| d.bg(p.toolbar_hover))
                        .tooltip(theme::tooltip("Processes".to_owned()))
                        .child(label)
                        .child(icons::icon("chevron-down", px(12.), cx))
                        .on_click(move |e: &ClickEvent, _, cx| {
                            let at = e.position() + point(px(0.), px(12.));
                            debugger.update(cx, |d, cx| d.open_menu(at, DbgMenu::Processes(session.clone()), cx));
                        })
                        .into_any_element()
                });
                let icon = self.debugger.read(cx).session_icon(id);
                let (select, close) = (self.debugger.clone(), self.debugger.clone());
                let tab = div()
                    .id(("dbg-session", id.0 as usize))
                    .debug_selector(move || format!("dbg-session-{}", id.0))
                    .flex_none()
                    .h(px(22.))
                    .px(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .rounded(theme::metrics::TAB_RADIUS)
                    .cursor_pointer()
                    .when(shown, |d| d.bg(p.tab_selected))
                    .when(!shown, |d| d.hover(|d| d.bg(p.tab_hover)))
                    .child(icons::icon(icon, px(14.), cx))
                    .child(name)
                    .child(
                        div()
                            .id(("dbg-session-close", id.0 as usize))
                            .debug_selector(move || format!("dbg-session-close-{}", id.0))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme::metrics::control_radius())
                            .hover(|d| d.bg(p.toolbar_hover))
                            .child(icons::icon("close", px(12.), cx))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                close.update(cx, |d, cx| d.close_session(owner, cx))
                            }),
                    )
                    .on_click(move |_, _, cx| select.update(cx, |d, cx| d.select_session(id, cx)))
                    .into_any_element();
                [Some(tab), processes].into_iter().flatten()
            }))
            .child(div().flex_1().truncate().pl_2().text_sm().text_color(theme.muted_foreground).child(status));
        let notice = message.map(|m| {
            div().id("dbg-message").px_2().max_h(px(64.)).overflow_y_scroll().text_color(theme.danger).child(m)
        });
        let missing_banner = missing.map(|m| {
            let debugger = self.debugger.clone();
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_2()
                .bg(theme.warning.opacity(0.2))
                .child(div().child(format!("{}. {}", m.title, m.note)))
                .when(m.can_install, |d| {
                    d.child(
                        Button::new("dbg-install")
                            .small()
                            .primary()
                            .label(if m.installing {
                                "Installing\u{2026}"
                            } else if m.retry.is_some() {
                                "Install and Debug"
                            } else {
                                "Install"
                            })
                            .disabled(m.installing)
                            .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.install_missing(cx))),
                    )
                })
                .children(m.progress.map(|p| div().text_color(theme.muted_foreground).child(p)))
                .children(m.error.map(|e| div().text_color(theme.danger).child(e)))
        });

        let frozen =
            active.map(|id| self.debugger.read(cx).backend.host.debugger.jvm_frozen_threads(id)).unwrap_or_default();
        let thread_label =
            |id: i64, name: &str| if frozen.contains(&id) { format!("{name} · Frozen") } else { name.to_owned() };
        let thread_name = threads.iter().find(|t| Some(t.0) == selected_thread).map(|t| thread_label(t.0, &t.1));
        let thread_icon = |state: ThreadState| match state {
            ThreadState::Running => "thread-running",
            ThreadState::Suspended => "thread-suspended",
            ThreadState::AtBreakpoint => "thread-breakpoint",
        };
        let thread_rows = self.threads_open.then(|| {
            threads.iter().map(|(id, name, state)| {
                let (debugger, id) = (self.debugger.clone(), *id);
                div()
                    .id(("dbg-thread", id as usize))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .when(Some(id) == selected_thread, |d| d.bg(theme.list_active))
                    .hover(|s| s.bg(theme.list_hover))
                    .child(icons::icon(thread_icon(*state), px(16.), cx))
                    .child(div().truncate().child(thread_label(id, name)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.threads_open = false;
                        debugger.update(cx, |d, cx| d.select_thread(id, cx));
                    }))
            })
        });
        let thread_header = (!threads.is_empty()).then(|| {
            let state = threads.iter().find(|t| Some(t.0) == selected_thread).map(|t| t.2);
            div()
                .id("dbg-thread-select")
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .children(state.map(|s| icons::icon(thread_icon(s), px(16.), cx)))
                .child(div().flex_1().truncate().child(thread_name.unwrap_or_default()))
                .child(icons::icon("chevron-down", px(16.), cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.threads_open = !this.threads_open;
                    cx.notify();
                }))
        });
        let items = dbgdata::group(&frames, frame_index, self.show_all);
        let frame_rows = items.into_iter().enumerate().map(|(n, item)| match item {
            dbgdata::Item::Hidden(count) => div()
                .id(("dbg-hidden", n))
                .px_2()
                .cursor_pointer()
                .text_color(theme.muted_foreground)
                .child(format!("{count} library frames hidden"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_all = true;
                    cx.notify();
                })),
            dbgdata::Item::Frame(i) => {
                let debugger = self.debugger.clone();
                let f = &frames[i];
                let place = f.path.as_deref().map(|p| format!(", {}", short(p))).unwrap_or_default();
                let line = if f.path.is_some() { format!(":{}", f.line + 1) } else { String::new() };
                div()
                    .id(("dbg-frame", i))
                    .px_2()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .cursor_pointer()
                    .when(f.library, |d| d.opacity(0.55))
                    .when(i == frame_index, |d| d.bg(theme.list_active))
                    .hover(|s| s.bg(theme.list_hover))
                    .child(div().flex_none().child(format!("{}{line}", f.name)))
                    .child(div().truncate().text_color(theme.muted_foreground).child(place))
                    .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.select_frame(i, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            let at = e.position;
                            this.debugger.update(cx, |d, cx| d.open_menu(at, DbgMenu::Frame(i), cx));
                        }),
                    )
            }
        });
        let copy_debugger = self.debugger.clone();
        let frames_pane = self
            .pane("Frames", cx)
            .child(
                div().flex().flex_row().items_center().child(div().flex_1().children(thread_header)).child(
                    div().debug_selector(|| "dbg-copy-stack".into()).child(
                        Button::new("dbg-copy-stack")
                            .ghost()
                            .small()
                            .label("Copy Stack")
                            .on_click(move |_, _, cx| copy_debugger.update(cx, |d, cx| d.copy_stack(cx))),
                    ),
                ),
            )
            .children(thread_rows.into_iter().flatten())
            .child(div().id("dbg-frames").flex_1().overflow_y_scroll().children(frame_rows));

        let selected_var = self.debugger.read(cx).selected_var().map(<[usize]>::to_vec);
        let var_rows = variables.into_iter().enumerate().map(|(i, row)| {
            let debugger = self.debugger.clone();
            let VarRow { path, depth, name, value, mark, type_name, expandable, open, pinned } = row;
            let selected = selected_var.as_ref() == Some(&path);
            div()
                .id(("dbg-var", i))
                .debug_selector(move || format!("dbg-var-{i}"))
                .when(selected, |d| d.bg(theme.list_active))
                .pl(px(8. + 12. * depth as f32))
                .flex()
                .flex_row()
                .gap_2()
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .child(div().w(px(10.)).child(if !expandable {
                    ""
                } else if open {
                    "\u{25be}"
                } else {
                    "\u{25b8}"
                }))
                .when(pinned, |d| {
                    d.child(div().debug_selector(move || format!("dbg-var-pin-{i}")).flex_none().child(icons::icon(
                        "pin",
                        px(14.),
                        cx,
                    )))
                })
                .child(div().child(name))
                .children(mark.map(|mark| {
                    div()
                        .debug_selector(move || format!("dbg-var-mark-{i}"))
                        .flex_none()
                        .max_w(relative(0.4))
                        .truncate()
                        .text_color(p.accent)
                        .child(format!("[{mark}]"))
                }))
                .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(value))
                .children(type_name.map(|t| {
                    div()
                        .debug_selector(move || format!("dbg-var-type-{i}"))
                        .flex_none()
                        .max_w(relative(0.4))
                        .pr_2()
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(t)
                }))
                .on_mouse_down(MouseButton::Right, {
                    let (debugger, path) = (debugger.clone(), path.clone());
                    move |e: &MouseDownEvent, _, cx| {
                        let (at, menu) = (e.position, DbgMenu::Variable(path.clone()));
                        debugger.update(cx, |d, cx| d.open_menu(at, menu, cx))
                    }
                })
                .on_click(move |_, _, cx| {
                    debugger.update(cx, |d, cx| {
                        d.select_var(path.clone(), cx);
                        d.toggle_node(path.clone(), cx)
                    })
                })
        });
        let eval_rows = self.debugger.read(cx).eval_rows().into_iter().enumerate().map(
            |(i, (path, depth, name, value, expandable, open))| {
                let debugger = self.debugger.clone();
                div()
                    .id(("dbg-eval", i))
                    .debug_selector(move || format!("dbg-eval-{i}"))
                    .pl(px(8. + 12. * depth as f32))
                    .flex()
                    .flex_row()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .child(div().w(px(10.)).child(if !expandable {
                        ""
                    } else if open {
                        "\u{25be}"
                    } else {
                        "\u{25b8}"
                    }))
                    .child(div().child(name))
                    .child(div().flex_1().min_w_0().text_color(theme.muted_foreground).child(value))
                    .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.toggle_eval(path.clone(), cx)))
            },
        );
        let editing = self.editing.clone();
        let selected_watch = self.debugger.read(cx).selected_watch;
        let watch_rows = watches.into_iter().enumerate().map(|(i, (name, value))| {
            let (debugger, edit_debugger) = (self.debugger.clone(), self.debugger.clone());
            let field = editing.as_ref().filter(|(at, _)| *at == i).map(|(_, input)| input.clone());
            let label = match field {
                Some(input) => div().flex_1().child(Input::new(&input)).into_any_element(),
                None => div()
                    .id(("dbg-watch-name", i))
                    .child(name.clone())
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if event.click_count() < 2 {
                            return;
                        }
                        let text = name.clone();
                        let input = cx.new(|cx| InputState::new(window, cx).default_value(text));
                        let edit_debugger = edit_debugger.clone();
                        cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, _, cx| {
                            if let InputEvent::PressEnter { .. } = event {
                                let text = input.read(cx).value().to_string();
                                edit_debugger.update(cx, |d, cx| d.edit_watch(i, text, cx));
                                this.editing = None;
                                cx.notify();
                            }
                        })
                        .detach();
                        input.update(cx, |s, cx| s.focus(window, cx));
                        this.editing = Some((i, input));
                        cx.notify();
                    }))
                    .into_any_element(),
            };
            let (menu_debugger, select_debugger) = (self.debugger.clone(), self.debugger.clone());
            div()
                .id(("dbg-watch", i))
                .debug_selector(move || format!("dbg-watch-{i}"))
                .when(selected_watch == Some(i), |d| d.bg(theme.list_active))
                .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, _, cx| {
                    let at = e.position;
                    menu_debugger.update(cx, |d, cx| {
                        d.select_watch(i, cx);
                        d.open_menu(at, DbgMenu::Watch(i), cx)
                    })
                })
                .on_click(move |_, _, cx| select_debugger.update(cx, |d, cx| d.select_watch(i, cx)))
                .px_2()
                .flex()
                .flex_row()
                .gap_2()
                .child(label)
                .child(div().flex_1().min_w_0().text_color(theme.muted_foreground).child(value))
                .child(div().id(("dbg-unwatch", i)).cursor_pointer().child("\u{00d7}").on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    debugger.update(cx, |d, cx| d.remove_watch(i, cx))
                }))
        });
        let inline_rows = self.debugger.read(cx).inline_rows(cx);
        let inline_rows = inline_rows.into_iter().enumerate().map(|(i, (watch, value))| {
            let (menu_debugger, debugger) = (self.debugger.clone(), self.debugger.clone());
            let file = watch.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let (expression, place) = (watch.expression.clone(), format!("{file}:{}", watch.line + 1));
            let menu = DbgMenu::Inline(watch.clone());
            div()
                .id(("dbg-inline", i))
                .debug_selector(move || format!("dbg-inline-{i}"))
                .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, _, cx| {
                    let (at, menu) = (e.position, menu.clone());
                    menu_debugger.update(cx, |d, cx| d.open_menu(at, menu, cx))
                })
                .px_2()
                .flex()
                .flex_row()
                .gap_2()
                .child(expression)
                .child(div().flex_1().min_w_0().text_color(theme.muted_foreground).child(value))
                .child(div().flex_none().text_color(theme.muted_foreground).child(place))
                .child(
                    div()
                        .id(("dbg-remove-inline", i))
                        .debug_selector(move || format!("dbg-remove-inline-{i}"))
                        .cursor_pointer()
                        .tooltip(theme::tooltip("Remove Inline Watch"))
                        .child("\u{00d7}")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            debugger.update(cx, |d, cx| d.remove_inline(&watch, cx))
                        }),
                )
        });
        let vars_pane = self
            .pane("Variables and watches", cx)
            .child(div().debug_selector(|| "dbg-eval-field".into()).child(self.eval.clone()))
            .child(
                div()
                    .id("dbg-vars")
                    .flex_1()
                    .overflow_y_scroll()
                    .children(eval_rows)
                    .children(var_rows)
                    .children(inline_rows)
                    .child(div().px_2().text_color(theme.muted_foreground).text_sm().child("Watches"))
                    .children(watch_rows),
            );

        let body = match self.tab {
            DebugTab::Memory => self.memory_body(cx),
            DebugTab::Disassembly => self.disassembly_body(caps.instruction_stepping, cx),
            DebugTab::Threads => {
                div().flex_1().min_w_0().flex().flex_row().child(frames_pane).child(vars_pane).into_any_element()
            }
            DebugTab::Goroutines => {
                let pane = self.goroutines_pane(selected_thread, cx);
                div().flex_1().min_w_0().flex().flex_row().child(pane).child(frames_pane).into_any_element()
            }
            DebugTab::Coroutines => self.coroutines_body(cx),
            DebugTab::Console => {
                let plugin_rules = crate::plugins::console::rules(&self.debugger.read(cx).backend.window, cx);
                let lines = console.iter().rev().take(MAX_ROWS).rev().enumerate().map(|(i, l)| {
                    let color = match l.kind {
                        Kind::Err => theme.danger,
                        Kind::Info => theme.muted_foreground,
                        Kind::Echo => theme.primary,
                        Kind::Out => theme.foreground,
                    };
                    let intel = self.debugger.read(cx).intel.clone();
                    let root = self.debugger.read(cx).key.as_ref().map(|k| k.0.clone());
                    let workspace = self.workspace.clone();
                    let rules = match l.kind {
                        Kind::Out | Kind::Err => plugin_rules.clone(),
                        _ => Default::default(),
                    };
                    let classes = match l.kind {
                        Kind::Out | Kind::Err if self.classes.0 == l.text => &self.classes.1[..],
                        _ => &[],
                    };
                    let printed = matches!(l.kind, Kind::Out | Kind::Err).then(|| l.text.clone());
                    let color_of = |c| crate::term::default_color(c as usize, cx);
                    let parts = rules.spans(&l.text, classes).into_iter().enumerate().map(|(n, span)| {
                        let look = span.look;
                        let part = div()
                            .id(("dbg-link", i * 1000 + n))
                            .whitespace_nowrap()
                            .when(span.link.is_some(), |d| d.cursor_pointer().text_color(theme.primary).underline())
                            .when_some(look.fg, |d, c| d.text_color(color_of(c)))
                            .when_some(look.bg, |d, c| d.bg(color_of(c)))
                            .when(look.bold, |d| d.font_weight(FontWeight::BOLD))
                            .when(look.italic, |d| d.italic())
                            .when(look.underline, |d| d.underline())
                            .when(look.strike, |d| d.line_through())
                            .when(look.dim, |d| d.opacity(0.66))
                            .child(l.text[span.range].to_owned());
                        let Some(link) = span.link else { return part };
                        let part = part.debug_selector(move || format!("dbg-link-{i}-{n}"));
                        let (intel, root, workspace) = (intel.clone(), root.clone(), workspace.clone());
                        let backend = self.debugger.read(cx).backend.clone();
                        let tip = if let Link::Plugin { tooltip, .. } = &link { tooltip.clone() } else { None };
                        part.when_some(tip, |d, tip| d.tooltip(theme::tooltip(tip))).on_click(move |_, window, cx| {
                            match &link {
                                Link::Url { url, .. } => crate::plugins::links::open(url, Some(&workspace), cx),
                                Link::Class { name, .. } => {
                                    let window = Some(window.window_handle());
                                    crate::loggerlinks::open(name.clone(), true, &workspace, window, &backend, cx);
                                }
                                Link::Plugin { run, .. } => {
                                    workspace.update(cx, |w, cx| w.run_plugin(run.clone(), cx)).ok();
                                }
                                Link::File { target, .. } => {
                                    let pos = target.line.map(|l| {
                                        Pos::new(l.saturating_sub(1), target.col.map_or(0, |c| c.saturating_sub(1)))
                                    });
                                    let path = match &root {
                                        Some(root) => ide_core::host_path::join(root, &target.path),
                                        None => PathBuf::from(&target.path),
                                    };
                                    intel.update(cx, |i, cx| i.open(path, pos, cx));
                                }
                            }
                        })
                    });
                    div()
                        .id(("dbg-line", i))
                        .debug_selector(move || format!("dbg-line-{i}"))
                        .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                            if let Some(text) = printed.clone().filter(|_| *over) {
                                this.hover_classes(text, cx);
                            }
                        }))
                        .px_2()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .text_color(color)
                        .children(parts.collect::<Vec<_>>())
                });
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("dbg-console")
                            .flex_1()
                            .overflow_y_scroll()
                            .track_scroll(&self.console_scroll)
                            .children(lines),
                    )
                    .child(div().debug_selector(|| "dbg-console-field".into()).child(self.console_eval.clone()))
                    .into_any_element()
            }
            DebugTab::Breakpoints => {
                let rows: Vec<_> = self.breakpoints.read(cx).all().map(|(p, b)| (p.to_path_buf(), b.clone())).collect();
                let live = self.breakpoints.read(cx).is_live();
                let intel = self.debugger.read(cx).intel.clone();
                let list = rows.into_iter().enumerate().map(|(i, (path, bp))| {
                    let intel = intel.clone();
                    let (goto_path, remove_path, toggle_path) = (path.clone(), path.clone(), path.clone());
                    let (breakpoints, toggle_bps, line) = (self.breakpoints.clone(), self.breakpoints.clone(), bp.line);
                    let (edit_bps, edit_path) = (self.breakpoints.clone(), path.clone());
                    let instance_filter = bp.log_message.is_none().then(|| {
                        let debugger = self.debugger.clone();
                        let count = active
                            .map(|id| {
                                debugger.read(cx).backend.host.debugger.jvm_instance_filter(id, &path, line).len()
                            })
                            .unwrap_or(0);
                        let label = if count == 0 { "Instances…".to_owned() } else { format!("Instances ({count})") };
                        let target = path.clone();
                        Button::new(("dbg-bp-instances", i)).ghost().small().label(label).on_click(
                            move |event, _, cx| {
                                debugger
                                    .update(cx, |d, cx| d.receiver_picker(event.position(), target.clone(), line, cx));
                            },
                        )
                    });
                    let note = match &bp.state {
                        Some(Verified { ok: false, message }) if live => {
                            Some(message.clone().unwrap_or_else(|| "not verified".into()))
                        }
                        _ => bp.condition.clone().map(|c| format!("if {c}")),
                    };
                    div()
                        .id(("dbg-bp", i))
                        .px_2()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .hover(|s| s.bg(theme.list_hover))
                        .child(
                            div()
                                .id(("dbg-bp-on", i))
                                .cursor_pointer()
                                .text_color(if bp.enabled { theme.danger } else { theme.muted_foreground })
                                .child(if bp.enabled { "\u{25cf}" } else { "\u{25cb}" })
                                .on_click(move |_, _, cx| {
                                    toggle_bps.update(cx, |b, cx| {
                                        b.update(&toggle_path, line, |b| b.enabled = !b.enabled, cx)
                                    })
                                }),
                        )
                        .child(
                            div()
                                .id(("dbg-bp-go", i))
                                .flex_1()
                                .truncate()
                                .cursor_pointer()
                                .child(format!("{}:{}", short(&path), line + 1))
                                .on_click(move |_, _, cx| {
                                    let (p, pos) = (goto_path.clone(), Pos::new(line, 0));
                                    intel.update(cx, |i, cx| i.open(p, Some(pos), cx))
                                }),
                        )
                        .children(note.map(|n| div().text_color(theme.warning).truncate().child(n)))
                        .children(instance_filter)
                        .child(div().debug_selector(move || format!("dbg-bp-edit-{i}")).child(
                            Button::new(("dbg-bp-edit", i)).ghost().small().label("Edit").on_click(
                                move |_, window, cx| {
                                    edit_breakpoint(edit_bps.clone(), edit_path.clone(), line, window, cx)
                                },
                            ),
                        ))
                        .child(
                            div().id(("dbg-bp-rm", i)).cursor_pointer().child("\u{00d7}").on_click(move |_, _, cx| {
                                breakpoints.update(cx, |b, cx| b.remove(&remove_path, line, cx))
                            }),
                        )
                });
                let empty = self.breakpoints.read(cx).all().next().is_none();
                div()
                    .id("dbg-bps")
                    .flex_1()
                    .overflow_y_scroll()
                    .when(empty, |d| {
                        d.child(div().px_2().child("No breakpoints. Click a line number gutter or press cmd-F8."))
                    })
                    .children(list)
                    .into_any_element()
            }
            DebugTab::Heap => self.heap_body(stopped, cx),
            DebugTab::Dump => self.dump_body(cx),
            DebugTab::Snapshot => self.snapshot_body(cx),
            DebugTab::Streams => self.stream_body(cx),
        };
        div()
            .when(self.tab == DebugTab::Console, |d| {
                d.on_action(cx.listener(|this, _: &crate::run::ClearConsole, _, cx| {
                    this.debugger.update(cx, |d, cx| d.clear_console(cx))
                }))
            })
            .key_context("DebugPanel")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &MoveWatchUp, _, cx| {
                this.debugger.update(cx, |d, cx| d.move_selected_watch(-1, cx))
            }))
            .on_action(cx.listener(|this, _: &MarkObject, _, cx| this.debugger.update(cx, |d, cx| d.mark_selected(cx))))
            .on_action(
                cx.listener(|this, _: &PinToTop, _, cx| this.debugger.update(cx, |d, cx| d.toggle_selected_pin(cx))),
            )
            .on_action(cx.listener(|this, _: &MoveWatchDown, _, cx| {
                this.debugger.update(cx, |d, cx| d.move_selected_watch(1, cx))
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_sm()
            .child(toolbar)
            .children(notice)
            .children(missing_banner)
            .child(div().flex_1().min_h_0().flex().flex_row().child(body))
            .children(menu)
    }
}

/// A row of the variables tree with what the panel needs to expand it.
pub struct VarRow {
    pub path: Vec<usize>,
    pub depth: usize,
    pub name: String,
    pub value: String,
    /// The label Mark Object gave the object shown.
    pub mark: Option<String>,
    /// The type column: the adapter's type without paths and default arguments.
    pub type_name: Option<String>,
    pub expandable: bool,
    pub open: bool,
    /// Pin to Top put it first in its object.
    pub pinned: bool,
}

impl Debugger {
    /// The variables tree rows with what the panel needs to expand them.
    pub fn current_rows(&self) -> Vec<VarRow> {
        self.current().map_or_else(Vec::new, |s| {
            flatten(&s.scopes, self.pins())
                .into_iter()
                .map(|(path, depth, n)| VarRow {
                    pinned: self.is_pinned(&path) == Some(true),
                    path,
                    depth,
                    name: n.name.clone(),
                    value: n.value.clone(),
                    mark: s.mark(&n.value, n.type_name.as_deref()).map(str::to_owned),
                    type_name: n.type_name.as_deref().map(crate::dbgdata::short_type),
                    expandable: n.reference > 0,
                    open: n.open,
                })
                .collect()
        })
    }

    fn reason(&self) -> Option<String> {
        self.current().map(|s| format!("Paused: {}", s.reason))
    }
}

/// How a watched variable reads in the Breakpoints dialog: the names down the tree joined like a field access (`p.x`),
/// indexes kept as they are (`v[0]`).
pub fn watch_label(names: &[String]) -> String {
    let mut out = String::new();
    for name in names {
        if !out.is_empty() && !name.starts_with('[') {
            out.push('.');
        }
        out.push_str(name);
    }
    out
}

/// The Java adapter appends the state it saw when it listed the threads (`"main"@1 in group "main": RUNNING`); the state
/// shown is ours, from the stop event, so the stale word goes.
pub fn thread_title(name: &str) -> &str {
    match name.rsplit_once(": ") {
        Some((head, "RUNNING" | "SLEEPING" | "WAIT" | "MONITOR" | "ZOMBIE" | "NOT_STARTED")) => head,
        _ => name,
    }
}

/// The frame a stop shows first: the top one with a source. When a Go program `crashed` (a panic, a fatal error, a core
/// dump), past the runtime's frames too: it stopped inside them, below the code that failed.
fn first_frame(frames: &[StackFrame], crashed: bool) -> usize {
    let hidden = |f: &StackFrame| goroutines::is_runtime(&f.name) || f.presentation_hint.as_deref() == Some("subtle");
    frames
        .iter()
        .position(|f| f.path.is_some() && !(crashed && hidden(f)))
        .or_else(|| frames.iter().position(|f| f.path.is_some()))
        .unwrap_or(0)
}

/// The console's last line: the exit code, and the signal that ended the program.
fn exit_line(code: i32, signal: Option<i32>) -> String {
    let Some(signal) = signal else { return format!("Process finished with exit code {code}\n") };
    let name = match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        _ => "signal",
    };
    format!("Process finished with exit code {code} (interrupted by signal {signal}:{name})\n")
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_exit_line_names_the_signal_a_stop_sent() {
        assert_eq!(super::exit_line(0, None), "Process finished with exit code 0\n");
        assert_eq!(
            super::exit_line(143, Some(15)),
            "Process finished with exit code 143 (interrupted by signal 15:SIGTERM)\n"
        );
        assert_eq!(
            super::exit_line(137, Some(9)),
            "Process finished with exit code 137 (interrupted by signal 9:SIGKILL)\n"
        );
    }

    #[test]
    fn sorted_values_go_by_name_and_numbers_by_their_value() {
        let mut nodes: Vec<super::Node> =
            ["b", "A", "[10]", "[2]", "a1", "a10", "a2"].iter().map(|n| super::Node::text(n, String::new())).collect();
        super::sort_by_name(&mut nodes);
        let names: Vec<&str> = nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["[2]", "[10]", "A", "a1", "a2", "a10", "b"]);
    }

    #[test]
    fn the_execution_point_has_an_arrow_only_in_the_languages_clion_and_rider_debug() {
        let look = crate::theme::Palette::of(true);
        for (language, icon) in [("rust", true), ("cpp", true), ("csharp", true), ("python", false), ("java", false)] {
            let point = super::execution_point(4, super::draws_arrow(language), 1, &look);
            assert_eq!((point.row(), point.background()), (4, Some(look.debug_line)), "{language}");
            assert_eq!(point.gutter_icon().is_some(), icon, "{language}");
        }
    }

    #[test]
    fn a_stop_shows_focuses_and_switches_tabs_as_the_debugger_settings_say() {
        let mut s = ide_core::workflow_settings::DebuggerSettings::default();
        assert_eq!(super::OnStop::of(&s), super::OnStop { show: true, focus_app: false, variables: true });
        s.show_on_breakpoint = false;
        s.focus_app_on_breakpoint = true;
        s.variables_on_breakpoint = false;
        assert_eq!(super::OnStop::of(&s), super::OnStop { show: false, focus_app: true, variables: false });
    }

    #[test]
    fn a_build_reloads_asks_or_leaves_the_sessions_as_hotswap_says() {
        use super::{HotSwapAfter, hot_swap_after};
        use ide_core::workflow_settings::HotSwapPolicy as P;
        assert_eq!(hot_swap_after(P::Always, true), Some(HotSwapAfter::Reload));
        assert_eq!(hot_swap_after(P::Ask, true), Some(HotSwapAfter::Ask));
        assert_eq!(hot_swap_after(P::Never, true), None);
        assert_eq!(hot_swap_after(P::Always, false), None, "no session can reload classes");
    }

    #[test]
    fn the_exit_line_names_the_signal_that_ended_the_program() {
        assert_eq!(super::exit_line(3, None), "Process finished with exit code 3\n");
        let killed = "Process finished with exit code 143 (interrupted by signal 15:SIGTERM)\n";
        assert_eq!(super::exit_line(143, Some(15)), killed);
    }

    #[test]
    fn go_skips_the_runtime_frames_only_when_it_crashed() {
        let frame = |name: &str| super::StackFrame {
            id: 0,
            name: name.into(),
            path: Some(std::path::PathBuf::from("/src/x.go").into()),
            line: 1,
            column: 1,
            presentation_hint: None,
            instruction_pointer_reference: None,
            adapter_source: false,
            missing_source: None,
        };
        let frames = [frame("internal/poll.(*FD).Read"), frame("os.(*File).Read"), frame("main.main")];
        assert_eq!(super::first_frame(&frames, false), 0, "a step into the standard library shows where it is");
        let panic = [frame("runtime.gopanic"), frame("main.main")];
        assert_eq!(super::first_frame(&panic, true), 1);
        assert_eq!(super::first_frame(&panic[..1], true), 0);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_refused_attach_names_ptrace_scope_only_when_it_restricts() {
        use super::attach_hint;
        let refused = "error: attach failed: Operation not permitted";
        assert!(attach_hint(refused, Some("1\n")).contains("ptrace_scope"));
        assert!(attach_hint(refused, Some("0\n")).contains("another user"));
        assert_eq!(attach_hint("process 4242 not found", Some("1")), "");
    }

    #[test]
    fn gdbs_locals_open_with_its_arguments_and_other_adapters_open_their_first_scope() {
        let scopes = |names: &[&str]| names.iter().map(|n| Node::text(n, String::new())).collect::<Vec<_>>();
        assert_eq!(local_scopes(&scopes(&["Arguments", "Locals", "Registers"])), 2);
        assert_eq!(local_scopes(&scopes(&["Locals", "Globals", "Registers"])), 1);
        assert_eq!(local_scopes(&scopes(&["Arguments", "Registers"])), 1);
        assert_eq!(local_scopes(&[]), 0);
    }

    #[test]
    fn the_adapters_stale_thread_state_is_dropped_from_the_name() {
        use super::thread_title;
        assert_eq!(thread_title("\"main\"@1 in group \"main\": RUNNING"), "\"main\"@1 in group \"main\"");
        assert_eq!(thread_title("worker: pool"), "worker: pool");
    }

    #[test]
    fn plugins_hear_of_the_classes_each_session_reloaded() {
        use super::{DebugSessionId, redefined};
        let result = |classes: &[&str], error: Option<&str>| {
            let changed_classes = classes.iter().map(|c| (*c).to_owned()).collect();
            Ok(ide_dap::HotSwapResult { changed_classes, error_message: error.map(Into::into) })
        };
        let (id, config) = (DebugSessionId(3), "orders".to_owned());
        assert_eq!(redefined(id, Some(&config), &result(&[], None)), None);
        let event = redefined(id, Some(&config), &result(&["a.App"], None)).unwrap();
        assert_eq!((event.session.as_str(), event.config.as_deref()), ("3", Some("orders")));
        assert_eq!((event.classes, event.error), (vec!["a.App".to_owned()], None));
        let refused = redefined(id, None, &result(&[], Some("add method not implemented"))).unwrap();
        assert_eq!((refused.config, refused.error.as_deref()), (None, Some("add method not implemented")));
    }

    #[test]
    fn the_reload_result_is_worded_as_in_idea() {
        use super::*;
        assert_eq!(hot_swap_message(0, &[]).1, "Loaded classes are up to date. Nothing to reload.");
        assert_eq!(hot_swap_message(1, &[]).1, "1 class reloaded");
        assert_eq!(hot_swap_message(3, &[]).1, "3 classes reloaded");
        let obsolete = ["JVM contains obsolete methods".to_owned()];
        assert_eq!(hot_swap_message(1, &obsolete).0, Level::Warning);
        let (level, text) = hot_swap_message(0, &["add method not implemented".to_owned()]);
        assert_eq!((level, text.as_str()), (Level::Error, "Hot Swap failed: add method not implemented"));
    }

    use super::{
        DbgMenu, DebugSessionId, Kind, MAX_CONSOLE, Node, Session, flatten, label_entry, local_scopes, menu_rows,
        node_at,
    };
    use crate::ctxpop::Row;
    use ide_dap::DebugCapabilities;

    fn enabled(rows: &[Row]) -> Vec<(String, bool)> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Item { label, enabled, .. } => Some((label.clone(), *enabled)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn more_menu_disables_what_the_adapter_or_the_state_cannot_do() {
        let none = DebugCapabilities::default();
        let all = DebugCapabilities { restart_frame: true, jvm_memory: true, goto_targets: true, ..Default::default() };
        let get = |rows: &[Row], l: &str| enabled(rows).into_iter().find(|(n, _)| n == l).map(|(_, e)| e);
        let running = menu_rows(&DbgMenu::More, false, false, &all);
        assert_eq!(get(&running, "Force Step Over"), Some(false));
        assert_eq!(get(&running, "Dump Threads"), Some(true));
        let paused = menu_rows(&DbgMenu::More, true, false, &none);
        assert_eq!(get(&paused, "Smart Step Into"), Some(true));
        assert_eq!(get(&paused, "Reset Frame"), Some(false));
        assert_eq!(get(&paused, "Set Next Statement"), Some(false));
        assert_eq!(get(&menu_rows(&DbgMenu::More, true, false, &all), "Set Next Statement"), Some(true));
        assert_eq!(get(&paused, "Dump Threads"), Some(false));
        let core = DebugCapabilities { core_dump: true, instruction_stepping: true, ..Default::default() };
        let core = menu_rows(&DbgMenu::More, true, false, &core);
        for row in ["Force Step Over", "Smart Step Into", "Step Over Instruction", "Run to Cursor"] {
            assert_eq!(get(&core, row), Some(false), "{row}: a core dump has no program to move");
        }
        assert_eq!(get(&core, "Evaluate Expression\u{2026}"), Some(true));
        let frame = menu_rows(&DbgMenu::Frame(0), true, true, &all);
        assert_eq!(enabled(&frame), [("Jump to Source".to_owned(), true), ("Reset Frame".to_owned(), true)]);
    }

    fn lines(s: &Session) -> Vec<(String, Kind)> {
        s.console.iter().map(|l| (l.text.clone(), l.kind)).collect()
    }

    #[test]
    fn child_sessions_go_under_the_tab_of_their_launch() {
        let id = DebugSessionId;
        let of = |sessions: &[(u64, Option<u64>)], pages: &[u64]| {
            let sessions: Vec<_> = sessions.iter().map(|(s, p)| (id(*s as _), p.map(|p| id(p as _)))).collect();
            let groups = super::grouped_sessions(&sessions, |s| pages.contains(&(s.0 as u64)));
            let plain = |(tab, owner, below): super::SessionGroup| {
                (
                    tab.0 as u64,
                    owner.0 as u64,
                    below.into_iter().map(|(s, depth)| (s.0 as u64, depth)).collect::<Vec<_>>(),
                )
            };
            groups.into_iter().map(plain).collect::<Vec<_>>()
        };
        let launches = [(1, None), (2, Some(1)), (5, None), (3, Some(2)), (4, Some(1))];
        assert_eq!(of(&launches, &[]), [(1, 1, vec![(2, 1), (3, 2), (4, 1)]), (5, 5, vec![])]);
        // A browser's launch has nothing to show: the tab is the page's, and closing it ends the launch.
        assert_eq!(of(&[(1, None), (2, Some(1)), (3, Some(2))], &[2]), [(2, 1, vec![(3, 1)])]);
        assert_eq!(of(&[(1, None)], &[]), [(1, 1, vec![])], "the page is not there yet");
        assert_eq!(of(&[(3, Some(1))], &[]), [(3, 3, vec![])], "the launch is gone");
    }

    #[test]
    fn output_chunks_are_joined_into_lines() {
        let mut s = Session::new(DebugSessionId(1));
        s.say(Kind::Out, "par");
        s.say(Kind::Out, "tial\nnext\n\nlast");
        s.say(Kind::Err, "oops\n");
        s.say(Kind::Out, "more");
        assert_eq!(
            lines(&s),
            [
                ("partial".to_owned(), Kind::Out),
                ("next".to_owned(), Kind::Out),
                (String::new(), Kind::Out),
                ("last".to_owned(), Kind::Out),
                ("oops".to_owned(), Kind::Err),
                ("more".to_owned(), Kind::Out),
            ]
        );
    }

    #[test]
    fn the_console_keeps_its_last_lines() {
        let mut s = Session::new(DebugSessionId(1));
        for i in 0..MAX_CONSOLE + 10 {
            s.say(Kind::Out, &format!("{i}\n"));
        }
        assert_eq!((s.console.len(), s.console[0].text.as_str()), (MAX_CONSOLE, "10"));
    }

    #[test]
    fn a_map_entry_s_fields_keep_their_adapter_names() {
        let mut children = vec![Node::text("0", "\"a\"".into()), Node::text("1", "1".into())];
        label_entry(&mut children);
        let shown: Vec<_> = children.iter().map(|n| (n.name.as_str(), n.adapter_name())).collect();
        assert_eq!(shown, [("key", "0"), ("value", "1")]);
    }

    #[test]
    fn the_variables_tree_lists_only_what_is_open() {
        let leaf = |name: &str| Node::text(name, String::new());
        let mut root = leaf("a");
        root.children = Some(vec![leaf("b"), leaf("c")]);
        let mut tree = vec![root, leaf("d")];
        let names = |t: &[Node]| {
            flatten(t, &Default::default()).into_iter().map(|(p, d, n)| (p, d, n.name.clone())).collect::<Vec<_>>()
        };
        assert_eq!(names(&tree), [(vec![0], 0, "a".into()), (vec![1], 0, "d".into())]);
        node_at(&mut tree, &[0]).unwrap().open = true;
        assert_eq!(names(&tree)[2], (vec![0, 1], 1, "c".into()));
        assert!(node_at(&mut tree, &[0, 5]).is_none());
    }
}
