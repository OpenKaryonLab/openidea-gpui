//! The status bar as the web one: breadcrumbs and the notice on the left, the widgets of the active
//! file and the background tasks on the right (lowest priority first), the ones that do not fit in a
//! "..." popup, and a popup per widget.

use crate::backend::{Backend, BackendEvent};
use crate::editor::{DocView, EditorArea};
use crate::git::GitBar;
use crate::icons;
use crate::indent::Indent;
use crate::lsp::Intel;
use crate::prompt::{Choice, Level, Overlay, Prompt};
use crate::python::{Interpreters, InterpretersEvent};
use crate::quick::Mode;
use crate::rubies::{Rubies, RubiesEvent};
use crate::theme::{self, metrics};
use crate::titlebar::{popup_frame, popup_row, popup_rule};
use crate::workspace::ToolId;
use crate::workspace::Workspace;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{DocId, IdeEvent, TaskId};
use ide_host::ops::yaml::SchemaChoice;
use ide_lsp::{NO_SCHEMA_URL, YamlSchema};
use ide_text::LineEnding;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const DONE_LINGER: Duration = Duration::from_millis(600);
/// A task that ends sooner (a language server's work per keystroke) never reaches the bar.
const SHOW_DELAY: Duration = Duration::from_millis(500);
/// The YAML server may still be starting: the schema widget asks again this often, this many times.
const SCHEMA_RETRY: Duration = Duration::from_secs(2);
const SCHEMA_TRIES: u32 = 30;
/// Rows of the schema popup; the filter finds the rest.
const SCHEMA_ROWS: usize = 60;
/// Texts whose width is kept: many more than the bar shows at once, though each caret position is another one.
const MAX_WIDTHS: usize = 128;
const ENCODINGS: [(&str, &str); 12] = [
    ("utf-8", "UTF-8"),
    ("utf-16le", "UTF-16LE"),
    ("utf-16be", "UTF-16BE"),
    ("gbk", "GBK"),
    ("gb18030", "GB18030"),
    ("big5", "Big5"),
    ("shift_jis", "Shift_JIS"),
    ("euc-kr", "EUC-KR"),
    ("windows-1252", "windows-1252"),
    ("iso-8859-1", "ISO-8859-1"),
    ("iso-8859-15", "ISO-8859-15"),
    ("koi8-r", "KOI8-R"),
];
const LINE_ENDINGS: [(&str, &str, LineEnding); 3] = [
    ("crlf", "Windows (\\r\\n)", LineEnding::CrLf),
    ("lf", "Unix and macOS (\\n)", LineEnding::Lf),
    ("cr", "Classic Mac OS (\\r)", LineEnding::Cr),
];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Item {
    Memory,
    Vim,
    Servers,
    Tasks,
    Caret,
    LineEnding,
    Encoding,
    Indent,
    Schema,
    ReadOnly,
    Branch,
    /// The Kotlin Multiplatform source set of the file (`commonMain`, `jvmTest`).
    SourceSet,
    Interpreter,
    Ruby,
    /// The machine a remote project is on.
    Remote,
}

impl Item {
    /// Web priorities: a lower one sits further left and overflows first.
    pub fn priority(self) -> u32 {
        match self {
            Item::Tasks => 0,
            Item::Memory => 10,
            Item::Vim => 45,
            Item::Servers => 90,
            Item::Caret => 20,
            Item::LineEnding => 30,
            Item::Encoding => 40,
            Item::Indent => 50,
            Item::Schema => 52,
            Item::ReadOnly => 55,
            Item::Branch => 60,
            Item::SourceSet => 10,
            Item::Interpreter => 58,
            Item::Ruby => 57,
            Item::Remote => 95,
        }
    }

    const ALL: [Item; 15] = [
        Item::Remote,
        Item::Memory,
        Item::Vim,
        Item::Servers,
        Item::Tasks,
        Item::SourceSet,
        Item::Caret,
        Item::LineEnding,
        Item::Encoding,
        Item::Indent,
        Item::Schema,
        Item::ReadOnly,
        Item::Interpreter,
        Item::Ruby,
        Item::Branch,
    ];

    fn name(self) -> &'static str {
        match self {
            Item::Memory => "memory",
            Item::Vim => "vim",
            Item::Servers => "servers",
            Item::Tasks => "tasks",
            Item::Caret => "caret",
            Item::LineEnding => "line-ending",
            Item::Encoding => "encoding",
            Item::Indent => "indent",
            Item::Schema => "schema",
            Item::ReadOnly => "read-only",
            Item::Branch => "branch",
            Item::SourceSet => "source-set",
            Item::Interpreter => "python-interpreter",
            Item::Ruby => "ruby-interpreter",
            Item::Remote => "remote",
        }
    }
}

/// Whether `appearance.statusBarWidgets` shows the memory indicator (hidden by default, as on the web).
fn memory_shown(cx: &App) -> bool {
    Backend::appearance(cx).and_then(|a| a.status_bar_widgets.get(crate::memory::WIDGET).copied()).unwrap_or(false)
}

/// The items that go into the overflow popup: the lowest priorities first, until the rest and the
/// button fit (`overflowingStatusItems` of the web version). Empty items take no room.
pub fn overflowing(items: &[(Item, f32)], available: f32, gap: f32, more: f32) -> HashSet<Item> {
    let shown: Vec<_> = items.iter().filter(|(_, w)| *w > 0.).collect();
    let mut total: f32 = shown.iter().map(|(_, w)| w + gap).sum();
    let mut out = HashSet::new();
    if total <= available {
        return out;
    }
    let budget = available - more - gap;
    let mut by_priority = shown;
    by_priority.sort_by_key(|(i, _)| i.priority());
    for (item, width) in by_priority {
        if total <= budget {
            break;
        }
        out.insert(*item);
        total -= width + gap;
    }
    out
}

/// Whether files of `language` are checked against JSON schemas, which the schema widget shows.
fn has_schemas(language: &str) -> bool {
    matches!(language, "yaml" | "json" | "jsonc")
}

/// The JSON Schema widget of a YAML or JSON document: the schemas its server validates it with.
struct SchemaInfo {
    doc: DocId,
    /// `None` until the server answers.
    label: Option<String>,
    /// Every schema the server knows (the document's first) and the file's own choice, read when
    /// the popup opens.
    all: Vec<YamlSchema>,
    chosen: Option<String>,
    tries: u32,
    /// Another tab without schemas became active: the mapping may have changed meanwhile.
    away: bool,
    /// The row of the popup Enter picks.
    selected: usize,
}

/// A row of the schema popup.
#[derive(Clone, Debug, PartialEq)]
struct SchemaRow {
    id: String,
    label: String,
    checked: bool,
    choice: SchemaChoice,
}

/// The schema popup's rows for the filter `query`: Automatic when the file has its own choice,
/// No JSON Schema, then the schemas matching `query` and the address `query` is; how many more match beyond those shown.
fn schema_rows(info: &SchemaInfo, query: &str) -> (Vec<SchemaRow>, usize) {
    let address = query.trim();
    let query = address.to_lowercase();
    let none = info.chosen.as_deref() == Some(NO_SCHEMA_URL);
    let mut rows = Vec::new();
    if info.chosen.is_some() {
        let (id, label) = ("schema-automatic".to_owned(), "Automatic".to_owned());
        rows.push(SchemaRow { id, label, checked: false, choice: SchemaChoice::Automatic });
    }
    let (id, label) = ("schema-none".to_owned(), "No JSON Schema".to_owned());
    rows.push(SchemaRow { id, label, checked: none, choice: SchemaChoice::NoSchema });
    let matching: Vec<&YamlSchema> = info
        .all
        .iter()
        .filter(|s| s.label().to_lowercase().contains(&query) || s.uri.to_lowercase().contains(&query))
        .collect();
    let web = query.starts_with("https://") || query.starts_with("http://");
    if web && !address.contains(char::is_whitespace) && !matching.iter().any(|s| s.uri == address) {
        let schema = YamlSchema { uri: address.to_owned(), ..YamlSchema::default() };
        let (id, label) = ("schema-address".to_owned(), address.to_owned());
        let choice = SchemaChoice::Schema { name: schema.label(), uri: schema.uri };
        rows.push(SchemaRow { id, label, checked: false, choice });
    }
    let more = matching.len().saturating_sub(SCHEMA_ROWS);
    rows.extend(matching.into_iter().take(SCHEMA_ROWS).enumerate().map(|(i, s)| SchemaRow {
        id: format!("schema-{i}"),
        label: s.label(),
        checked: s.used_for_current_file && !none,
        choice: SchemaChoice::Schema { name: s.label(), uri: s.uri.clone() },
    }));
    (rows, more)
}

/// Widths of the texts the bar showed, so a frame that changes none of them (scrolling) shapes none again.
#[derive(Default)]
struct Widths {
    /// What they were measured in; the bar sets it with every frame.
    font: Font,
    size: Pixels,
    known: HashMap<String, f32>,
}

impl Widths {
    /// Forgets the widths measured in another font or size.
    fn follow(&mut self, font: Font, size: Pixels) {
        if self.font != font || self.size != size {
            (self.font, self.size) = (font, size);
            self.known.clear();
        }
    }

    fn of(&mut self, text: &str, measure: impl FnOnce(Font, Pixels) -> f32) -> f32 {
        if let Some(width) = self.known.get(text) {
            return *width;
        }
        if self.known.len() >= MAX_WIDTHS {
            self.known.clear();
        }
        let width = measure(self.font.clone(), self.size);
        self.known.insert(text.to_owned(), width);
        width
    }
}

#[derive(Clone)]
struct Task {
    id: TaskId,
    title: String,
    message: Option<String>,
    fraction: Option<f32>,
    done: bool,
    cancellable: bool,
    shown: bool,
    /// The id a plugin's task has with the plugin host.
    plugin: Option<String>,
}

pub struct StatusBar {
    pub(crate) workspace: WeakEntity<Workspace>,
    editors: Entity<EditorArea>,
    overlay: Entity<Overlay>,
    intel: Entity<Intel>,
    branch: Entity<GitBar>,
    python: Entity<Interpreters>,
    ruby: Entity<Rubies>,
    pub(crate) backend: Backend,
    tasks: Vec<Task>,
    search: Entity<InputState>,
    open: Option<Item>,
    interpreter_at: Option<Point<Pixels>>,
    more: bool,
    /// The MCP server: listening port while it runs, or the reason it is not running though on.
    mcp: Option<Result<u16, String>>,
    /// Asks for `mcp` every few seconds; `None` while the settings keep the server off.
    mcp_poll: Option<gpui_kit::Task<()>>,
    venv: Option<Entity<crate::venv::VenvDialog>>,
    /// The memory indicator: shown, its last reading and the task that keeps reading.
    memory_shown: bool,
    memory: Option<crate::memory::Sample>,
    machine: crate::memory::Machine,
    memory_poll: Option<gpui_kit::Task<()>>,
    collected: usize,
    /// The status bar menu (right click): where it opened.
    menu: Option<Point<Pixels>>,
    schema: Option<SchemaInfo>,
    /// The TypeScript version vtsls reports for the active file, asked when the servers popup opens.
    typescript: Option<String>,
    /// The last ask for it; an earlier one that answers late is dropped with it.
    typescript_ask: Option<gpui_kit::Task<()>>,
    /// Projects the MCP server holds open without a window, and where their menu is open.
    pub background: Vec<ide_host::mcp::McpBackgroundProject>,
    background_menu: Option<Point<Pixels>>,
    pub(crate) plugins: crate::plugins::status::Items,
    widths: RefCell<Widths>,
    _subscription: Subscription,
    /// The connection of a remote window.
    remote: Option<Entity<crate::remote::RemoteSession>>,
}

impl StatusBar {
    pub fn set_remote(&mut self, session: Entity<crate::remote::RemoteSession>, cx: &mut Context<Self>) {
        self.remote = Some(session);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments, reason = "Keep the existing constructor for workspace-owned views")]
    pub fn new(
        workspace: WeakEntity<Workspace>,
        editors: Entity<EditorArea>,
        overlay: Entity<Overlay>,
        intel: Entity<Intel>,
        branch: Entity<GitBar>,
        backend: Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe_in(&backend.events.clone(), window, |this, _, event: &BackendEvent, _, cx| {
            if let BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) = event {
                let shown = memory_shown(cx);
                if shown != this.memory_shown {
                    this.show_memory(shown, cx);
                }
                this.follow_mcp(cx);
            }
            // Diagnostics follow a schema the server just loaded or a changed choice.
            if let BackendEvent::Ide(IdeEvent::Diagnostics { path, .. }) = event
                && let Some(view) = this.view(cx)
                && &**path == view.read(cx).path.as_path()
                && this.schema.as_ref().is_some_and(|s| s.doc == view.read(cx).doc)
            {
                this.fetch_schema(cx);
            }
            if let BackendEvent::Ide(IdeEvent::McpBackgroundProjectsChanged) = event {
                this.load_background(cx);
            }
            if let BackendEvent::Ide(IdeEvent::Task { id, title, message, fraction, done, cancellable }) = event {
                this.upsert(
                    Task {
                        id: *id,
                        title: title.clone(),
                        message: message.clone(),
                        fraction: *fraction,
                        done: *done,
                        cancellable: *cancellable,
                        shown: false,
                        plugin: None,
                    },
                    cx,
                );
            }
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let python = cx.new(|cx| Interpreters::new(backend.clone(), cx));
        cx.observe(&python, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&python, |this, _, event: &InterpretersEvent, cx| {
            let (level, text) = match event {
                InterpretersEvent::Selected(text) => (Level::Info, text.clone()),
                InterpretersEvent::Failed(text) => (Level::Error, text.clone()),
            };
            this.overlay.update(cx, |o, cx| o.notify(level, text, cx));
        })
        .detach();
        let ruby = cx.new(|cx| Rubies::new(backend.clone(), cx));
        cx.observe(&ruby, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&ruby, |this, _, event: &RubiesEvent, cx| {
            let (level, text) = match event {
                RubiesEvent::Selected(text) => (Level::Info, text.clone()),
                RubiesEvent::Failed(text) => (Level::Error, text.clone()),
            };
            this.overlay.update(cx, |o, cx| o.notify(level, text, cx));
        })
        .detach();
        cx.subscribe_in(&search, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                if let Some(info) = this.schema.as_mut() {
                    info.selected = 0;
                }
                cx.notify();
            }
            InputEvent::PressEnter { .. } if this.open == Some(Item::Schema) => this.pick_selected_schema(window, cx),
            _ => {}
        })
        .detach();
        cx.defer_in(window, |this: &mut Self, _, cx| this.load_background(cx));
        let mut bar = Self {
            mcp: None,
            mcp_poll: None,
            background: Vec::new(),
            background_menu: None,
            plugins: Default::default(),
            widths: Default::default(),
            search,
            workspace,
            editors,
            overlay,
            intel,
            branch,
            python,
            ruby,
            backend,
            tasks: Vec::new(),
            open: None,
            interpreter_at: None,
            more: false,
            venv: None,
            memory_shown: false,
            memory: None,
            machine: Default::default(),
            memory_poll: None,
            collected: 0,
            menu: None,
            schema: None,
            typescript: None,
            typescript_ask: None,
            _subscription: subscription,
            remote: None,
        };
        bar.show_memory(memory_shown(cx), cx);
        bar.follow_mcp(cx);
        bar
    }

    /// Reads the MCP server's state while the settings turn it on. The host applies a setting before it reports the
    /// change, so a server that is off has already stopped and has nothing to tell.
    fn follow_mcp(&mut self, cx: &mut Context<Self>) {
        if !crate::mcp::watched(&self.backend) {
            self.mcp_poll = None;
            if self.mcp.take().is_some() {
                cx.notify();
            }
            return;
        }
        // Started anew when it already runs: another port or a failed start shows at once.
        self.mcp_poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(task) = this.update(cx, |this, cx| crate::mcp::status(&this.backend, cx)) else { break };
                let shown = match task.await {
                    Ok(s) if s.running => s.port.map(Ok),
                    Ok(s) => s.error.map(Err),
                    Err(_) => None,
                };
                if this
                    .update(cx, |this, cx| {
                        if this.mcp != shown {
                            this.mcp = shown;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_secs(2)).await;
            }
        }));
    }

    /// What the MCP widget shows: the port listened on, or why the server is not running though on.
    pub fn mcp(&self) -> Option<&Result<u16, String>> {
        self.mcp.as_ref()
    }

    /// Whether the MCP server's state is being read.
    pub fn follows_mcp(&self) -> bool {
        self.mcp_poll.is_some()
    }

    /// Shows or hides the memory indicator; while shown it reads the memory every few seconds.
    fn show_memory(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.memory_shown = shown;
        self.memory_poll = shown.then(|| {
            cx.spawn(async move |this, cx| {
                loop {
                    let sample = cx.background_executor().spawn(async { crate::memory::sample() }).await;
                    let machine = this.update(cx, |this, cx| {
                        this.backend.call(cx, |host, window| async move {
                            ide_host::ops::host_metrics::host_metrics(&host, &window, false).await
                        })
                    });
                    let Ok(machine) = machine else { return };
                    let machine = machine.await.map(|m| crate::memory::Machine::of(&m)).unwrap_or_default();
                    if this
                        .update(cx, |this, cx| {
                            this.memory = sample;
                            this.machine = machine;
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                    cx.background_executor().timer(crate::memory::INTERVAL).await;
                }
            })
        });
        if !shown {
            self.memory = None;
        }
        cx.notify();
    }

    /// The memory indicator's click: frees what the allocator holds back and reads again.
    pub fn collect_memory(&mut self, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async { crate::memory::collect() });
        cx.spawn(async move |this, cx| {
            let (before, after) = task.await;
            this.update(cx, |this, cx| {
                this.collected += 1;
                if this.memory_shown {
                    this.memory = after.or(this.memory);
                }
                if let (Some(before), Some(after)) = (before, after) {
                    let text = crate::memory::released(before, after);
                    this.overlay.update(cx, |o, cx| o.notify(Level::Info, text, cx));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn memory(&self) -> Option<crate::memory::Sample> {
        self.memory.filter(|_| self.memory_shown)
    }

    /// How many times a click freed memory.
    pub fn collected(&self) -> usize {
        self.collected
    }

    pub fn memory_shown(&self) -> bool {
        self.memory_shown
    }

    /// The status bar menu's "Memory Indicator": shows or hides it and stores `appearance.statusBarWidgets`.
    pub fn toggle_memory_widget(&mut self, cx: &mut Context<Self>) {
        let shown = !self.memory_shown;
        self.menu = None;
        self.show_memory(shown, cx);
        let mut widgets = Backend::appearance(cx).map(|a| a.status_bar_widgets).unwrap_or_default();
        widgets.insert(crate::memory::WIDGET.to_owned(), shown);
        let json = serde_json::to_string(&widgets).unwrap_or_else(|_| "{}".into());
        self.backend
            .call(cx, move |host, w| async move {
                use ide_workspace::SettingsScope::Global;
                ide_host::ops::project::settings_set(&host, &w, Global, "appearance.statusBarWidgets".into(), json)
                    .map(drop)
            })
            .detach();
    }

    pub fn open_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = Some(at);
        cx.notify();
    }

    fn upsert(&mut self, task: Task, cx: &mut Context<Self>) {
        let id = task.id;
        let done = task.done;
        match self.tasks.iter_mut().find(|t| t.id == id) {
            Some(t) => *t = Task { shown: t.shown, ..task },
            None if !done => {
                self.tasks.push(task);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SHOW_DELAY).await;
                    this.update(cx, |this, cx| {
                        if let Some(t) = this.tasks.iter_mut().find(|t| t.id == id && !t.done) {
                            t.shown = true;
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            None => return,
        }
        if done && !self.tasks.iter().any(|t| t.id == id && t.shown) {
            self.tasks.retain(|t| t.id != id);
        } else if done {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DONE_LINGER).await;
                this.update(cx, |this, cx| {
                    this.tasks.retain(|t| !(t.id == id && t.done));
                    if this.tasks.is_empty() && this.open == Some(Item::Tasks) {
                        this.open = None;
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    /// The items plugins show.
    pub fn plugin_list(&self) -> &[crate::plugins::status::Item] {
        self.plugins.list()
    }

    pub fn cancel_first_task(&self) {
        if let Some(task) = self.tasks.first() {
            self.cancel_task(task.id);
        }
    }

    fn cancel_task(&self, id: TaskId) {
        match self.tasks.iter().find(|t| t.id == id).and_then(|t| t.plugin.as_ref()) {
            Some(task) => {
                if let Some(host) = self.backend.plugins() {
                    host.cancel_task(&self.backend.window, task);
                }
            }
            None => {
                ide_host::ops::project::cancel_task(id);
            }
        }
    }

    /// A plugin's task began (`title`), moved on or ended.
    pub(crate) fn plugin_task(&mut self, event: &ide_host::plugins::PluginEvent, cx: &mut Context<Self>) {
        use ide_host::plugins::PluginEvent::{TaskEnded, TaskProgress, TaskStarted};
        let (TaskStarted { task_id, .. } | TaskProgress { task_id, .. } | TaskEnded { task_id, .. }) = event else {
            return;
        };
        let known = self.tasks.iter().find(|t| t.plugin.as_ref() == Some(task_id));
        let mut task = match (event, known) {
            (TaskStarted { title, cancellable, .. }, _) => Task {
                id: TaskId::next(),
                title: title.clone(),
                message: None,
                fraction: None,
                done: false,
                cancellable: *cancellable,
                shown: false,
                plugin: Some(task_id.clone()),
            },
            (_, Some(task)) => task.clone(),
            (_, None) => return,
        };
        match event {
            TaskProgress { done, total, message, .. } => {
                task.message = message.clone();
                task.fraction = total.filter(|t| *t > 0).map(|t| (*done as f32 / t as f32).min(1.));
            }
            TaskEnded { .. } => task.done = true,
            _ => {}
        }
        self.upsert(task, cx);
    }

    pub fn tasks(&self) -> Vec<(String, bool)> {
        self.tasks.iter().filter(|t| t.shown).map(|t| (t.title.clone(), t.done)).collect()
    }

    pub fn open_item(&self) -> Option<Item> {
        self.open
    }

    pub fn toggle(&mut self, item: Item, cx: &mut Context<Self>) {
        self.interpreter_at = None;
        self.open = if self.open == Some(item) { None } else { Some(item) };
        if self.open == Some(Item::Servers) {
            self.ask_typescript_version(cx);
        }
        cx.notify();
    }

    /// Opens the interpreter chooser.
    pub(crate) fn show_interpreters(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.more = false;
        self.interpreter_at = Some(at);
        self.open = Some(Item::Interpreter);
        cx.notify();
    }

    /// The TypeScript version shown in the servers popup, when the active file is served by vtsls.
    pub fn typescript_version(&self) -> Option<&str> {
        self.typescript.as_deref()
    }

    fn ask_typescript_version(&mut self, cx: &mut Context<Self>) {
        self.typescript = None;
        self.typescript_ask = None;
        let Some(view) = self.view(cx).filter(|v| v.read(cx).is_typescript()) else { return };
        let doc = view.read(cx).doc;
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { host.project(&w)?.lsp.typescript_version(doc).await });
        self.typescript_ask = Some(cx.spawn(async move |this, cx| {
            if let Ok(version) = task.await {
                this.update(cx, |this, cx| {
                    this.typescript = Some(version);
                    cx.notify();
                })
                .ok();
            }
        }));
    }

    fn set_bom(&mut self, has_bom: bool, cx: &mut Context<Self>) {
        self.open = None;
        let Some(view) = self.view(cx) else { return };
        let doc = view.read(cx).doc;
        let task = self.backend.call(cx, move |host, w| async move {
            ide_host::ops::doc::commands::doc_set_bom(&host, &w, doc, has_bom).await
        });
        let overlay = self.overlay.clone();
        cx.spawn(async move |_, cx| match task.await {
            Ok(enc) => {
                view.update(cx, |v, cx| {
                    v.has_bom = enc.has_bom;
                    cx.notify();
                });
            }
            Err(e) => overlay
                .update(cx, |o, cx| o.notify(Level::Error, format!("Cannot change the UTF-8 BOM: {}", e.message), cx)),
        })
        .detach();
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_some() | std::mem::take(&mut self.more) {
            cx.notify();
        }
    }

    pub fn interpreters(&self) -> &Entity<Interpreters> {
        &self.python
    }

    /// A Python executable or virtualenv folder picked from disk becomes the project interpreter.
    fn add_interpreter(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Add Interpreter".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.python.update(cx, |p, cx| p.add(path, cx))).ok();
            }
        })
        .detach();
    }

    pub fn rubies(&self) -> &Entity<Rubies> {
        &self.ruby
    }

    /// A `ruby` executable or Ruby install folder picked from disk becomes the project Ruby.
    fn add_ruby(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Add Ruby".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.ruby.update(cx, |r, cx| r.add(path, cx))).ok();
            }
        })
        .detach();
    }

    /// The Create Virtual Environment dialog while it is open.
    pub fn venv_dialog(&self) -> Option<&Entity<crate::venv::VenvDialog>> {
        self.venv.as_ref()
    }

    /// Opens Create Virtual Environment; the environment it creates becomes the project interpreter.
    pub fn create_venv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::venv::{VenvDialog, VenvEvent};
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::component::button::{Button, ButtonVariants as _};
        use gpui_kit::component::dialog::DialogFooter;
        let Some(root) = self.python.read(cx).status().map(|s| s.root.clone()).filter(|r| !r.as_os_str().is_empty())
        else {
            return;
        };
        let (backend, python) = (self.backend.clone(), self.python.clone());
        let dialog = cx.new(|cx| VenvDialog::new(backend, root, python, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &VenvEvent, window, cx| match event {
            VenvEvent::Created(_) => {
                this.venv = None;
                window.close_dialog(cx);
            }
        })
        .detach();
        self.venv = Some(dialog.clone());
        let bar = cx.entity().downgrade();
        window.open_dialog(cx, move |d, _, cx| {
            let (create, cancel, close) = (dialog.clone(), dialog.clone(), bar.clone());
            let busy = dialog.read(cx).busy();
            d.title("Create Virtual Environment")
                .child(dialog.clone())
                .on_close(move |_, _, cx| {
                    cancel.update(cx, |d, cx| d.cancel(cx));
                    close.update(cx, |b, _| b.venv = None).ok();
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("venv-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("venv-create")
                                .primary()
                                .label(if busy { "Creating\u{2026}" } else { "Create" })
                                .on_click(move |_, _, cx| create.update(cx, |d, cx| d.create(cx))),
                        ),
                )
        });
    }

    /// The project settings file, where the interpreter is stored, until the Settings window has its page.
    pub(crate) fn interpreter_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.backend.host.clone();
        let file = host
            .project(&self.backend.window)
            .ok()
            .and_then(|p| p.settings.file(ide_workspace::SettingsScope::Project).map(|f| f.to_path_buf()));
        match file.filter(|f| self.backend.is_file(f)) {
            Some(file) => {
                self.workspace.update(cx, |w, cx| w.open_file(file, None, window, cx)).ok();
            }
            None => self.overlay.update(cx, |o, cx| {
                o.notify(Level::Info, "The project has no settings file yet: choose an interpreter to create it.", cx)
            }),
        }
    }

    /// The table whose rows are in front.
    fn table_view(&self, cx: &App) -> Option<Entity<crate::db::TableView>> {
        let area = self.editors.read(cx);
        area.extra(&area.front_extra()?)?.downcast().ok()
    }

    fn view(&self, cx: &App) -> Option<Entity<DocView>> {
        self.editors.read(cx).active().cloned()
    }

    fn index_pause(&self, task: &Task, pause: Option<bool>) -> Option<bool> {
        if task.done || task.title != "Indexing" {
            return None;
        }
        ide_host::ops::nav::index_pause(&self.backend.host, &self.backend.window, task.id, pause).ok().flatten()
    }

    fn label(&self, item: Item, cx: &App) -> Option<String> {
        let view = self.view(cx);
        let v = view.as_ref().map(|v| v.read(cx));
        match item {
            Item::Tasks => {
                let running: Vec<_> = self.tasks.iter().filter(|t| t.shown && !t.done).collect();
                let current = running.last().copied().or(self.tasks.iter().rfind(|t| t.shown))?;
                let more = running.len().saturating_sub(1);
                let title =
                    if self.index_pause(current, None) == Some(true) { "Indexing paused" } else { &current.title };
                Some(if more > 0 { format!("{title} +{more}") } else { title.to_string() })
            }
            Item::Caret => v.map(|v| {
                let c = v.cursor(cx);
                format!("{}:{}", c.line + 1, c.character + 1)
            }),
            Item::LineEnding => v.map(|v| match v.line_ending.as_str() {
                "crLf" => "CRLF".to_owned(),
                other => other.to_uppercase(),
            }),
            Item::Encoding => v.map(|v| {
                let lower = v.encoding.to_lowercase();
                let name = ENCODINGS
                    .iter()
                    .find(|(k, _)| *k == lower)
                    .map_or_else(|| v.encoding.clone(), |(_, l)| (*l).to_owned());
                if v.has_bom { format!("{name} BOM") } else { name }
            }),
            Item::Indent => {
                v.map(|v| crate::outline::indent_label(v.indent.tab_size.min(255) as u8, v.indent.insert_spaces))
            }
            Item::Schema => {
                let v = v?;
                let info = self.schema.as_ref().filter(|s| s.doc == v.doc && has_schemas(&v.language))?;
                info.label.clone()
            }
            Item::ReadOnly => v.map(|_| String::new()),
            Item::Servers => Some(String::new()),
            Item::Memory => self.memory().map(|m| match self.machine.label() {
                machine if machine.is_empty() => m.label(),
                machine => format!("{} \u{b7} {machine}", m.label()),
            }),
            Item::Vim => crate::vim::status(cx),
            Item::Branch => (self.branch.read(cx).git().read(cx).repo == crate::git::RepoState::Repo).then(String::new),
            Item::SourceSet => v.and_then(|v| crate::kmp::source_set(&v.path)).map(|(_, set)| set),
            Item::Interpreter => {
                let python = self.python.read(cx);
                python.status().map(|s| s.label(&python.hidden()))
            }
            Item::Ruby => self.ruby.read(cx).status().map(|s| s.label()),
            Item::Remote => self.remote.as_ref().map(|s| s.read(cx).status()),
        }
    }

    /// The width the branch widget takes: padding, gap and icon of its button around the measured name.
    pub fn branch_width(&self, window: &Window, cx: &App) -> f32 {
        let info = self.branch.read(cx).git().read(cx).info.clone().unwrap_or_default();
        let mut label = info.head.unwrap_or_else(|| "detached HEAD".into());
        if info.ahead > 0 {
            label.push_str(&format!(" \u{2191}{}", info.ahead));
        }
        if info.behind > 0 {
            label.push_str(&format!(" \u{2193}{}", info.behind));
        }
        self.text_width(&label, window) + 16. + 6. + f32::from(crate::theme::metrics::ICON)
    }

    /// The width the text takes in the font of the last frame.
    fn text_width(&self, text: &str, window: &Window) -> f32 {
        self.widths.borrow_mut().of(text, |font, size| text_width(window, text, font, size))
    }

    fn width(&self, item: Item, label: &str, window: &Window, cx: &App) -> f32 {
        match item {
            Item::ReadOnly | Item::Servers => 30.,
            Item::Branch => self.branch_width(window, cx),
            Item::Interpreter if self.python.read(cx).status().is_some_and(|s| s.warns()) => {
                self.text_width(label, window) + 16. + 6. + 14.
            }
            Item::Ruby if self.ruby.read(cx).status().is_some_and(|s| s.warns()) => {
                self.text_width(label, window) + 16. + 6. + 14.
            }
            _ => self.text_width(label, window) + 16.,
        }
    }

    fn set_line_ending(&mut self, ending: LineEnding, cx: &mut Context<Self>) {
        self.open = None;
        let Some(view) = self.view(cx) else { return };
        let doc = view.read(cx).doc;
        let task = self.backend.call(cx, move |host, w| async move {
            ide_host::ops::doc::commands::doc_set_line_ending(&host, &w, doc, ending).await
        });
        let (target, overlay) = (view.downgrade(), self.overlay.clone());
        cx.spawn(async move |_, cx| match task.await {
            Ok(()) => {
                target
                    .update(cx, |v, cx| {
                        v.line_ending = ending.name().to_owned();
                        cx.notify();
                    })
                    .ok();
            }
            Err(e) => overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx)),
        })
        .detach();
        cx.notify();
    }

    fn choose_encoding(
        &mut self,
        value: &'static str,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = None;
        cx.notify();
        let Some(view) = self.view(cx) else { return };
        let (doc, dirty, read_only, same) = {
            let v = view.read(cx);
            (v.doc, v.is_dirty(), v.read_only, v.encoding.eq_ignore_ascii_case(value))
        };
        if same {
            return;
        }
        let apply = |reload: bool, label: &'static str| {
            let backend = self.backend.clone();
            let overlay = self.overlay.clone();
            let target = view.downgrade();
            move |_: &mut Window, cx: &mut App| {
                let task = backend.call(cx, move |host, w| async move {
                    ide_host::ops::doc::commands::doc_set_encoding(&host, &w, doc, value.to_owned(), reload).await
                });
                let target = target.clone();
                cx.spawn(async move |cx| match task.await {
                    Ok(enc) => {
                        target
                            .update(cx, |v, cx| {
                                v.encoding = enc.encoding;
                                cx.notify();
                            })
                            .ok();
                    }
                    Err(e) => overlay.update(cx, |o, cx| {
                        o.notify(Level::Error, format!("Cannot change the encoding to {label}: {}", e.message), cx)
                    }),
                })
                .detach();
            }
        };
        let mut choices = Vec::new();
        if !dirty {
            let reload = apply(true, label);
            choices.push(Choice::new("Reload", move |_, window, cx| reload(window, cx)).primary());
        }
        if !read_only {
            let convert = apply(false, label);
            choices.push(Choice::new("Convert", move |_, window, cx| convert(window, cx)));
        }
        choices.push(Choice::cancel());
        let prompt = Prompt {
            title: "Change File Encoding".into(),
            body: crate::locale::message(
                "Use {encoding} for this file?\nReload reads the file again. Convert keeps the current text and changes its encoding on save.",
                "encoding",
                label,
            ),
            input: None,
            choices,
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Asks the YAML or JSON server for the schemas of the active document when it is a new one.
    fn follow_schema(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.view(cx) else { return };
        let (doc, checked) = {
            let v = view.read(cx);
            (v.doc, has_schemas(&v.language))
        };
        if !checked {
            if let Some(info) = self.schema.as_mut() {
                info.away = true;
            }
            return;
        }
        match self.schema.as_mut() {
            // Back from another kind of tab: the label is asked again, kept until the answer.
            Some(info) if info.doc == doc && info.away => {
                info.away = false;
                info.tries = 0;
            }
            Some(info) if info.doc == doc => return,
            _ => {
                let info =
                    SchemaInfo { doc, label: None, all: Vec::new(), chosen: None, tries: 0, away: false, selected: 0 };
                self.schema = Some(info);
            }
        }
        self.fetch_schema(cx);
    }

    fn fetch_schema(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = self.schema.as_ref().map(|s| s.doc) else { return };
        let task = self
            .backend
            .call(cx, move |host, w| async move { ide_host::ops::yaml::schemas(&host, &w, doc, false).await });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let retry = this
                .update(cx, |this, cx| {
                    let Some(info) = this.schema.as_mut().filter(|s| s.doc == doc) else { return false };
                    match found {
                        Ok(Some(schemas)) => {
                            info.label = Some(schema_label(&schemas));
                            cx.notify();
                            false
                        }
                        // The server is not running yet.
                        Ok(None) if info.tries < SCHEMA_TRIES => {
                            info.tries += 1;
                            true
                        }
                        _ => false,
                    }
                })
                .unwrap_or(false);
            if retry {
                cx.background_executor().timer(SCHEMA_RETRY).await;
                this.update(cx, |this, cx| this.fetch_schema(cx)).ok();
            }
        })
        .detach();
    }

    /// Reads every schema and the file's own choice for the popup.
    fn open_schemas(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.view(cx) else { return };
        let (doc, path) = {
            let v = view.read(cx);
            (v.doc, v.path.clone())
        };
        self.search.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        self.toggle(Item::Schema, cx);
        if self.open != Some(Item::Schema) {
            return;
        }
        if let Some(info) = self.schema.as_mut() {
            info.selected = 0;
        }
        let task = self.backend.call(cx, move |host, w| async move {
            let chosen = ide_host::ops::yaml::chosen_schema(&host, &w, &path);
            let all = ide_host::ops::yaml::schemas(&host, &w, doc, true).await?.unwrap_or_default();
            Ok((all, chosen))
        });
        cx.spawn(async move |this, cx| {
            if let Ok((all, chosen)) = task.await {
                this.update(cx, |this, cx| {
                    if let Some(info) = this.schema.as_mut().filter(|s| s.doc == doc) {
                        info.all = all;
                        info.chosen = chosen;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Moves the schema popup's selection by `by` rows, wrapping around.
    fn step_schema(&mut self, by: isize, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().to_string();
        let Some(info) = self.schema.as_mut() else { return };
        let count = schema_rows(info, &query).0.len();
        if count > 0 {
            info.selected = (info.selected as isize + by).rem_euclid(count as isize) as usize;
            cx.notify();
        }
    }

    /// Enter in the schema popup: the selected row's schema, then back to the editor.
    fn pick_selected_schema(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value().to_string();
        let Some(info) = self.schema.as_ref() else { return };
        let (rows, _) = schema_rows(info, &query);
        if let Some(row) = rows.into_iter().nth(info.selected) {
            self.pick_schema(row.choice, window, cx);
        }
    }

    fn pick_schema(&mut self, choice: SchemaChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_schema(choice, cx);
        if let Some(view) = self.view(cx) {
            let state = view.read(cx).state.clone();
            state.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    fn choose_schema(&mut self, choice: SchemaChoice, cx: &mut Context<Self>) {
        self.open = None;
        cx.notify();
        let Some(view) = self.view(cx) else { return };
        let path = view.read(cx).path.clone();
        let task = self
            .backend
            .call(cx, move |host, w| async move { ide_host::ops::yaml::choose_schema(&host, &w, &path, choice) });
        let overlay = self.overlay.clone();
        cx.spawn(async move |this, cx| match task.await {
            // The server reads its settings again; the widget follows its next diagnostics.
            Ok(()) => {
                cx.background_executor().timer(SCHEMA_RETRY).await;
                this.update(cx, |this, cx| this.fetch_schema(cx)).ok();
            }
            Err(e) => overlay.update(cx, |o, cx| {
                o.notify(Level::Error, format!("Cannot change the JSON schema: {}", e.message), cx)
            }),
        })
        .detach();
    }

    fn set_indent(&mut self, indent: Indent, cx: &mut Context<Self>) {
        self.open = None;
        if let Some(view) = self.view(cx) {
            view.update(cx, |v, cx| v.set_indent(indent, cx));
        }
        cx.notify();
    }

    fn toggle_read_only(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.view(cx) else { return };
        let (path, read_only) = {
            let v = view.read(cx);
            (v.path.clone(), v.read_only)
        };
        let backend = self.backend.clone();
        let target = view.downgrade();
        let editors = self.editors.downgrade();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let prompt = Prompt {
            title: if read_only { "Make file writable?" } else { "Make file read-only?" }.into(),
            body: name,
            input: None,
            choices: vec![
                Choice::new(if read_only { "Make Writable" } else { "Make Read-only" }, move |_, _, cx| {
                    let p = path.clone();
                    let task = backend.call(cx, move |host, w| async move {
                        ide_host::ops::fs::fs_set_writable(&host, &w, p, read_only).await
                    });
                    let (target, editors) = (target.clone(), editors.clone());
                    cx.spawn(async move |cx| {
                        if let Ok(now) = task.await {
                            let Ok(doc) = target.update(cx, |v, _| v.doc) else { return };
                            let views = editors
                                .update(cx, |e, _| e.views().into_iter().chain(e.diff_views()).collect::<Vec<_>>())
                                .unwrap_or_default();
                            for v in views {
                                v.update(cx, |v, cx| {
                                    if v.doc == doc {
                                        v.set_read_only(now, cx)
                                    }
                                });
                            }
                            target.update(cx, |v, cx| v.set_read_only(now, cx)).ok();
                        }
                    })
                    .detach();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn button(&self, item: Item, label: String, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = *theme::palette(cx);
        let read_only = self.view(cx).is_some_and(|v| v.read(cx).read_only);
        div()
            .id(("status", item as usize))
            .debug_selector(move || format!("status-{}", item.name()))
            .h(px(22.))
            .px(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .gap(px(6.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(self.open == Some(item), |d| d.bg(p.hover))
            .hover(|d| d.bg(p.hover))
            .when(item == Item::ReadOnly, |d| {
                d.child(div().when(!read_only, |d| d.opacity(0.45)).child(icons::icon("lock", px(14.), cx)))
            })
            .when(item == Item::Tasks, |d| {
                let current =
                    self.tasks.iter().rev().find(|t| t.shown && !t.done).or(self.tasks.iter().rfind(|t| t.shown));
                let fraction = current.map_or(0., |t| if t.done { 1. } else { t.fraction.unwrap_or(0.) });
                d.child(div().child(label.clone())).child(progress(fraction, px(80.), &p))
            })
            .when(item == Item::Servers, |d| {
                let (errors, warnings) = crate::problems::counts(self.intel.read(cx));
                let (name, tint) = match (errors, warnings) {
                    (0, 0) => ("check", None),
                    (0, _) => ("warning", Some(p.warning)),
                    _ => ("error", Some(p.wave_error)),
                };
                d.child(icons::icon_tinted(name, px(14.), tint, cx))
            })
            .when(item == Item::Interpreter, |d| {
                let status = self.python.read(cx).status().cloned().unwrap_or_default();
                d.when(status.warns(), |d| d.child(icons::icon_tinted("warning", px(14.), Some(p.warning), cx)))
                    .tooltip(theme::tooltip(status.tooltip()))
            })
            .when(item == Item::Ruby, |d| {
                let status = self.ruby.read(cx).status().cloned().unwrap_or_default();
                d.when(status.warns(), |d| d.child(icons::icon_tinted("warning", px(14.), Some(p.warning), cx)))
                    .tooltip(theme::tooltip(status.tooltip()))
            })
            .when(!matches!(item, Item::ReadOnly | Item::Tasks | Item::Servers), |d| d.child(label))
            .when_some(self.memory().filter(|_| item == Item::Memory), |d, m| {
                let machine = self.machine.tooltip();
                let machine = if machine.is_empty() { machine } else { format!("{machine}\n") };
                d.tooltip(theme::tooltip(format!("{machine}{}", m.tooltip())))
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| match item {
                Item::Interpreter if this.open != Some(item) => this.show_interpreters(event.position(), cx),
                Item::Caret => {
                    this.close(cx);
                    let ws = this.workspace.clone();
                    window.defer(cx, move |window, cx| {
                        ws.update(cx, |w, cx| w.quick_open(Mode::Line, window, cx)).ok();
                    });
                }
                Item::ReadOnly => this.toggle_read_only(window, cx),
                Item::SourceSet => {}
                Item::Memory => this.collect_memory(cx),
                Item::Vim => {}
                Item::Remote => {
                    this.close(cx);
                    this.intel.update(cx, |i, cx| i.show(ToolId::Ports, cx));
                }
                Item::Encoding => {
                    this.search.update(cx, |s, cx| {
                        s.set_value("", window, cx);
                        s.focus(window, cx);
                    });
                    this.toggle(item, cx)
                }
                Item::Schema => this.open_schemas(window, cx),
                _ => this.toggle(item, cx),
            }))
    }

    fn popup(&self, item: Item, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let view = self.view(cx);
        let v = view.as_ref().map(|v| v.read(cx));
        let frame = |width: f32, cx: &mut Context<Self>| {
            let surface = if item == Item::Interpreter && self.interpreter_at.is_some() {
                crate::titlebar::popup_surface("status-popup", px(width), cx)
            } else {
                popup_frame("status-popup", true, px(width), cx)
            };
            surface
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
                .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, _, cx| this.close(cx)))
        };
        let row = |id: String, text: String, checked: bool, cx: &App| {
            let sel = id.clone();
            popup_row(SharedString::from(id), Some(if checked { "check" } else { "" }), text, None, cx)
                .debug_selector(move || sel.clone())
        };
        Some(match item {
            Item::Memory | Item::Vim | Item::Remote => return None,
            Item::Servers => {
                let is_typescript = self.view(cx).is_some_and(|v| v.read(cx).is_typescript());
                let (errors, warnings) = crate::problems::counts(self.intel.read(cx));
                let servers = self.intel.read(cx).server_lines();
                frame(260., cx)
                    .child(
                        row("servers-problems".into(), format!("{errors} errors, {warnings} warnings"), false, cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close(cx);
                                this.intel.update(cx, |i, cx| i.show(ToolId::Problems, cx));
                            })),
                    )
                    .child(
                        row("servers-console".into(), crate::locale::text("LSP Console").to_string(), false, cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close(cx);
                                this.intel.update(cx, |i, cx| i.show(ToolId::LspConsole, cx));
                            })),
                    )
                    .children(servers.into_iter().enumerate().map(|(i, text)| {
                        div()
                            .id(("server", i))
                            .debug_selector(move || format!("server-{i}"))
                            .px(px(8.))
                            .py(px(4.))
                            .child(text)
                    }))
                    .when(is_typescript, |d| {
                        let version = match &self.typescript {
                            Some(version) => format!("TypeScript {version}"),
                            None => "TypeScript".to_owned(),
                        };
                        d.child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child(version))
                            .child(
                                row("servers-ts-restart".into(), "Restart TypeScript Service".into(), false, cx)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close(cx);
                                        if let Some(view) = this.view(cx) {
                                            view.update(cx, |v, cx| v.restart_typescript(window, cx));
                                        }
                                    })),
                            )
                            .child(row("servers-ts-log".into(), "Open TS Server Log".into(), false, cx).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.close(cx);
                                    if let Some(view) = this.view(cx) {
                                        view.update(cx, |v, cx| {
                                            v.open_typescript_file(
                                                ide_lsp::types::TypeScriptFile::ServerLog,
                                                window,
                                                cx,
                                            )
                                        });
                                    }
                                }),
                            ))
                    })
                    .into_any_element()
            }
            Item::LineEnding => {
                let current = v?.line_ending.clone();
                let frame = frame(240., cx);
                frame
                    .children(LINE_ENDINGS.iter().map(|(id, text, ending)| {
                        let ending = *ending;
                        row(format!("eol-{id}"), (*text).into(), current == ending.name(), cx)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_line_ending(ending, cx)))
                    }))
                    .into_any_element()
            }
            Item::Encoding => {
                let current = v?.encoding.to_lowercase();
                let read_only = v?.read_only;
                let query = self.search.read(cx).value().trim().to_lowercase();
                let has_bom = v?.has_bom;
                let frame = frame(240., cx)
                    .child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("Change File Encoding"))
                    .child(div().px(px(8.)).pb(px(4.)).child(Input::new(&self.search)));
                frame
                    .children(ENCODINGS.iter().filter(|(_, text)| text.to_lowercase().contains(&query)).map(
                        |(value, text)| {
                            let (value, text) = (*value, *text);
                            row(format!("enc-{value}"), text.into(), current == value, cx).on_click(
                                cx.listener(move |this, _, window, cx| this.choose_encoding(value, text, window, cx)),
                            )
                        },
                    ))
                    .children((current == "utf-8" && !read_only).then(|| {
                        row(
                            "enc-bom".into(),
                            if has_bom { "Remove UTF-8 BOM" } else { "Add UTF-8 BOM" }.into(),
                            false,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.set_bom(!has_bom, cx)))
                    }))
                    .into_any_element()
            }
            Item::Indent => {
                let indent = v?.indent;
                let mut choices: Vec<(String, Indent)> = [2usize, 4, 8]
                    .into_iter()
                    .chain(indent.insert_spaces.then_some(indent.tab_size))
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .map(|w| (format!("{w} spaces"), Indent { tab_size: w, insert_spaces: true, indent_size: None }))
                    .collect();
                choices.push((
                    format!("Tab ({})", indent.tab_size),
                    Indent { tab_size: indent.tab_size, insert_spaces: false, indent_size: None },
                ));
                frame(200., cx)
                    .children(choices.into_iter().map(|(text, to)| {
                        let checked = to.insert_spaces == indent.insert_spaces && to.tab_size == indent.tab_size;
                        row(
                            format!("indent-{}-{}", if to.insert_spaces { "s" } else { "t" }, to.tab_size),
                            text,
                            checked,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.set_indent(to, cx)))
                    }))
                    .into_any_element()
            }
            Item::Schema => {
                let info = self.schema.as_ref().filter(|s| Some(s.doc) == v.map(|v| v.doc))?;
                let (rows, more) = schema_rows(info, &self.search.read(cx).value());
                let fixed = if info.chosen.is_some() { 2 } else { 1 };
                let selected = info.selected;
                let mut list = Vec::with_capacity(rows.len() + 1);
                for (i, r) in rows.into_iter().enumerate() {
                    if i == fixed {
                        list.push(popup_rule(cx).into_any_element());
                    }
                    let choice = r.choice;
                    list.push(
                        row(r.id, r.label, r.checked, cx)
                            .when(i == selected, |d| d.bg(p.selected))
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.pick_schema(choice.clone(), window, cx)),
                            )
                            .into_any_element(),
                    );
                }
                frame(320., cx)
                    .key_context("QuickOpen")
                    .on_action(cx.listener(|this, _: &crate::quick::QuickUp, _, cx| this.step_schema(-1, cx)))
                    .on_action(cx.listener(|this, _: &crate::quick::QuickDown, _, cx| this.step_schema(1, cx)))
                    .on_action(cx.listener(|this, _: &crate::quick::QuickClose, _, cx| this.close(cx)))
                    .child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("JSON Schema"))
                    .child(div().px(px(8.)).pb(px(4.)).child(Input::new(&self.search)))
                    .children(list)
                    .when(more > 0, |d| {
                        d.child(
                            div()
                                .px(px(8.))
                                .py(px(4.))
                                .text_color(p.fg_muted)
                                .child(format!("{more} more: type to filter")),
                        )
                    })
                    .into_any_element()
            }
            Item::Tasks => {
                let rows: Vec<_> = self
                    .tasks
                    .iter()
                    .filter(|t| t.shown)
                    .map(|t| {
                        let id = t.id;
                        let fraction = if t.done { 1. } else { t.fraction.unwrap_or(0.) };
                        div()
                            .px(px(8.))
                            .py(px(4.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().child(t.title.clone()))
                            .children(
                                t.message
                                    .clone()
                                    .map(|m| div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(m)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(progress(fraction, px(180.), &p))
                                    .children(t.fraction.map(|f| {
                                        div().text_color(p.fg_muted).child(format!("{}%", (f * 100.).round()))
                                    }))
                                    .children(self.index_pause(t, None).map(|paused| {
                                        div()
                                            .id("index-pause")
                                            .debug_selector(|| "index-pause".to_owned())
                                            .cursor_pointer()
                                            .text_color(p.accent)
                                            .child(if paused { "Resume" } else { "Pause" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(task) = this.tasks.iter().find(|task| task.id == id) {
                                                    this.index_pause(task, Some(!paused));
                                                    cx.notify();
                                                }
                                            }))
                                    }))
                                    .when(t.cancellable && !t.done, |d| {
                                        d.child(
                                            div()
                                                .id(SharedString::from(format!("task-cancel-{id:?}")))
                                                .debug_selector(move || format!("task-cancel-{id:?}"))
                                                .cursor_pointer()
                                                .child(icons::icon("stop", px(14.), cx))
                                                .tooltip(theme::tooltip("Cancel"))
                                                .on_click(cx.listener(move |this, _, _, _| this.cancel_task(id))),
                                        )
                                    }),
                            )
                    })
                    .collect();
                let empty = rows.is_empty();
                frame(320., cx)
                    .child(div().px(px(8.)).py(px(4.)).font_weight(FontWeight::MEDIUM).child("Background Tasks"))
                    .child(popup_rule(cx))
                    .children(rows)
                    .when(empty, |d| {
                        d.child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("No background tasks"))
                    })
                    .into_any_element()
            }
            Item::Caret | Item::ReadOnly | Item::Branch | Item::SourceSet => return None,
            Item::Interpreter => {
                let python = self.python.read(cx);
                let status = python.status()?.clone();
                let choices = status.choices(&python.hidden());
                frame(300., cx)
                    .child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("Python Interpreter"))
                    .children(choices.into_iter().enumerate().map(|(i, c)| {
                        let checked = status.is_current(&c);
                        let path = c.path.clone();
                        popup_row(
                            SharedString::from(format!("python-interpreter-{i}")),
                            Some(if checked { "check" } else { "" }),
                            c.name,
                            c.detail,
                            cx,
                        )
                        .debug_selector(move || format!("python-interpreter-{i}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close(cx);
                            let path = path.clone();
                            this.python.update(cx, |p, cx| p.select(path, cx));
                        }))
                    }))
                    .child(popup_rule(cx))
                    .child(row("python-add".into(), "Add Interpreter\u{2026}".into(), false, cx).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.close(cx);
                            this.add_interpreter(cx);
                        },
                    )))
                    .child(
                        row("python-create-venv".into(), "Create Virtual Environment\u{2026}".into(), false, cx)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close(cx);
                                this.create_venv(window, cx);
                            })),
                    )
                    .child(row("python-settings".into(), "Interpreter Settings\u{2026}".into(), false, cx).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.close(cx);
                            this.interpreter_settings(window, cx);
                        }),
                    ))
                    .child(row("python-packages".into(), "Manage Packages\u{2026}".into(), false, cx).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.close(cx);
                            let tool = crate::workspace::ToolId::PythonPackages;
                            this.workspace.update(cx, |w, cx| w.open_tool(tool, window, cx)).ok();
                        }),
                    ))
                    .into_any_element()
            }
            Item::Ruby => {
                let status = self.ruby.read(cx).status()?.clone();
                frame(300., cx)
                    .child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("Project Ruby"))
                    .children(status.choices().into_iter().enumerate().map(|(i, c)| {
                        let checked = status.is_current(&c);
                        let path = c.path.clone();
                        popup_row(
                            SharedString::from(format!("ruby-interpreter-{i}")),
                            Some(if checked { "check" } else { "" }),
                            c.name,
                            c.detail,
                            cx,
                        )
                        .debug_selector(move || format!("ruby-interpreter-{i}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close(cx);
                            let path = path.clone();
                            this.ruby.update(cx, |r, cx| r.select(path, cx));
                        }))
                    }))
                    .child(popup_rule(cx))
                    .child(row("ruby-add".into(), "Add Ruby\u{2026}".into(), false, cx).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.close(cx);
                            this.add_ruby(cx);
                        },
                    )))
                    .into_any_element()
            }
        })
    }
}

fn text_width(window: &Window, text: &str, font: Font, size: Pixels) -> f32 {
    let run = TextRun {
        len: text.len(),
        font,
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    f32::from(window.text_system().shape_line(text.to_owned().into(), size, &[run], None).width)
}

fn progress(fraction: f32, width: Pixels, p: &theme::Palette) -> Div {
    div()
        .w(width)
        .h(px(4.))
        .flex_none()
        .rounded(px(2.))
        .bg(p.border)
        .child(div().h_full().w(width * fraction.clamp(0., 1.)).rounded(px(2.)).bg(p.accent))
}

/// The widget's text for the schemas a document is validated with.
fn schema_label(schemas: &[YamlSchema]) -> String {
    match schemas {
        [] => "No JSON schema".to_owned(),
        [one] => format!("Schema: {}", one.label()),
        [first, rest @ ..] => format!("Schema: {} +{}", first.label(), rest.len()),
    }
}

impl Render for StatusBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _render = gpui_kit::frame_trace::stage("status_bar");
        self.follow_schema(cx);
        let p = *theme::palette(cx);
        let view = self.view(cx);
        let root = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        let restricted = self.workspace.read_with(cx, |w, _| w.project().is_some_and(|p| !p.trusted)).unwrap_or(false);
        self.python.update(cx, |py, cx| py.sync(root.as_deref(), !restricted, cx));
        self.ruby.update(cx, |r, cx| r.sync(root.as_deref(), !restricted, cx));
        let crumbs = match &view {
            Some(v) => crate::deco_ui::crumbs(v.read(cx), root.as_deref(), cx),
            None => self.table_view(cx).map(|t| t.read(cx).crumbs()).unwrap_or_default(),
        };
        self.widths.borrow_mut().follow(window.text_style().font(), metrics::fs_ui());
        let crumb_width: f32 = crumbs.iter().map(|c| self.text_width(&c.label, window) + 36.).sum();
        let last = crumbs.len().saturating_sub(1);
        let crumb_row = div().flex().flex_row().items_center().flex_none().gap(px(2.)).children(
            crumbs.into_iter().enumerate().map(|(i, c)| {
                let (at, node) = (c.at, c.node);
                div()
                    .id(("crumb", i))
                    .debug_selector(move || format!("crumb-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .px(px(4.))
                    .rounded(metrics::control_radius())
                    .when(at.is_some() || node.is_some(), |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                    .when_some(node, |d, node| {
                        d.on_click(cx.listener(move |this, _, window, cx| {
                            let node = node.clone();
                            let show = |w: &mut Workspace, cx: &mut Context<Workspace>| {
                                w.open_tool(crate::workspace::ToolId::Database, window, cx);
                                w.database_panel().update(cx, |d, cx| d.reveal(node, cx));
                            };
                            this.workspace.update(cx, show).ok();
                        }))
                    })
                    .when_some(at, |d, at| {
                        d.on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(v) = this.view(cx) {
                                v.update(cx, |v, cx| v.goto(at, window, cx));
                            }
                        }))
                    })
                    .when(i > 0, |d| d.child(icons::icon("chevron-right", px(12.), cx)))
                    .child(icons::icon(c.icon, px(14.), cx))
                    .child(div().when(i == last, |d| d.text_color(p.fg)).child(c.label))
            }),
        );
        let unread = self.overlay.read(cx).unread();
        let bell = div()
            .id("notifications-bell")
            .debug_selector(|| "notifications-bell".into())
            .relative()
            .flex_none()
            .cursor_pointer()
            .child(icons::icon("bell", px(14.), cx))
            .when(unread > 0, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(-4.))
                        .right(px(-6.))
                        .px(px(3.))
                        .rounded(px(6.))
                        .bg(p.accent)
                        .text_color(p.on_accent)
                        .text_size(px(9.))
                        .child(unread.to_string()),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.overlay.update(cx, |o, cx| o.toggle_log(cx))),
            );
        let labelled: Vec<(Item, String)> =
            Item::ALL.into_iter().filter_map(|i| Some((i, self.label(i, cx)?))).collect();
        let widths: Vec<(Item, f32)> = labelled.iter().map(|(i, l)| (*i, self.width(*i, l, window, cx))).collect();
        let available = f32::from(window.viewport_size().width) - crumb_width - 140.;
        let hidden = overflowing(&widths, available, 4., 30.);
        let interpreter_popup = self.interpreter_at.filter(|_| self.open == Some(Item::Interpreter)).and_then(|at| {
            let menu = self.popup(Item::Interpreter, cx)?;
            Some(deferred(
                anchored()
                    .attach(Bounds::new(at, Size::default()), Anchor::BottomLeft)
                    .offset(point(px(0.), px(8.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(menu),
            ).with_priority(2))
        });
        let mut shown = Vec::new();
        let mut overflow = Vec::new();
        for (item, label) in labelled {
            let button = self.button(item, label, cx);
            let popup = (self.open == Some(item) && interpreter_popup.is_none()).then(|| self.popup(item, cx)).flatten();
            let element = if item == Item::Branch {
                self.branch.clone().into_any_element()
            } else {
                div().relative().flex_none().child(button).children(popup.map(deferred)).into_any_element()
            };
            if hidden.contains(&item) {
                overflow.push(element);
            } else {
                shown.push(element);
            }
        }
        let more = (!overflow.is_empty()).then(|| {
            div()
                .relative()
                .flex_none()
                .child(
                    div()
                        .id("status-more")
                        .debug_selector(|| "status-more".into())
                        .h(px(22.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(metrics::control_radius())
                        .cursor_pointer()
                        .hover(|d| d.bg(p.hover))
                        .child("\u{2026}")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.more = !this.more;
                            cx.notify();
                        })),
                )
                .when(self.more, |d| {
                    d.child(deferred(
                        popup_frame("status-more-popup", true, px(260.), cx)
                            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
                            .items_start()
                            .children(overflow),
                    ))
                })
        });
        let menu = self.menu.map(|at| {
            let me = cx.entity();
            let (pick, close) = (me.clone(), me);
            crate::ctxpop::menu(
                "status-menu",
                at,
                &[crate::ctxpop::Row::item(0, "Memory Indicator").active(self.memory_shown)],
                move |_| {
                    let bar = pick.clone();
                    Box::new(move |_, _, cx| bar.update(cx, |b, cx| b.toggle_memory_widget(cx)))
                },
                move |_, cx| {
                    close.update(cx, |b, cx| {
                        b.menu = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .id("status-bar")
            .debug_selector(|| "status-bar".into())
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, e: &MouseDownEvent, _, cx| this.open_menu(e.position, cx)),
            )
            .children(menu)
            .children(interpreter_popup)
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .h(metrics::statusbar())
            .px(px(10.))
            .gap(px(4.))
            .text_size(metrics::fs_ui())
            .text_color(p.fg_muted)
            .child(crumb_row)
            .children(self.plugin_items(crate::plugins::status::Side::Left, cx))
            .child(div().flex_1().min_w_0())
            .children(restricted.then(|| {
                div().px(px(4.)).flex_none().text_color(p.warning).child(crate::locale::text("Restricted mode"))
            }))
            .children(self.agents(cx))
            .children(self.background_item(cx))
            .children(self.background_menu(cx))
            .children(self.mcp.clone().map(|state| {
                let (label, tip) = match state {
                    Ok(port) => ("MCP".to_owned(), format!("MCP server: listening on port {port}. Click to stop it.")),
                    Err(e) => ("MCP".to_owned(), format!("MCP server is not running: {e}")),
                };
                let failed = self.mcp.as_ref().is_some_and(Result::is_err);
                div()
                    .id("status-mcp")
                    .debug_selector(|| "status-mcp".into())
                    .h(px(22.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .flex_none()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .when(failed, |d| d.text_color(p.warning))
                    .tooltip(theme::tooltip(tip))
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.workspace.update(cx, |w, cx| w.toggle_mcp_server(cx)).ok();
                    }))
            }))
            .children(self.plugin_items(crate::plugins::status::Side::Right, cx))
            .children(self.plugin_item_menu(cx))
            .children(more)
            .children(shown)
            .child(bell)
    }
}

impl StatusBar {
    /// Reads the projects the MCP server holds without a window.
    pub fn load_background(&mut self, cx: &mut Context<Self>) {
        let task = crate::mcp::background_projects(&self.backend, cx);
        cx.spawn(async move |this, cx| {
            let Ok(list) = task.await else { return };
            this.update(cx, |this, cx| {
                if list.is_empty() {
                    this.background_menu = None;
                }
                this.background = list;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// How many projects the MCP server serves without a window (`BackgroundStatus.tsx`); a click lists them.
    fn background_item(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if self.background.is_empty() {
            return None;
        }
        let p = *theme::palette(cx);
        let count = self.background.len();
        Some(
            div()
                .id("status-mcp-background")
                .debug_selector(|| "status-mcp-background".into())
                .h(px(22.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(4.))
                .flex_none()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .tooltip(theme::tooltip("Projects the MCP server holds open without a window".to_owned()))
                .child(icons::icon("layers", px(14.), cx))
                .child(count.to_string())
                .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                    this.background_menu = match this.background_menu {
                        Some(_) => None,
                        None => Some(e.position()),
                    };
                    cx.notify();
                })),
        )
    }

    fn background_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.background_menu?;
        let n = self.background.len();
        let mut rows: Vec<crate::ctxpop::Row> = self
            .background
            .iter()
            .enumerate()
            .map(|(i, project)| {
                let name = project
                    .root
                    .0
                    .file_name()
                    .map_or_else(|| project.root.0.display().to_string(), |n| n.to_string_lossy().into_owned());
                crate::ctxpop::Row::item(i, format!("Unload {name}")).hint(&background_state(project))
            })
            .collect();
        rows.push(crate::ctxpop::Row::Sep);
        rows.push(crate::ctxpop::Row::item(n, "Unload All"));
        let roots: Vec<ide_core::IpcPath> = self.background.iter().map(|p| p.root.clone()).collect();
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            crate::ctxpop::menu(
                "status-mcp-background-menu",
                at,
                &rows,
                move |item| {
                    let (bar, roots) = (pick.clone(), roots.clone());
                    Box::new(move |_, _, cx| {
                        bar.update(cx, |this, cx| {
                            this.background_menu = None;
                            let chosen: Vec<_> =
                                if item < roots.len() { vec![roots[item].clone()] } else { roots.clone() };
                            for root in chosen {
                                crate::mcp::unload_background(&this.backend, root, cx).detach();
                            }
                            cx.notify();
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.background_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }

    /// Agent tasks waiting for the user and running (`AgentsStatus.tsx`); a click opens the one that needs the user most.
    fn agents(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let p = *theme::palette(cx);
        let ws = self.workspace.upgrade()?;
        let (waiting, running) = ws.read(cx).agent_panel().read(cx).activity();
        if waiting == 0 && running == 0 {
            return None;
        }
        let mut parts = Vec::new();
        if waiting > 0 {
            parts.push(format!("{waiting} waiting"));
        }
        if running > 0 {
            parts.push(format!("{running} running"));
        }
        Some(
            div()
                .id("status-agents")
                .debug_selector(|| "status-agents".into())
                .h(px(22.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(4.))
                .flex_none()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .when(waiting > 0, |d| d.text_color(p.warning))
                .tooltip(theme::tooltip("Agent tasks. Click to open the one that needs you."))
                .child(icons::icon("toolwindow-agents", px(13.), cx))
                .child(parts.join(" \u{b7} "))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.workspace
                        .update(cx, |w, cx| match w.agent_panel().read(cx).attention_target() {
                            Some(task) => w.open_agent_task(task, window, cx),
                            None => w.open_tool(ToolId::Agent, window, cx),
                        })
                        .ok();
                })),
        )
    }
}

/// What a background project is doing: kept open by something, unloading soon, or idle.
pub fn background_state(project: &ide_host::mcp::McpBackgroundProject) -> String {
    if project.kept_open_by.is_some() {
        return "In use".to_owned();
    }
    match project.unloads_in_seconds {
        Some(s) if s < 60 => format!("Unloads in {s}s"),
        Some(s) => format!("Unloads in {}m", s.div_ceil(60)),
        None => format!("Idle {}", crate::nav::ago(u64::from(project.idle_seconds))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_schema_popup_rows_follow_the_filter() {
        let schema = |name: &str, used: bool| YamlSchema {
            name: Some(name.into()),
            description: None,
            uri: format!("https://example.com/{}.json", name.to_lowercase()),
            used_for_current_file: used,
        };
        let mut info = SchemaInfo {
            doc: DocId(1),
            label: None,
            all: vec![schema("Compose", false), schema("Kubernetes", true)],
            chosen: None,
            tries: 0,
            away: false,
            selected: 0,
        };
        let labels = |info: &SchemaInfo, query: &str| {
            schema_rows(info, query).0.into_iter().map(|r| (r.label, r.checked)).collect::<Vec<_>>()
        };
        assert_eq!(
            labels(&info, ""),
            [("No JSON Schema".into(), false), ("Compose".into(), false), ("Kubernetes".into(), true)]
        );
        assert_eq!(labels(&info, "kube"), [("No JSON Schema".into(), false), ("Kubernetes".into(), true)]);
        let address = "https://example.com/My.schema.json";
        assert_eq!(labels(&info, address), [("No JSON Schema".into(), false), (address.into(), false)]);
        let SchemaChoice::Schema { uri, .. } = &schema_rows(&info, address).0[1].choice else { panic!("a schema") };
        assert_eq!(uri, address, "an address no server knows can be typed");
        assert_eq!(labels(&info, "https://example.com/kubernetes.json").len(), 2);
        info.chosen = Some(NO_SCHEMA_URL.into());
        let rows = schema_rows(&info, "kube").0;
        assert_eq!(rows[0].choice, SchemaChoice::Automatic);
        assert_eq!((rows[1].label.as_str(), rows[1].checked), ("No JSON Schema", true));
        assert_eq!((rows[2].label.as_str(), rows[2].checked), ("Kubernetes", false), "no schema is in force");
        let SchemaChoice::Schema { uri, .. } = &rows[2].choice else { panic!("{:?}", rows[2].choice) };
        assert_eq!(uri, "https://example.com/kubernetes.json");
    }

    #[test]
    fn the_schema_widget_names_the_first_schema() {
        let schema = |name: &str| YamlSchema {
            uri: format!("https://x/{name}.json"),
            name: Some(name.into()),
            ..Default::default()
        };
        assert_eq!(schema_label(&[]), "No JSON schema");
        assert_eq!(schema_label(&[schema("GitHub Workflow")]), "Schema: GitHub Workflow");
        assert_eq!(schema_label(&[schema("Kubernetes"), schema("Other")]), "Schema: Kubernetes +1");
    }

    #[test]
    fn a_width_is_measured_once_until_the_font_or_its_size_changes() {
        let mut widths = Widths::default();
        let mut measured = 0.;
        let mut ask = |widths: &mut Widths, text: &str| {
            widths.of(text, |_, _| {
                measured += 1.;
                measured
            })
        };
        widths.follow(font("A"), px(13.));
        assert_eq!((ask(&mut widths, "UTF-8"), ask(&mut widths, "LF"), ask(&mut widths, "UTF-8")), (1., 2., 1.));
        widths.follow(font("A"), px(13.));
        assert_eq!(ask(&mut widths, "UTF-8"), 1., "the next frame in the same font");
        widths.follow(font("A"), px(15.));
        assert_eq!(ask(&mut widths, "UTF-8"), 3., "another size");
        widths.follow(font("B"), px(15.));
        assert_eq!(ask(&mut widths, "UTF-8"), 4., "another font");
        for line in 0..MAX_WIDTHS * 3 {
            ask(&mut widths, &format!("{line}:1"));
            assert!(widths.known.len() <= MAX_WIDTHS);
        }
    }

    #[test]
    fn the_lowest_priorities_overflow_first_and_empty_items_take_no_room() {
        let items =
            [(Item::Tasks, 100.), (Item::Caret, 60.), (Item::Encoding, 70.), (Item::Indent, 0.), (Item::Branch, 80.)];
        assert!(overflowing(&items, 400., 4., 30.).is_empty());
        let out = overflowing(&items, 250., 4., 30.);
        assert!(out.contains(&Item::Tasks) && !out.contains(&Item::Branch) && !out.contains(&Item::Indent), "{out:?}");
    }
}
