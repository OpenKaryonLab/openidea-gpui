//! Jupyter notebooks (`features/notebook`): an `.ipynb` file opens in a tab of cells that run on a kernel, with
//! their outputs below them, and the Jupyter Variables tool window lists the values of the kernel.

use crate::backend::{Backend, BackendEvent};
use crate::lsp::cells::CellProvider;
use crate::lsp::{self, Intel, IntelEvent};
use crate::theme::{self, metrics};
use futures::channel::mpsc::unbounded;
use futures::channel::oneshot;
use futures::future::Shared;
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, IndentInline, InputEditsEvent, InputEvent, TabSize};
use gpui_kit::component::{Disableable as _, Sizable as _, Size};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::event::IdeEvent;
use ide_core::{IdeResult, Pos, RequestId};
use ide_host::notebook::{NotebookEditResult, NotebookVariable};
use ide_host::ops;
use ide_notebook::{NotebookEdit, NotebookSnapshot};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod cells;
mod picker;
mod rich;

actions!(
    notebook,
    [
        RunCell,
        DebugCell,
        RunCellAndSelectBelow,
        RunAllCells,
        RunAboveCells,
        RunCellAndBelow,
        SplitCell,
        MergeCellAbove,
        MergeCellBelow,
        InterruptKernel,
        RestartKernel,
        SelectKernel,
        ShowJupyterVariables
    ]
);

/// Whether `path` opens in the notebook editor.
pub fn is_notebook(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ipynb"))
}

/// The key of the editor tab of `path`.
pub fn tab_key(path: &Path) -> String {
    format!("notebook:{}", path.display())
}

/// The notebook and the cell a [`ide_lsp::cell_uri`] path names (the `path` of a cell's diagnostics and locations).
pub fn cell_target(path: &Path) -> Option<(PathBuf, String)> {
    ide_lsp::parse_cell_uri(path.to_str()?)
}

/// What a link of the host chain does once it has sent the pending sources.
enum After {
    /// Nothing more; skipped while a run is in flight or when nothing is pending.
    Send,
    /// Nothing more, even while the run it belongs to starts.
    Flush,
    Save,
    Edit(NotebookEdit, AnyWindowHandle),
    History {
        redo: bool,
        window: AnyWindowHandle,
    },
    Restart,
    StopKernel,
}

/// One output of a cell, as it is shown.
#[derive(Clone, Debug, PartialEq)]
pub enum Output {
    /// A stream (`stderr` when `error`), a result or a display as text.
    Text {
        text: String,
        error: bool,
    },
    /// An exception: its traceback without terminal colours.
    Error {
        name: String,
        value: String,
        traceback: String,
    },
    Picture(Arc<Image>),
    Html(String),
}

/// The text of a MIME value: a string, or the lines of an array.
pub fn mime_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(lines) => lines.iter().filter_map(Value::as_str).collect(),
        _ => String::new(),
    }
}

/// `text` without ANSI escape sequences (IPython colours its tracebacks).
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            // Parameters and intermediates, then one final byte.
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else {
            chars.next();
        }
    }
    out
}

/// How the outputs of a cell show: text for what has no image, the traceback of an error.
pub fn outputs(raw: &[Value]) -> Vec<Output> {
    raw.iter()
        .filter_map(|o| match o["output_type"].as_str()? {
            "stream" => Some(Output::Text { text: strip_ansi(&mime_text(&o["text"])), error: o["name"] == "stderr" }),
            "error" => {
                let traceback = o["traceback"]
                    .as_array()
                    .map(|lines| lines.iter().filter_map(Value::as_str).map(strip_ansi).collect::<Vec<_>>().join("\n"))
                    .unwrap_or_default();
                Some(Output::Error {
                    name: o["ename"].as_str().unwrap_or_default().to_owned(),
                    value: o["evalue"].as_str().unwrap_or_default().to_owned(),
                    traceback,
                })
            }
            "execute_result" | "display_data" => {
                let data = &o["data"];
                if let Some(preview) = rich::preview(data) {
                    return Some(preview);
                }
                let text = data
                    .get("text/plain")
                    .map(mime_text)
                    .or_else(|| data.as_object().and_then(|m| m.keys().next()).map(|mime| format!("[{mime}]")))?;
                Some(Output::Text { text: strip_ansi(&text), error: false })
            }
            _ => None,
        })
        .collect()
}

/// The cell `after` the one with id `cell` in `snapshot`, to select once it ran.
fn next_code_cell(snapshot: &NotebookSnapshot, cell: &str) -> Option<String> {
    let at = snapshot.cells.iter().position(|c| c.id == cell)?;
    snapshot.cells[at + 1..].iter().find(|c| c.cell_type == "code").map(|c| c.id.clone())
}

/// How long the last run recorded in a cell's `metadata.execution` took (ms), and when it ended (by the kernel's
/// clock); `None` for a run that never got its reply, or times that make no sense.
pub fn last_run(metadata: &Value) -> Option<(f64, jiff::Timestamp)> {
    let execution = metadata.get("execution")?;
    let time = |key: &str| execution.get(key)?.as_str()?.parse::<jiff::Timestamp>().ok();
    let start = time("iopub.status.busy").or_else(|| time("iopub.execute_input"))?;
    let end = time("shell.execute_reply")?;
    (end >= start).then(|| ((end.as_microsecond() - start.as_microsecond()) as f64 / 1000., end))
}

/// The live timer: `00:12`, `1:02:03`.
fn clock(time: Duration) -> String {
    let s = time.as_secs();
    let clock = format!("{:02}:{:02}", s / 60 % 60, s % 60);
    if s >= 3600 { format!("{}:{clock}", s / 3600) } else { clock }
}

/// Shown below a cell whose output passed the kernel's limit.
const OUTPUT_TRUNCATED: &str = "Output truncated: this cell printed more than the notebook keeps. The kernel keeps running and its variables are intact.";

pub enum NotebookEvent {
    /// The title or the dirty state changed.
    Changed,
    /// A run ended: the kernel has new values.
    Ran(String),
    /// The kernel stopped or restarted: its values are gone.
    KernelGone(String),
}

impl EventEmitter<NotebookEvent> for NotebookView {}

pub struct NotebookView {
    breakpoints: Entity<crate::breakpoints::Breakpoints>,
    debug_cancel: Option<ide_core::CancellationToken>,
    backend: Backend,
    pub path: PathBuf,
    pub snapshot: Option<NotebookSnapshot>,
    previews: HashMap<String, Vec<Output>>,
    preview_task: Option<Task<()>>,
    editors: HashMap<String, Entity<EditorState>>,
    intel: Entity<Intel>,
    /// The last change made to the host: the next one waits for it.
    tail: Option<Shared<Task<()>>>,
    /// Why the last send failed: only a good send or save clears it.
    pub send_error: Option<String>,
    _backend: Subscription,
    diags: HashMap<String, Vec<lsp::Diag>>,
    /// The source of each cell the host holds: a cell whose editor differs has edits to send.
    sent: HashMap<String, String>,
    pub selected: Option<String>,
    pub running: bool,
    /// The cells of the run in flight.
    pub queued: Vec<String>,
    /// The cell the kernel runs now and since when.
    pub executing: Option<(String, Instant)>,
    _clock: Option<Task<()>>,
    /// Whether the last reply this view saw for a cell was a success, with the reply's time in its metadata.
    replies: HashMap<String, (String, bool)>,
    /// The cells whose last run printed more than the notebook keeps.
    pub truncated: HashSet<String>,
    pub error: Option<String>,
    /// The interpreter the kernel runs on; the project's when `None`.
    pub python: Option<String>,
    picker: Option<picker::Picker>,
    request: Option<RequestId>,
    flush: Option<Task<()>>,
    _events: Option<Task<()>>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// Where the menu of the selected cell stands.
    menu: Option<Point<Pixels>>,
    _intel: Subscription,
}

impl NotebookView {
    pub fn new(
        backend: Backend,
        intel: Entity<Intel>,
        breakpoints: Entity<crate::breakpoints::Breakpoints>,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this: &mut Self, cx| {
            if let Some(cancel) = this.debug_cancel.take() {
                cancel.cancel();
            }
            if let Some(id) = this.snapshot.as_ref().map(|s| s.id.clone()) {
                this.backend
                    .call(cx, move |host, w| async move { ops::notebook::notebook_close(&host, &w, id).await })
                    .detach();
            }
        })
        .detach();
        let events = backend.events.clone();
        let mut this = Self {
            _backend: cx.subscribe_in(&events, window, |this, _, event: &BackendEvent, window, cx| match event {
                BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) => {
                    for (cell, editor) in &this.editors {
                        this.set_indent(editor, this.is_code(cell), cx);
                    }
                }
                // A program that saves by replacing the file reports it as created.
                BackendEvent::Ide(IdeEvent::FsChanged { created, modified, .. })
                    if created.iter().chain(modified).any(|p| this.is_at(p)) =>
                {
                    this.reload_external(window, cx);
                }
                _ => {}
            }),
            breakpoints,
            debug_cancel: None,
            backend,
            path,
            snapshot: None,
            previews: HashMap::new(),
            preview_task: None,
            editors: HashMap::new(),
            _intel: cx.subscribe(&intel, |this, _, event: &IntelEvent, cx| {
                if let IntelEvent::Diagnostics(path, _) = event
                    && let Some((notebook, cell)) = cell_target(path)
                    && this.is_at(&notebook)
                {
                    this.show_diags(&cell, cx);
                }
            }),
            intel,
            tail: None,
            send_error: None,
            diags: HashMap::new(),
            sent: HashMap::new(),
            selected: None,
            running: false,
            queued: Vec::new(),
            executing: None,
            _clock: None,
            replies: HashMap::new(),
            truncated: HashSet::new(),
            error: None,
            python: None,
            picker: None,
            request: None,
            flush: None,
            _events: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            menu: None,
        };
        this.load(window, cx);
        this
    }

    /// Whether this is the notebook at `path`, which the host spells canonically.
    pub fn is_at(&self, path: &Path) -> bool {
        self.path == path || self.snapshot.as_ref().is_some_and(|s| s.path.to_path_buf() == path)
    }

    pub fn id(&self) -> Option<String> {
        self.snapshot.as_ref().map(|s| s.id.clone())
    }

    pub fn title(&self, cx: &App) -> String {
        let name = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if self.is_dirty(cx) { format!("{name} *") } else { name }
    }

    pub fn is_dirty(&self, cx: &App) -> bool {
        self.snapshot.as_ref().is_some_and(|s| s.dirty) || !self.pending_edits(cx).is_empty()
    }

    pub fn editor(&self, cell: &str) -> Option<&Entity<EditorState>> {
        self.editors.get(cell)
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.to_string_lossy().into_owned();
        let task =
            self.backend.call(cx, move |host, w| async move { ops::notebook::notebook_open(&host, &w, path).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(snapshot) => this.apply(snapshot, window, cx),
                Err(e) => {
                    this.error = Some(e.message);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn refresh_previews(&mut self, snapshot: &NotebookSnapshot, cx: &mut Context<Self>) {
        let old: HashMap<_, _> = self.snapshot.iter().flat_map(|s| &s.cells).map(|c| (&c.id, &c.outputs)).collect();
        let mut keep = HashMap::new();
        let mut todo = Vec::new();
        for cell in snapshot.cells.iter().filter(|c| !c.outputs.is_empty()) {
            if old.get(&cell.id) == Some(&&cell.outputs)
                && let Some(previous) = self.previews.remove(&cell.id)
            {
                keep.insert(cell.id.clone(), previous);
            } else {
                todo.push((cell.id.clone(), cell.outputs.clone()));
            }
        }
        self.previews = keep;
        // Drop the previous task so a late reply cannot replace newer output.
        self.preview_task = None;
        if todo.is_empty() {
            return;
        }
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let ready = cx
                .background_spawn(
                    async move { todo.into_iter().map(|(id, raw)| (id, outputs(&raw))).collect::<Vec<_>>() },
                )
                .await;
            this.update(cx, |this, cx| {
                this.previews.extend(ready);
                cx.notify();
            })
            .ok();
        }));
    }

    /// Takes the host's notebook: new cells get an editor, and an editor without local edits follows its source.
    fn apply(&mut self, snapshot: NotebookSnapshot, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_older(&snapshot) {
            return;
        }
        for cell in &snapshot.cells {
            match self.editors.get(&cell.id) {
                Some(editor) => {
                    let text = editor.read(cx).value().to_string();
                    let clean = self.sent.get(&cell.id).is_some_and(|s| *s == text);
                    if clean && text != cell.source {
                        let source = cell.source.clone();
                        editor.update(cx, |e, cx| e.set_value(source, window, cx));
                    }
                }
                None => {
                    let editor = self.new_editor(cell, window, cx);
                    self.editors.insert(cell.id.clone(), editor);
                }
            }
            self.sent.insert(cell.id.clone(), cell.source.clone());
        }
        self.editors.retain(|id, _| snapshot.cells.iter().any(|c| c.id == *id));
        self.diags.retain(|id, _| snapshot.cells.iter().any(|c| c.id == *id));
        self.sent.retain(|id, _| snapshot.cells.iter().any(|c| c.id == *id));
        if self.selected.as_ref().is_none_or(|s| !snapshot.cells.iter().any(|c| c.id == *s)) {
            self.selected = snapshot.cells.iter().find(|c| c.cell_type == "code").map(|c| c.id.clone());
        }
        self.refresh_previews(&snapshot, cx);
        self.snapshot = Some(snapshot);
        for cell in self.editors.keys().filter(|c| !self.diags.contains_key(*c)).cloned().collect::<Vec<_>>() {
            self.show_diags(&cell, cx);
        }
        cx.emit(NotebookEvent::Changed);
        cx.notify();
    }

    /// The editor of `cell`: Python with the language servers' answers for a code cell, Markdown otherwise.
    fn new_editor(
        &mut self,
        cell: &ide_notebook::NotebookCell,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorState> {
        let code = cell.cell_type == "code";
        let language = crate::syntax::grammar_of(&self.backend.host, if code { "python" } else { "markdown" });
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(false)
                .folding(false)
                .searchable(false)
                .soft_wrap(true)
                .scroll_beyond_last_line(Some(0))
                .language(language)
                .default_value(cell.source.clone())
        });
        let id = cell.id.clone();
        cx.subscribe_in(&editor, window, move |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.edited(cx),
            InputEvent::Focus => this.select(id.clone(), cx),
            InputEvent::PressEnter { secondary: true, .. } => {
                this.selected = Some(id.clone());
                this.run(this.selected_code().into_iter().collect(), window, cx);
            }
            _ => {}
        })
        .detach();
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        self.set_indent(&editor, code, cx);
        if code {
            let provider =
                CellProvider::new(cx.weak_entity(), cell.id.clone(), self.backend.clone(), self.intel.clone());
            editor.update(cx, |state, _| provider.install(state));
            let id = cell.id.clone();
            cx.subscribe_in(&editor, window, move |this, editor, event: &InputEditsEvent, window, cx| {
                this.shift_diags(&id, event, cx);
                provider.accepted(editor, event, window, cx)
            })
            .detach();
        }
        editor
    }

    fn is_code(&self, cell: &str) -> bool {
        self.snapshot.as_ref().is_some_and(|s| s.cells.iter().any(|c| c.id == cell && c.cell_type == "code"))
    }

    /// The indent of a cell: the language's, as Code Style and what the cell's own text uses say.
    fn set_indent(&self, editor: &Entity<EditorState>, code: bool, cx: &mut App) {
        let language = if code { "python" } else { "markdown" };
        let settings = self.backend.effective();
        let known = crate::indent::convention(&self.backend.host, language);
        let detected = crate::indent::detect(editor.read(cx).value().as_ref());
        let indent = crate::indent::effective(&settings, language, known, None, detected);
        editor.update(cx, |state, cx| {
            state.set_tab_size(TabSize { tab_size: indent.width(), hard_tabs: !indent.insert_spaces }, cx);
        });
    }

    /// Shows what the servers report about `cell` in its editor.
    fn show_diags(&mut self, cell: &str, cx: &mut Context<Self>) {
        let (Some(editor), Some(snapshot)) = (self.editors.get(cell), &self.snapshot) else { return };
        // The report is about the text the host holds: the one that follows the send fits the editor.
        if self.sent.get(cell).is_some_and(|s| s.as_str() != editor.read(cx).value().as_ref()) {
            return;
        }
        let uri = ide_lsp::cell_uri(&snapshot.path, cell);
        let items = self.intel.read(cx).diagnostics_for(Path::new(&uri));
        let diags = lsp::diags_in(editor.read(cx).text(), &items);
        crate::editor::show_diags(editor, diags.clone(), cx);
        self.diags.insert(cell.to_owned(), diags);
    }

    /// The squiggles of `cell` follow its edits until the servers report again.
    fn shift_diags(&mut self, cell: &str, event: &InputEditsEvent, cx: &mut Context<Self>) {
        let (Some(editor), Some(diags)) = (self.editors.get(cell), self.diags.get_mut(cell)) else { return };
        for (edit, _) in event.edits() {
            for d in diags.iter_mut() {
                d.range = lsp::shift(d.range.clone(), edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            }
        }
        crate::editor::show_diags(editor, diags.clone(), cx);
    }

    /// Whether `snapshot` is older than the one held.
    fn is_older(&self, snapshot: &NotebookSnapshot) -> bool {
        self.snapshot.as_ref().is_some_and(|s| s.id == snapshot.id && snapshot.version < s.version)
    }

    /// The id of the notebook when the host holds the text of `cell` (`len` bytes, when asked): the editor is not
    /// ahead of it and no run holds the edits back.
    fn holds(&self, cell: &str, len: Option<usize>, cx: &App) -> Option<String> {
        let editor = self.editors.get(cell)?.read(cx);
        let text = editor.value().to_string();
        let fits = len.is_none_or(|n| editor.text().len() == n);
        let there = match len {
            Some(_) => self.sent.get(cell) == Some(&text),
            None => self.send_error.is_none(),
        };
        (fits && !self.running && there).then(|| self.id()).flatten()
    }

    /// Resolves to the notebook's id once the host holds the text of `cell`, which was `len` bytes when the request
    /// was made (any, for `None`): sends the edits when they are not there yet. `None` when it cannot.
    pub fn hold(&mut self, cell: &str, len: Option<usize>, cx: &mut Context<Self>) -> Task<Option<String>> {
        let Some(editor) = self.editors.get(cell) else { return Task::ready(None) };
        if self.running || len.is_some_and(|n| editor.read(cx).text().len() != n) {
            return Task::ready(None);
        }
        if !self.pending_edits(cx).is_empty() {
            drop(self.enqueue(After::Send, cx));
        }
        let (tail, cell) = (self.tail.clone(), cell.to_owned());
        cx.spawn(async move |this, cx| {
            if let Some(tail) = tail {
                tail.await;
            }
            this.update(cx, |this, cx| this.holds(&cell, len, cx)).ok().flatten()
        })
    }

    /// Selects `cell`, puts the caret at `at` and focuses it, scrolled into view.
    pub fn reveal(&mut self, cell: &str, at: Option<Pos>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(editor) = self.editors.get(cell).cloned() else { return false };
        self.selected = Some(cell.to_owned());
        if let Some(i) = self.snapshot.as_ref().and_then(|s| s.cells.iter().position(|c| c.id == cell)) {
            self.scroll.scroll_to_item(i);
        }
        editor.update(cx, |e, cx| {
            if let Some(at) = at {
                e.set_cursor_position(lsp::char_pos(e.text(), at), window, cx);
            }
            e.focus(window, cx);
        });
        cx.notify();
        true
    }

    /// The cells whose editor holds text the host has not got.
    fn pending_edits(&self, cx: &App) -> Vec<(String, String)> {
        let Some(snapshot) = &self.snapshot else { return Vec::new() };
        snapshot
            .cells
            .iter()
            .filter_map(|c| {
                let text = self.editors.get(&c.id)?.read(cx).value().to_string();
                (self.sent.get(&c.id) != Some(&text)).then(|| (c.id.clone(), text))
            })
            .collect()
    }

    /// A cell was typed in: its source goes to the host once typing pauses.
    fn edited(&mut self, cx: &mut Context<Self>) {
        cx.emit(NotebookEvent::Changed);
        self.flush = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            this.update(cx, |this, cx| drop(this.enqueue(After::Send, cx))).ok();
        }));
    }

    /// Appends a change of the host to the chain: it waits for the one before, then sends the sources the editors
    /// hold at that moment (a source counts as sent once the host confirmed it) and does what `after` says. The
    /// answer is `None` when there was nothing to do. The chain is not cut by typing: only a send's timer is.
    fn enqueue(
        &mut self,
        after: After,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<Option<IdeResult<NotebookSnapshot>>> {
        let (done, answer) = oneshot::channel();
        let previous = self.tail.clone();
        let apply_before_next = match &after {
            After::Edit(_, window) | After::History { window, .. } => Some(*window),
            _ => None,
        };
        let link = cx.spawn(async move |this, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let source_only = matches!(after, After::Send | After::Flush | After::Save);
            let by_send = matches!(after, After::Send | After::Flush);
            let started = this
                .update(cx, |this, cx| {
                    let id = this.id()?;
                    let edits = this.pending_edits(cx);
                    let idle = match &after {
                        After::Send => edits.is_empty() || this.running,
                        After::Flush => edits.is_empty(),
                        After::Save | After::Edit(..) | After::History { .. } | After::Restart | After::StopKernel => {
                            false
                        }
                    };
                    if idle {
                        if matches!(after, After::Send) && !this.running {
                            for cell in this.editors.keys().cloned().collect::<Vec<_>>() {
                                this.show_diags(&cell, cx);
                            }
                        }
                        return None;
                    }
                    let base = this.snapshot.as_ref()?.version;
                    let notebook = id.clone();
                    let sent = edits.clone();
                    let task = this.backend.call(cx, move |host, w| async move {
                        let mut version = base;
                        let mut latest = None;
                        let mut refresh = false;
                        for (cell, source) in edits {
                            let edit = NotebookEdit::SetSource { cell, source };
                            let reply = ops::notebook::edit_local(&host, &w, id.clone(), version, edit).await?;
                            // A kernel event can change the outputs between two source edits.
                            refresh |= reply.version() != version.saturating_add(1);
                            version = reply.version();
                            latest = Some(reply);
                        }
                        let snapshot = match after {
                            After::Save => ops::notebook::notebook_save(&host, &w, id).await?,
                            After::History { redo: true, .. } => ops::notebook::notebook_redo(&host, &w, id).await?,
                            After::History { redo: false, .. } => ops::notebook::notebook_undo(&host, &w, id).await?,
                            After::Edit(edit, _) => ops::notebook::notebook_edit(&host, &w, id, version, edit).await?,
                            After::Restart => ops::notebook::notebook_restart(&host, &w, id).await?,
                            After::StopKernel => ops::notebook::notebook_stop_kernel(&host, &w, id).await?,
                            After::Send | After::Flush => {
                                if !refresh && let Some(reply) = latest {
                                    return Ok(reply);
                                }
                                ops::notebook::notebook_get(&host, &w, id)?
                            }
                        };
                        Ok(NotebookEditResult::Snapshot(snapshot))
                    });
                    Some((task, sent, notebook, base))
                })
                .ok()
                .flatten();
            let Some((task, sent, notebook, base)) = started else {
                done.send(None).ok();
                return;
            };
            let result = task.await;
            this.update(cx, |this, cx| {
                match &result {
                    Ok(reply) => {
                        if this.id().as_deref() != Some(&notebook) {
                            return;
                        }
                        if let NotebookEditResult::Ack(ack) = reply
                            && let Some(snapshot) = &mut this.snapshot
                            && snapshot.version == base
                        {
                            snapshot.version = ack.version;
                            snapshot.dirty = ack.dirty;
                            snapshot.can_undo = ack.can_undo;
                            snapshot.can_redo = ack.can_redo;
                            for (id, text) in &sent {
                                if let Some(cell) = snapshot.cells.iter_mut().find(|c| &c.id == id) {
                                    cell.source.clone_from(text);
                                }
                            }
                        }
                        for (cell, text) in sent {
                            if this.editors.contains_key(&cell) {
                                this.sent.insert(cell, text);
                            }
                        }
                        if source_only
                            && let NotebookEditResult::Snapshot(snapshot) = reply
                            && !this.is_older(snapshot)
                        {
                            this.refresh_previews(snapshot, cx);
                            this.snapshot = Some(snapshot.clone());
                        }
                        if source_only {
                            this.send_error = None;
                        }
                        if !by_send {
                            this.error = None;
                        }
                    }
                    Err(e) if by_send => this.send_error = Some(e.message.clone()),
                    Err(e) => this.error = Some(e.message.clone()),
                }
                cx.emit(NotebookEvent::Changed);
                cx.notify();
            })
            .ok();
            // The next link can be Save or another edit. Reconcile editors before it reads pending text.
            if let Some(window) = apply_before_next
                && let Ok(NotebookEditResult::Snapshot(snapshot)) = &result
            {
                window
                    .update(cx, |_, window, cx| {
                        this.update(cx, |view, cx| {
                            if view.id().as_ref() == Some(&snapshot.id) {
                                view.apply(snapshot.clone(), window, cx);
                            }
                        })
                        .ok();
                    })
                    .ok();
            }
            let reply = match result {
                Ok(NotebookEditResult::Ack(_)) => None,
                Ok(NotebookEditResult::Snapshot(snapshot)) => Some(Ok(snapshot)),
                Err(error) => Some(Err(error)),
            };
            done.send(reply).ok();
        });
        self.tail = Some(link.shared());
        answer
    }

    pub fn select(&mut self, cell: String, cx: &mut Context<Self>) {
        if self.selected.as_ref() != Some(&cell) {
            self.selected = Some(cell);
            cx.notify();
        }
    }

    fn selected_code(&self) -> Option<String> {
        let snapshot = self.snapshot.as_ref()?;
        let id = self.selected.as_ref()?;
        snapshot.cells.iter().find(|c| c.id == *id && c.cell_type == "code").map(|c| c.id.clone())
    }

    /// Run Cell: the selected code cell, then the next code cell is selected.
    pub fn run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cell) = self.selected_code() else { return };
        if let Some(next) = self.snapshot.as_ref().and_then(|s| next_code_cell(s, &cell)) {
            self.selected = Some(next);
        }
        self.run(vec![cell], window, cx);
    }

    /// Shift+Enter: runs the selected cell and moves the keyboard to the one below, which it adds after the last.
    pub fn run_and_select_below(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.snapshot.as_ref().and_then(|s| {
            let selected = self.selected.as_ref()?;
            s.cells.iter().position(|c| c.id == *selected)
        }) else {
            return;
        };
        let run = self.selected_code();
        if run.is_some() && self.running {
            return;
        }
        let below = self.snapshot.as_ref().and_then(|s| s.cells.get(at + 1)).map(|c| c.id.clone());
        let Some(below) = below else {
            let edit = NotebookEdit::InsertCell { after: self.selected.clone(), cell_type: "code".into() };
            return self.change_then(edit, true, run, window, cx);
        };
        self.selected = Some(below.clone());
        if let Some(editor) = self.editors.get(&below) {
            editor.update(cx, |e, cx| e.focus(window, cx));
        }
        self.run(run.into_iter().collect(), window, cx);
        cx.notify();
    }

    /// Follows the kernel through the cells of a run: which one it runs, and how each ended.
    fn follow(&mut self, event: &ops::notebook::NotebookOutputEvent, cx: &mut Context<Self>) {
        if event.kind != "execution_timing" || !self.running {
            return;
        }
        let field = |name: &str| event.content.get(name).and_then(Value::as_str).unwrap_or_default();
        match field("key") {
            "iopub.status.busy" => {
                self.executing = Some((event.cell.clone(), Instant::now()));
                self._clock = Some(cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor().timer(Duration::from_millis(500)).await;
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            return;
                        }
                    }
                }));
            }
            "shell.execute_reply" => {
                self.executing = None;
                self._clock = None;
                self.queued.retain(|c| *c != event.cell);
                self.replies.insert(event.cell.clone(), (field("date").to_owned(), field("status") == "ok"));
            }
            _ => return,
        }
        cx.notify();
    }

    /// Run All: every code cell in order.
    pub fn run_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = &self.snapshot else { return };
        let cells = snapshot.cells.iter().filter(|c| c.cell_type == "code").map(|c| c.id.clone()).collect();
        self.run(cells, window, cx);
    }

    fn breakpoint_at_cursor(&mut self, cx: &mut Context<Self>) {
        let Some(cell) = self.selected_code() else { return };
        let Some(editor) = self.editor(&cell) else { return };
        let e = editor.read(cx);
        let line = lsp::pos_at(e.text(), e.cursor()).line;
        let path = PathBuf::from(ide_lsp::cell_uri(&self.snapshot.as_ref().unwrap().path, &cell));
        self.breakpoints.update(cx, |b, cx| b.toggle(&path, line, cx));
        cx.notify();
    }

    pub fn debug_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cell) = self.selected_code() else { return };
        self.run_cells(vec![cell], true, window, cx);
    }

    /// Run the selected cells after the host has acknowledged pending source changes.
    pub fn run(&mut self, cells: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.run_cells(cells, false, window, cx);
    }

    fn run_cells(&mut self, cells: Vec<String>, debug: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.id() else { return };
        if self.running || self.picker.is_some() || cells.is_empty() {
            return;
        }
        self.flush = None;
        self.running = true;
        self.error = None;
        self.queued = cells.clone();
        self.truncated.retain(|c| !cells.contains(c));
        let request = RequestId::next();
        self.request = Some(request);
        let python = self.python.clone();
        let (tx, mut rx) = unbounded();
        // Kept apart from the bursts: the run can end before its last burst is read.
        let cut = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let taken = cut.clone();
        let take_cut = move || std::mem::take(&mut *taken.lock().unwrap());
        let take_last_cut = take_cut.clone();
        let flushed = self.enqueue(After::Flush, cx);
        let debugging = debug.then(|| {
            let (send, ready) = oneshot::channel();
            self.breakpoints.update(cx, |b, cx| {
                b.when_flushed(
                    move |result, _| {
                        let _ = send.send(result);
                    },
                    cx,
                )
            });
            let cancel = ide_core::CancellationToken::new();
            self.debug_cancel = Some(cancel.clone());
            (ready, cancel, format!("Debug Cell · {}", self.path.file_name().unwrap_or_default().to_string_lossy()))
        });
        // Outputs stream in: the notebook is read again after each burst of them.
        self._events = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = rx.next().await {
                let mut events = vec![event];
                while let Ok(event) = rx.try_recv() {
                    events.push(event);
                }
                let Ok(task) = this.update(cx, |this, cx| {
                    for event in &events {
                        this.follow(event, cx);
                    }
                    this.truncated.extend(take_cut());
                    let id = this.id()?;
                    Some(
                        this.backend.call(cx, move |host, w| async move { ops::notebook::notebook_get(&host, &w, id) }),
                    )
                }) else {
                    return;
                };
                if let Some(Ok(snapshot)) = match task {
                    Some(task) => Some(task.await),
                    None => None,
                } {
                    this.update_in(cx, |this, window, cx| {
                        if this.running {
                            this.apply(snapshot, window, cx)
                        }
                    })
                    .ok();
                }
                cx.background_executor().timer(Duration::from_millis(30)).await;
            }
        }));
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = match flushed.await {
                Ok(Some(Err(e))) => Err(e),
                _ => {
                    let Ok(task) = this.update(cx, |this, cx| {
                        this.backend.call_trusted(cx, move |host, w| async move {
                            let channel = ops::Channel::new(move |event: ops::notebook::NotebookOutputEvent| {
                                if event.kind == "output_truncated" {
                                    cut.lock().unwrap().push(event.cell.clone());
                                }
                                tx.unbounded_send(event).ok();
                            });
                            let session = if let Some((ready, cancel, name)) = debugging {
                                ready
                                    .await
                                    .map_err(|_| ide_core::IdeError::cancelled())?
                                    .map_err(ide_core::IdeError::unavailable)?;
                                if cancel.is_cancelled() {
                                    return Err(ide_core::IdeError::cancelled());
                                }
                                let session = ops::notebook::notebook_debug_start(
                                    &host,
                                    &w,
                                    id.clone(),
                                    python.clone(),
                                    name,
                                    true,
                                )
                                .await?;
                                if cancel.is_cancelled() {
                                    let _ = ops::debug::debug_stop(&host, session).await;
                                    return Err(ide_core::IdeError::cancelled());
                                }
                                Some(session)
                            } else {
                                None
                            };
                            let result =
                                ops::notebook::notebook_execute(&host, &w, id, cells, python, request, channel).await;
                            if let Some(session) = session {
                                // Only detach this cell's adapter. The live kernel belongs to the notebook.
                                let _ = ops::debug::debug_stop(&host, session).await;
                            }
                            result
                        })
                    }) else {
                        return;
                    };
                    task.await
                }
            };
            this.update_in(cx, |this, window, cx| {
                this.running = false;
                this.debug_cancel = None;
                this.request = None;
                this.queued.clear();
                this.executing = None;
                this._clock = None;
                this._events = None;
                this.truncated.extend(take_last_cut());
                match result {
                    Ok(snapshot) => {
                        let id = snapshot.id.clone();
                        this.apply(snapshot, window, cx);
                        cx.emit(NotebookEvent::Ran(id));
                    }
                    Err(e) if e.kind == ErrorKind::Cancelled => this.refresh(window, cx),
                    Err(e) => {
                        this.error = Some(e.message);
                        this.refresh(window, cx);
                    }
                }
                // What was typed during the run goes now; a good send leaves the run's message.
                drop(this.enqueue(After::Send, cx));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Takes a change another program made to the file, unless there are unsaved edits or a run here: then the file is
    /// left alone and Save reports the conflict. The host checks again under its lock.
    fn reload_external(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.id().filter(|_| !self.running && !self.is_dirty(cx)) else { return };
        let task = self
            .backend
            .call(cx, move |host, w| async move { ops::notebook::notebook_reload_external(&host, &w, id).await });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Some(snapshot)) = task.await {
                this.update_in(cx, |this, window, cx| {
                    this.truncated.clear();
                    this.apply(snapshot, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// Reads the notebook from the host again.
    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.id() else { return };
        let task = self.backend.call(cx, move |host, w| async move { ops::notebook::notebook_get(&host, &w, id) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(snapshot) = task.await {
                this.update_in(cx, |this, window, cx| this.apply(snapshot, window, cx)).ok();
            }
        })
        .detach();
    }

    pub fn interrupt(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = &self.debug_cancel {
            cancel.cancel();
        }
        let Some(id) = self.id().filter(|_| self.running) else { return };
        self.backend
            .call(cx, move |host, w| async move { ops::notebook::notebook_interrupt(&host, &w, id).await })
            .detach();
    }

    /// Restart Kernel: the kernel starts afresh and its variables are gone.
    pub fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.picker.is_some() {
            return;
        }
        let Some(id) = self.id() else { return };
        drop(self.enqueue(After::Flush, cx));
        let done = self.enqueue(After::Restart, cx);
        cx.emit(NotebookEvent::KernelGone(id));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(result)) = done.await else { return };
            this.update_in(cx, |this, window, cx| match result {
                Ok(snapshot) => {
                    this.apply(snapshot, window, cx);
                    drop(this.enqueue(After::Send, cx));
                }
                Err(_) => cx.notify(),
            })
            .ok();
        })
        .detach();
    }

    /// Adds a cell of `kind` (`code` or `markdown`) below the selected one.
    pub fn add_cell(&mut self, kind: &str, window: &mut Window, cx: &mut Context<Self>) {
        let edit = NotebookEdit::InsertCell { after: self.selected.clone(), cell_type: kind.to_owned() };
        self.change(edit, true, window, cx);
    }

    // Source and structural edits share the document history. Never pop an unrelated cell's local stack.
    fn history(&mut self, redo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.running || self.snapshot.is_none() {
            return;
        }
        self.flush = None;
        drop(self.enqueue(After::History { redo, window: window.window_handle() }, cx));
    }

    pub fn delete_cell(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cell) = self.selected.clone() else { return };
        window.focus(&self.focus, cx);
        self.change(NotebookEdit::DeleteCell { cell }, false, window, cx);
    }

    /// Whether the selected cell has a neighbour on the side it would move to.
    fn can_move(&self, down: bool) -> bool {
        let cells = self.snapshot.iter().flat_map(|s| s.cells.iter());
        let Some(at) = cells.clone().position(|c| Some(&c.id) == self.selected.as_ref()) else { return false };
        if down { at + 1 < cells.count() } else { at > 0 }
    }

    /// Moves the selected cell one place up or down.
    pub fn move_cell(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(cell), Some(snapshot)) = (self.selected.clone(), &self.snapshot) else { return };
        if !self.can_move(down) {
            return;
        }
        let ids: Vec<&String> = snapshot.cells.iter().map(|c| &c.id).collect();
        let at = ids.iter().position(|c| **c == cell).unwrap_or_default();
        let before = if down { ids.get(at + 2) } else { ids.get(at - 1) }.map(|c| (*c).clone());
        self.change(NotebookEdit::MoveCell { cell, before }, false, window, cx);
    }

    /// Applies a structural `edit` after the pending sources; `select_new` selects the cell it adds.
    fn change(&mut self, edit: NotebookEdit, select_new: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.change_then(edit, select_new, None, window, cx);
    }

    /// [`Self::change`], then runs the cell `run`.
    fn change_then(
        &mut self,
        edit: NotebookEdit,
        select_new: bool,
        run: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.id().is_none() || self.running {
            return;
        }
        let before: Vec<String> = self.snapshot.iter().flat_map(|s| s.cells.iter().map(|c| c.id.clone())).collect();
        let done = self.enqueue(After::Edit(edit, window.window_handle()), cx);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(result)) = done.await else { return };
            this.update_in(cx, |this, window, cx| match result {
                Ok(snapshot) => {
                    let added = snapshot.cells.iter().find(|c| !before.contains(&c.id)).map(|c| c.id.clone());
                    if let Some(cell) = added.filter(|_| select_new) {
                        this.selected = Some(cell.clone());
                        if let Some(editor) = this.editors.get(&cell) {
                            editor.update(cx, |e, cx| e.focus(window, cx));
                        }
                    }
                    this.run(run.into_iter().collect(), window, cx);
                }
                Err(_) => cx.notify(),
            })
            .ok();
        })
        .detach();
    }

    /// Save: the pending sources, then the file.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.save_task(window, cx).detach();
    }

    /// `save`, resolving to whether the file was written.
    pub fn save_task(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        if self.id().is_none() {
            return Task::ready(false);
        }
        drop(self.enqueue(After::Flush, cx));
        let done = self.enqueue(After::Save, cx);
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Some(result)) = done.await else { return false };
            let ok = result.is_ok();
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(snapshot) => this.apply(snapshot, window, cx),
                    Err(_) => cx.notify(),
                }
                ok && !this.is_dirty(cx)
            })
            .unwrap_or(false)
        })
    }

    /// The line under a code cell's source: waiting, running, or how long its last run took.
    fn timing(&self, cell: &ide_notebook::NotebookCell, cx: &App) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let (icon, text, tip) = if let Some((_, since)) = self.executing.as_ref().filter(|(id, _)| *id == cell.id) {
            (None, format!("{}: {}", crate::locale::text("Running"), clock(since.elapsed())), None)
        } else if self.queued.contains(&cell.id) {
            (Some("clock"), crate::locale::text("Queued").to_string(), None)
        } else {
            let (ms, ended) = last_run(&cell.metadata)?;
            let reply = cell.metadata["execution"]["shell.execute_reply"].as_str();
            // A saved notebook can show that a run failed, never that it succeeded: then there is no icon.
            let seen = self.replies.get(&cell.id).filter(|(date, _)| Some(date.as_str()) == reply).map(|(_, ok)| *ok);
            let failed = seen == Some(false)
                || cell.outputs.iter().any(|o| o.get("output_type").and_then(Value::as_str) == Some("error"));
            let icon = if failed { Some("error") } else { seen.map(|_| "success") };
            let ended = ended.to_zoned(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d %H:%M:%S");
            let label = crate::locale::text(if failed { "Failed at" } else { "Executed at" });
            (icon, crate::testtree::format_duration(ms), Some(format!("{label} {ended}")))
        };
        let selector = format!("nb-time-{}", cell.id);
        Some(
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .text_size(metrics::fs_small())
                .text_color(p.fg_muted)
                .children(icon.map(|i| crate::icons::icon(i, metrics::fs_small(), cx)))
                .child(text)
                .when_some(tip, |d, tip| d.tooltip(theme::tooltip(tip)))
                .into_any_element(),
        )
    }

    fn cell(&self, at: usize, cell: &ide_notebook::NotebookCell, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let selected = self.selected.as_deref() == Some(cell.id.as_str());
        let queued = self.queued.contains(&cell.id);
        let code = cell.cell_type == "code";
        let prompt = if queued {
            "[*]".to_owned()
        } else if code {
            format!("[{}]", cell.execution_count.map(|n| n.to_string()).unwrap_or_else(|| " ".into()))
        } else {
            String::new()
        };
        let id = cell.id.clone();
        let on_menu = cell.id.clone();
        let lines = if code {
            self.snapshot
                .as_ref()
                .map(|snap| {
                    let uri = PathBuf::from(ide_lsp::cell_uri(&snap.path, &cell.id));
                    self.breakpoints
                        .read(cx)
                        .in_file(&uri)
                        .iter()
                        .filter(|b| b.enabled)
                        .map(|b| (b.line + 1).to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        let editor = self.editors.get(&cell.id).cloned();
        let view = cx.weak_entity();
        let outputs: Vec<AnyElement> = self
            .previews
            .get(&cell.id)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, o)| output(&cell.id, i, o, cx))
            .collect();
        let has_outputs = !outputs.is_empty();
        let truncated = self.truncated.contains(&cell.id).then(|| {
            div()
                .debug_selector({
                    let s = format!("nb-truncated-{at}");
                    move || s
                })
                .text_size(metrics::fs_small())
                .text_color(p.fg_muted)
                .child(crate::locale::text(OUTPUT_TRUNCATED))
        });
        div()
            .id(SharedString::from(format!("nb-cell-{}", cell.id)))
            .debug_selector({
                let s = format!("nb-cell-{at}");
                move || s
            })
            .flex()
            .flex_row()
            .gap_2()
            .px_2()
            .py_1()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(if selected { p.accent } else { p.border })
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| this.select(id.clone(), cx)))
            .child(
                div()
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.select(on_menu.clone(), cx);
                            this.open_menu(e.position, cx);
                        }),
                    )
                    .debug_selector(move || format!("nb-prompt-{at}"))
                    .w(px(40.))
                    .flex_none()
                    .pt_1()
                    .font_family(theme::CODE_FONT)
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(prompt)
                    .when(!lines.is_empty(), |d| d.child(div().text_color(p.danger).child(format!("● {lines}")))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(!code, |d| {
                        d.child(div().text_size(metrics::fs_tiny()).text_color(p.fg_muted).child("Markdown"))
                    })
                    .children(editor.map(|e| {
                        let height = cell_height(&e, cx);
                        div().child(
                            Editor::new(&e)
                                .context_menu(cells::editor_menu(view, e.clone()))
                                .small()
                                .h(height)
                                .bordered(false)
                                .text_size(crate::viewopts::code_size())
                                .line_height(crate::viewopts::code_line_height())
                                .aria_label(if code { "Code cell" } else { "Markdown cell" }),
                        )
                    }))
                    .children(code.then(|| self.timing(cell, cx)).flatten())
                    .when(has_outputs, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .pt_1()
                                .border_t_1()
                                .border_color(p.border)
                                .font_family(theme::CODE_FONT)
                                .text_size(metrics::fs_code())
                                .children(outputs),
                        )
                    })
                    .children(truncated),
            )
            .into_any_element()
    }
}

/// The height of a cell's editor: its rows as wrapped, at least one and at most forty.
fn cell_height(editor: &Entity<EditorState>, cx: &App) -> Pixels {
    let map = editor.read(cx).display_map();
    let rows = map.wrap_row_count().max(map.buffer_line_count()).clamp(1, 40);
    crate::viewopts::code_line_height() * rows as f32 + Size::Small.input_py() * 2.
}

fn output(cell: &str, i: usize, out: &Output, cx: &App) -> AnyElement {
    let p = *theme::palette(cx);
    let selector = format!("nb-out-{cell}-{i}");
    let el = match out {
        Output::Text { text, error } => div()
            .when(*error, |d| d.text_color(p.danger))
            .children(text.trim_end_matches('\n').lines().map(|l| div().child(l.to_owned())).collect::<Vec<_>>())
            .into_any_element(),
        Output::Error { name, value, traceback } => {
            let text = if traceback.trim().is_empty() { format!("{name}: {value}") } else { traceback.clone() };
            div()
                .p_1()
                .rounded(metrics::control_radius())
                .bg(p.feedback_error)
                .text_color(p.fg_strong)
                .children(text.lines().map(|l| div().child(l.to_owned())).collect::<Vec<_>>())
                .into_any_element()
        }
        Output::Html(html) => {
            gpui_kit::component::text::TextView::html(SharedString::from(selector.clone()), html.clone())
                .selectable(true)
                .into_any_element()
        }
        Output::Picture(image) => img(image.clone()).max_w(px(640.)).object_fit(ObjectFit::Contain).into_any_element(),
    };
    div().debug_selector(move || selector).child(el).into_any_element()
}

impl Focusable for NotebookView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for NotebookView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let _ = window;
        let loaded = self.snapshot.is_some();
        let running = self.running;
        let can_run = loaded && !running && self.picker.is_none() && self.selected_code().is_some();
        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .child(
                Button::new("nb-run")
                    .debug_selector(|| "nb-run".into())
                    .small()
                    .primary()
                    .label("Run Cell")
                    .tooltip("Run the selected cell (Ctrl+Enter)")
                    .disabled(!can_run)
                    .on_click(cx.listener(|this, _, window, cx| this.run_selected(window, cx))),
            )
            .child(
                Button::new("nb-debug")
                    .debug_selector(|| "nb-debug".into())
                    .small()
                    .label("Debug Cell")
                    .tooltip("Debug the selected code cell with its kernel")
                    .disabled(!can_run)
                    .on_click(cx.listener(|this, _, window, cx| this.debug_cell(window, cx))),
            )
            .child(
                Button::new("nb-breakpoint")
                    .debug_selector(|| "nb-breakpoint".into())
                    .small()
                    .label("Breakpoint")
                    .tooltip("Toggle a breakpoint at the caret")
                    .disabled(self.selected_code().is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.breakpoint_at_cursor(cx))),
            )
            .child(
                Button::new("nb-run-all")
                    .debug_selector(|| "nb-run-all".into())
                    .small()
                    .label("Run All")
                    .disabled(!loaded || running || self.picker.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.run_all(window, cx))),
            )
            .child(
                Button::new("nb-interrupt")
                    .debug_selector(|| "nb-interrupt".into())
                    .small()
                    .label("Interrupt")
                    .tooltip("Interrupt Kernel")
                    .disabled(!running)
                    .on_click(cx.listener(|this, _, _, cx| this.interrupt(cx))),
            )
            .child(
                Button::new("nb-restart")
                    .debug_selector(|| "nb-restart".into())
                    .small()
                    .label("Restart Kernel")
                    .disabled(!loaded || self.picker.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.restart(window, cx))),
            )
            .child(div().w(px(1.)).h(px(16.)).bg(p.border))
            .child(
                Button::new("nb-add-code")
                    .debug_selector(|| "nb-add-code".into())
                    .small()
                    .label("+ Code")
                    .tooltip("Add a code cell below")
                    .disabled(!loaded || running)
                    .on_click(cx.listener(|this, _, window, cx| this.add_cell("code", window, cx))),
            )
            .child(
                Button::new("nb-add-markdown")
                    .debug_selector(|| "nb-add-markdown".into())
                    .small()
                    .label("+ Markdown")
                    .tooltip("Add a Markdown cell below")
                    .disabled(!loaded || running)
                    .on_click(cx.listener(|this, _, window, cx| this.add_cell("markdown", window, cx))),
            )
            .child(
                Button::new("nb-move-up")
                    .debug_selector(|| "nb-move-up".into())
                    .small()
                    .label("Move Up")
                    .tooltip("Move the selected cell up")
                    .disabled(!loaded || running || !self.can_move(false))
                    .on_click(cx.listener(|this, _, window, cx| this.move_cell(false, window, cx))),
            )
            .child(
                Button::new("nb-move-down")
                    .debug_selector(|| "nb-move-down".into())
                    .small()
                    .label("Move Down")
                    .tooltip("Move the selected cell down")
                    .disabled(!loaded || running || !self.can_move(true))
                    .on_click(cx.listener(|this, _, window, cx| this.move_cell(true, window, cx))),
            )
            .child(
                Button::new("nb-delete")
                    .debug_selector(|| "nb-delete".into())
                    .small()
                    .label("Delete Cell")
                    .disabled(!loaded || running || self.selected.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.delete_cell(window, cx))),
            )
            .child(
                Button::new("nb-more")
                    .debug_selector(|| "nb-more".into())
                    .small()
                    .label(crate::locale::text("More"))
                    .tooltip(crate::locale::text("Split, merge and run several cells"))
                    .disabled(!loaded || running || self.selected.is_none())
                    .on_click(cx.listener(|this, e: &ClickEvent, _, cx| this.open_menu(e.position(), cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("nb-kernel")
                    .debug_selector(|| "nb-kernel".into())
                    .small()
                    .label(self.python.as_deref().map_or_else(
                        || "Project interpreter".to_string(),
                        |s| {
                            let skip = s.chars().count().saturating_sub(25);
                            if skip > 0 {
                                format!("…{}", s.chars().skip(skip).collect::<String>())
                            } else {
                                s.to_string()
                            }
                        },
                    ))
                    .tooltip(
                        self.python.clone().unwrap_or_else(|| "Select a local interpreter or Jupyter server".into()),
                    )
                    .disabled(!loaded || running)
                    .on_click(cx.listener(|this, _, w, cx| this.toggle_picker(w, cx))),
            );
        let body: AnyElement = match &self.snapshot {
            None if self.error.is_none() => {
                div().p_4().text_color(p.fg_muted).child("Opening the notebook\u{2026}").into_any_element()
            }
            None => div().into_any_element(),
            Some(snapshot) => {
                let cells: Vec<AnyElement> =
                    snapshot.cells.iter().enumerate().map(|(i, c)| self.cell(i, c, cx)).collect();
                div()
                    .id("nb-cells")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(cells)
                    .when(snapshot.cells.is_empty(), |d| {
                        d.child(div().p_4().text_color(p.fg_muted).child("No cells: add one with + Code"))
                    })
                    .into_any_element()
            }
        };
        div()
            .id("notebook")
            .key_context("Notebook")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .on_action(cx.listener(|this, _: &crate::workspace::Save, window, cx| this.save(window, cx)))
            .capture_action(cx.listener(|this, _: &gpui_kit::component::input::Undo, window, cx| {
                if !this.running && this.picker.is_none() {
                    cx.stop_propagation();
                    this.history(false, window, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::component::input::Redo, window, cx| {
                if !this.running && this.picker.is_none() {
                    cx.stop_propagation();
                    this.history(true, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &DebugCell, window, cx| this.debug_cell(window, cx)))
            .on_action(cx.listener(|this, _: &crate::debug::ToggleBreakpoint, _, cx| this.breakpoint_at_cursor(cx)))
            .on_action(cx.listener(|this, _: &RunCell, window, cx| this.run_selected(window, cx)))
            .on_action(cx.listener(|this, _: &RunCellAndSelectBelow, window, cx| this.run_and_select_below(window, cx)))
            .on_action(cx.listener(|this, _: &RunAllCells, window, cx| this.run_all(window, cx)))
            .on_action(cx.listener(|this, _: &RunAboveCells, window, cx| this.run_above(window, cx)))
            .on_action(cx.listener(|this, _: &RunCellAndBelow, window, cx| this.run_below(window, cx)))
            .on_action(cx.listener(|this, _: &SplitCell, window, cx| this.split_cell(window, cx)))
            .on_action(cx.listener(|this, _: &MergeCellAbove, window, cx| this.merge_cell(false, window, cx)))
            .on_action(cx.listener(|this, _: &MergeCellBelow, window, cx| this.merge_cell(true, window, cx)))
            .on_action(cx.listener(|this, _: &InterruptKernel, _, cx| this.interrupt(cx)))
            .on_action(cx.listener(|this, _: &RestartKernel, window, cx| this.restart(window, cx)))
            .on_action(cx.listener(|this, _: &SelectKernel, window, cx| this.toggle_picker(window, cx)))
            .capture_action(cx.listener(|this, _: &IndentInline, window, cx| {
                let focused = this.editors.values().find(|e| e.read(cx).focus_handle(cx).is_focused(window)).cloned();
                if focused.is_some_and(|e| crate::lsp::cells::accept_on_tab(&e, window, cx)) {
                    cx.stop_propagation();
                }
            }))
            .child(toolbar)
            .children(self.kernel_panel(cx))
            .children(self.error.clone().or_else(|| self.send_error.clone()).map(|e| {
                div()
                    .debug_selector(|| "nb-error".into())
                    .px_2()
                    .py_1()
                    .bg(p.feedback_error)
                    .text_color(p.fg_strong)
                    .child(e)
            }))
            .child(body)
            .children(self.cell_menu(cx))
    }
}

/// The Jupyter Variables tool window: the values of the kernel of the notebook that ran last.
pub struct VariablesPanel {
    backend: Backend,
    /// The notebook whose kernel is listed.
    pub notebook: Option<String>,
    /// `None` while no kernel runs.
    pub rows: Option<Vec<NotebookVariable>>,
    pub error: Option<String>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl VariablesPanel {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        Self { backend, notebook: None, rows: None, error: None, focus: cx.focus_handle(), scroll: ScrollHandle::new() }
    }

    /// Lists the variables of notebook `id`'s kernel.
    pub fn refresh(&mut self, id: String, cx: &mut Context<Self>) {
        if self.notebook.as_ref() != Some(&id) {
            self.rows = None;
        }
        self.notebook = Some(id.clone());
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::notebook::notebook_variables(&host, &w, id).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(rows) => {
                        this.rows = rows;
                        this.error = None;
                    }
                    // A busy kernel keeps the last list; the next finished run asks again.
                    Err(e) if matches!(e.kind, ErrorKind::Unavailable | ErrorKind::Cancelled) => {}
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The kernel of notebook `id` is gone.
    pub fn forget(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.notebook.as_deref() == Some(id) {
            self.rows = None;
            self.error = None;
            cx.notify();
        }
    }
}

impl Focusable for VariablesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for VariablesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let panel = div()
            .id("jupyter-variables")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .text_color(p.fg);
        let empty = |title: &str, detail: Option<&str>| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .child(div().text_color(p.fg_muted).child(title.to_owned()))
                .children(
                    detail.map(|d| div().text_size(metrics::fs_small()).text_color(p.fg_subtle).child(d.to_owned())),
                )
        };
        if self.notebook.is_none() {
            return panel.child(empty("No notebook open", None));
        }
        if let Some(error) = &self.error {
            return panel.child(empty("Could not read the variables", Some(error)));
        }
        let Some(rows) = &self.rows else {
            return panel.child(empty("No kernel running", Some("Run a cell to start the kernel.")));
        };
        if rows.is_empty() {
            return panel.child(empty("No variables", None));
        }
        let rows: Vec<AnyElement> = rows
            .iter()
            .map(|v| {
                let selector = format!("var-{}", v.name);
                div()
                    .id(SharedString::from(format!("var-{}", v.name)))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_row()
                    .gap_2()
                    .px_2()
                    .h(px(22.))
                    .items_center()
                    .hover(|d| d.bg(p.hover))
                    .tooltip(theme::tooltip_raw(v.value.clone()))
                    .child(div().w(px(140.)).flex_none().truncate().text_color(p.fg_strong).child(v.name.clone()))
                    .child(div().w(px(90.)).flex_none().truncate().text_color(p.fg_muted).child(v.type_name.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family(theme::CODE_FONT)
                            .child(v.value.lines().next().unwrap_or_default().to_owned()),
                    )
                    .into_any_element()
            })
            .collect();
        panel.child(
            div().id("var-rows").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).children(rows),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use serde_json::json;

    #[test]
    fn strips_terminal_colours() {
        assert_eq!(strip_ansi("\u{1b}[0;31mZeroDivisionError\u{1b}[0m: x"), "ZeroDivisionError: x");
        assert_eq!(strip_ansi("plain"), "plain");
    }

    #[test]
    fn the_last_run_is_read_from_nbformats_metadata() {
        let run = |busy: &str, reply: &str| {
            last_run(&serde_json::json!({ "execution": { "iopub.status.busy": busy, "shell.execute_reply": reply } }))
                .map(|(ms, _)| ms)
        };
        assert_eq!(run("2026-01-01T00:00:00.500Z", "2026-01-01T00:00:02.750000Z"), Some(2250.));
        assert_eq!(run("2026-01-01T00:00:03Z", "2026-01-01T00:00:02Z"), None, "ended before it began");
        assert_eq!(run("2026-01-01T00:00:03Z", ""), None);
        assert_eq!(last_run(&serde_json::json!({})), None);
        assert_eq!(clock(Duration::from_secs(12)), "00:12");
        assert_eq!(clock(Duration::from_secs(3723)), "1:02:03");
    }

    #[test]
    fn reads_outputs() {
        let raw = vec![
            json!({"output_type": "stream", "name": "stdout", "text": ["4", "2\n"]}),
            json!({"output_type": "stream", "name": "stderr", "text": "warn"}),
            json!({"output_type": "execute_result", "data": {"text/plain": "41"}, "execution_count": 1}),
            json!({"output_type": "display_data", "data": {"text/html": "<b>x</b>"}}),
            json!({"output_type": "error", "ename": "ZeroDivisionError", "evalue": "division by zero",
                "traceback": ["\u{1b}[31mTraceback\u{1b}[0m", "ZeroDivisionError: division by zero"]}),
            json!({"output_type": "display_data", "data": {"image/png": "iVBORw0K\nGgo=", "text/plain": "<Figure>"}}),
        ];
        assert_eq!(
            outputs(&raw),
            vec![
                Output::Text { text: "42\n".into(), error: false },
                Output::Text { text: "warn".into(), error: true },
                Output::Text { text: "41".into(), error: false },
                Output::Html("<b>x</b>".into()),
                Output::Error {
                    name: "ZeroDivisionError".into(),
                    value: "division by zero".into(),
                    traceback: "Traceback\nZeroDivisionError: division by zero".into(),
                },
                Output::Text { text: "<Figure>".into(), error: false },
            ]
        );
    }

    #[test]
    fn notebooks_by_extension() {
        assert!(is_notebook(Path::new("/p/a.ipynb")));
        assert!(is_notebook(Path::new("/p/A.IPYNB")));
        assert!(!is_notebook(Path::new("/p/a.py")));
    }
}
