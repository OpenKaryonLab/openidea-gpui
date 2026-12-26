//! Quick open: files, symbols, go to line and short pick lists in one popup.

use crate::backend::{Backend, BackendEvent};
use crate::lsp::Intel;
use crate::theme::{self, metrics};
use crate::workspace::ToolId;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, Pos};
use ide_host::ops;
use ide_index::SymbolFilter;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

actions!(
    quick,
    [
        OpenFile,
        RecentFiles,
        NavigationBar,
        OpenSymbol,
        OpenClass,
        GoToLine,
        QuickUp,
        QuickDown,
        QuickLeft,
        QuickRight,
        QuickClose,
        TickRow
    ]
);

const LIMIT: u32 = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Files,
    /// Recent Files: the tool windows at the left, the files last opened at the right.
    Recent,
    Symbols,
    Classes,
    Line,
    List,
    Structure,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    pub detail: String,
    pub path: PathBuf,
    pub pos: Option<Pos>,
    /// An item that moves these locations to the Find window instead of opening one: title and places.
    pub find: Option<(String, Vec<(PathBuf, ide_core::Range)>)>,
    /// An item that runs this instead of opening `path`, as Create New Test… in the Go to Test chooser.
    pub run: Option<ItemRun>,
    /// Stays in a typed list whatever the query.
    pub pinned: bool,
}

type ItemCallback = dyn Fn(&mut Window, &mut App) + Send + Sync;

/// What a chooser item does when picked.
#[derive(Clone)]
pub struct ItemRun(pub std::sync::Arc<ItemCallback>);

impl ItemRun {
    pub fn new(f: impl Fn(&mut Window, &mut App) + Send + Sync + 'static) -> Self {
        Self(std::sync::Arc::new(f))
    }
}

impl std::fmt::Debug for ItemRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ItemRun")
    }
}

impl PartialEq for ItemRun {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Whether the item stays in a typed list: the Find window item and pinned ones always, the others by label or detail.
fn listed(i: &Item, q: &str) -> bool {
    i.find.is_some() || i.pinned || i.label.to_lowercase().contains(q) || i.detail.to_lowercase().contains(q)
}

static LOCATION: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^(.*?)(?::(\d+)(?::(\d+))?|\((\d+)(?:[,:](\d+))?\)):?$").unwrap());

/// More forms, with the name, the line and the column in their groups. A bracket counts only after an extension
/// (`data[1]` can be a folder), a repository link only after a path or an extension (`CacheLevel#L2` names a member).
static OTHER_LOCATIONS: LazyLock<[regex::Regex; 4]> = LazyLock::new(|| {
    [
        r#"^(.*\.[a-z0-9]\w*["']?)\[([0-9]+)(?:[,:]([0-9]+))?\]:?$"#,
        r#"^(.*(?:[/\\][^/\\?\#]+|\.[a-z0-9]\w*)["']?)(?:\?[^?\#]*)?\#L([0-9]+)(?:C([0-9]+))?(?:-L?[0-9]+(?:C[0-9]+)?)?$"#,
        r"^(.+)\?l=([0-9]+)$",
        r"^(.+) (?i:on|at) (?i:line) ([0-9]+)$",
    ]
    .map(|source| regex::Regex::new(source).unwrap())
});

/// The file name of a query and the place it asks for: `name:12`, `name:12:3`, `name(12,3)`, `name[12]`, `name#L12C3`
/// (a range opens at its start), `name?l=12`, `name on line 12`. The name, or all of it,
/// may stand in quotes, as programs print it.
pub fn split_location(query: &str) -> (&str, Option<Pos>) {
    let strip = |s: &str| {
        let quoted = s.len() > 1 && ['"', '\''].iter().any(|&q| s.starts_with(q) && s.ends_with(q));
        usize::from(quoted)..s.len() - usize::from(quoted)
    };
    let query = &query[strip(query)];
    let Some(found) = LOCATION.captures(query) else {
        let Some(found) = OTHER_LOCATIONS.iter().find_map(|l| l.captures(query)) else { return (query, None) };
        let number = |i: usize| found.get(i).and_then(|m| m.as_str().parse::<u32>().ok()).filter(|n| *n > 0);
        let Some(line) = number(2) else { return (query, None) };
        let name = found.get(1).map_or("", |m| m.as_str());
        return (&name[strip(name)], Some(Pos::new(line - 1, number(3).unwrap_or(1) - 1)));
    };
    let number = |a: usize, b: usize| found.get(a).or(found.get(b)).and_then(|m| m.as_str().parse::<u32>().ok());
    let Some(line) = number(2, 4) else { return (query, None) };
    let name = found.get(1).map_or("", |m| m.as_str());
    let at = Pos::new(line.saturating_sub(1), number(3, 5).unwrap_or(1).saturating_sub(1));
    (&name[strip(name)], Some(at))
}

/// The usages popup's "Show Preview" option, kept for the next popup (web: `openidea.usages.popupPreview.v1`, off).
#[derive(Default)]
struct PreviewOn(bool);

impl Global for PreviewOn {}

/// Lines of the file shown around the selected usage.
const PREVIEW_CONTEXT: usize = 4;

/// The lines `(number, text)` around `line` (0-based) of `text`, and the index of `line` among them.
pub fn preview_lines(text: &str, line: usize) -> (Vec<(usize, String)>, usize) {
    let first = line.saturating_sub(PREVIEW_CONTEXT);
    let lines: Vec<_> = text
        .lines()
        .enumerate()
        .skip(first)
        .take(line - first + PREVIEW_CONTEXT + 1)
        .map(|(n, t)| (n + 1, t.to_owned()))
        .collect();
    (lines, line - first)
}

type OpenText = dyn Fn(&Path, &App) -> Option<String>;

pub struct QuickOpen {
    input: Entity<InputState>,
    mode: Mode,
    title: String,
    open: bool,
    items: Vec<Item>,
    icons: Vec<&'static str>,
    /// The symbols of the file Structure filters.
    all: Vec<(Item, &'static str)>,
    selected: usize,
    /// Recent Files: the tool window list holds the selection.
    tools_column: bool,
    tool_selected: usize,
    preview: Option<(Vec<(usize, String)>, usize)>,
    preview_task: Option<Task<()>>,
    open_text: Option<Box<OpenText>>,
    active: Option<PathBuf>,
    generation: u64,
    task: Option<Task<()>>,
    restore: Option<FocusHandle>,
    focus_pending: bool,
    intel: Entity<Intel>,
    backend: Backend,
    _subscriptions: Vec<Subscription>,
}

impl QuickOpen {
    pub fn new(backend: Backend, intel: Entity<Intel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.refresh(window, cx),
            InputEvent::PressEnter { .. } => this.choose(this.selected, window, cx),
            _ => {}
        });
        // A query asked while the index was still filling came back empty: ask again when it is done.
        let indexed = cx.subscribe_in(&backend.events.clone(), window, |this, _, event: &BackendEvent, window, cx| {
            if let BackendEvent::Ide(IdeEvent::IndexState { indexing: false, .. }) = event
                && this.open
                && matches!(this.mode, Mode::Files | Mode::Recent | Mode::Symbols | Mode::Classes)
            {
                this.refresh(window, cx);
            }
        });
        Self {
            input,
            mode: Mode::Files,
            title: String::new(),
            open: false,
            items: Vec::new(),
            icons: Vec::new(),
            all: Vec::new(),
            selected: 0,
            tools_column: false,
            tool_selected: 0,
            preview: None,
            preview_task: None,
            open_text: None,
            active: None,
            generation: 0,
            task: None,
            restore: None,
            focus_pending: false,
            intel,
            backend,
            _subscriptions: vec![subscription, indexed],
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn mode(&self) -> &Mode {
        &self.mode
    }

    /// The tool windows Recent Files lists for the typed text, in stripe order.
    pub fn tools(&self, cx: &App) -> Vec<ToolId> {
        let q = self.input.read(cx).value().trim().to_lowercase();
        let plugins = crate::plugins::ui::tools(&self.backend.window, cx);
        ToolId::ALL.into_iter().chain(plugins).filter(|t| t.label().to_lowercase().contains(&q)).collect()
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    /// The code around the selected item of a list, when the preview is on: numbered lines and the index of the item's own.
    pub fn preview(&self) -> Option<&(Vec<(usize, String)>, usize)> {
        self.preview.as_ref()
    }

    pub fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        let on = !cx.default_global::<PreviewOn>().0;
        cx.global_mut::<PreviewOn>().0 = on;
        self.load_preview(cx);
        cx.notify();
    }

    /// Where an open document's text comes from, so the preview shows unsaved lines.
    pub fn set_open_text(&mut self, f: impl Fn(&Path, &App) -> Option<String> + 'static) {
        self.open_text = Some(Box::new(f));
    }

    fn load_preview(&mut self, cx: &mut Context<Self>) {
        self.preview = None;
        self.preview_task = None;
        if self.mode != Mode::List || !cx.default_global::<PreviewOn>().0 {
            return;
        }
        let Some(item) = self.items.get(self.selected).filter(|i| i.find.is_none() && i.run.is_none()) else { return };
        let Some(pos) = item.pos else { return };
        let (path, line) = (item.path.clone(), pos.line as usize);
        let open = self.open_text.as_ref().and_then(|f| f(&path, cx));
        let (generation, selected, host) = (self.generation, self.selected, self.backend.host.clone());
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move {
                    let text = match open {
                        Some(text) => text,
                        None => {
                            if host.remote_link().is_none()
                                && std::fs::metadata(&path).is_ok_and(|m| m.len() >= 2_000_000)
                            {
                                return None;
                            }
                            crate::backend::read_text(&host, &path).ok()?
                        }
                    };
                    Some(preview_lines(&text, line))
                })
                .await;
            this.update(cx, |this, cx| {
                if this.generation == generation && this.selected == selected {
                    this.preview = found;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    /// Opens the popup; `active` is the file Go to line applies to.
    pub fn show(&mut self, mode: Mode, active: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.restore = window.focused(cx).filter(|_| !self.open);
        self.title = match mode {
            Mode::Files => "Go to file (name:line)",
            Mode::Recent => "Recent Files",
            Mode::Symbols => "Go to symbol",
            Mode::Classes => "Go to class",
            Mode::Line => "Go to line (line or line:column)",
            Mode::List => "",
            Mode::Structure => "File structure",
        }
        .into();
        self.mode = mode;
        self.tools_column = false;
        self.tool_selected = 0;
        self.preview = None;
        self.preview_task = None;
        self.active = active;
        self.open = true;
        self.focus_pending = true;
        self.input.update(cx, |i, cx| i.set_value("", window, cx));
        self.refresh(window, cx);
    }

    /// A fixed list to choose from.
    pub fn pick(&mut self, title: String, items: Vec<Item>, window: &mut Window, cx: &mut Context<Self>) {
        self.show(Mode::List, None, window, cx);
        self.title = title;
        self.all = items.iter().cloned().map(|i| (i, "")).collect();
        self.items = items;
        self.load_preview(cx);
        cx.notify();
    }

    /// The File Color behind each row of a Go to chooser.
    pub fn row_tints(&self, cx: &mut App) -> Vec<Option<Hsla>> {
        if self.mode != Mode::List {
            return vec![None; self.items.len()];
        }
        let base = theme::palette(cx).popup;
        let colors = crate::filecolor::resolver(&self.backend, cx);
        let tint = |i: &Item| colors.tint(&i.path, crate::filecolor::Place::Popups, base);
        self.items.iter().map(|i| i.pos.and_then(|_| tint(i))).collect()
    }

    /// The symbols of a file in one filtered list; a choice jumps to the symbol.
    pub fn structure(&mut self, symbols: Vec<(Item, &'static str)>, window: &mut Window, cx: &mut Context<Self>) {
        self.all = symbols;
        self.show(Mode::Structure, None, window, cx);
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        self.task = None;
        if let Some(handle) = self.restore.take() {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        self.selected = 0;
        self.tool_selected = 0;
        let query = self.input.read(cx).value().to_string();
        if self.mode == Mode::List {
            let q = query.trim().to_lowercase();
            self.items = self.all.iter().map(|(i, _)| i).filter(|i| listed(i, &q)).cloned().collect();
            self.load_preview(cx);
            return cx.notify();
        }
        if self.mode == Mode::Structure {
            let q = query.to_lowercase();
            (self.items, self.icons) =
                self.all.iter().filter(|(i, _)| i.label.to_lowercase().contains(&q)).cloned().unzip();
            return cx.notify();
        }
        self.icons.clear();
        let generation = self.generation;
        let backend = self.backend.clone();
        let (root, call) = match self.mode {
            Mode::Files | Mode::Recent => {
                let recent = self.mode == Mode::Recent;
                let (name, pos) = if recent { ("", None) } else { split_location(&query) };
                let filter = recent.then(|| query.to_lowercase());
                let name = name.to_owned();
                let call = backend.call(cx, move |host, w| async move {
                    let root = host.project_root(&w)?;
                    let found = if name.is_empty() {
                        let recent = ops::nav::recent_files(&host, &w)?;
                        recent.into_iter().take(LIMIT as usize).map(|p| (p.to_path_buf(), String::new())).collect()
                    } else {
                        let found = ops::nav::find_files(&host, &w, name, LIMIT).await?;
                        found.into_iter().map(|m| (m.path.to_path_buf(), m.rel_path)).collect::<Vec<_>>()
                    };
                    Ok(found
                        .into_iter()
                        .filter(|(path, rel)| {
                            filter.as_ref().is_none_or(|q| {
                                path.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().contains(q))
                                    || rel.to_lowercase().contains(q)
                            })
                        })
                        .map(|(path, rel)| {
                            let rel = if rel.is_empty() {
                                path.strip_prefix(&root).unwrap_or(&path).display().to_string()
                            } else {
                                rel
                            };
                            let label =
                                path.file_name().map_or_else(|| rel.clone(), |n| n.to_string_lossy().into_owned());
                            Item { label, detail: rel, path, pos, find: None, run: None, pinned: false }
                        })
                        .collect::<Vec<_>>())
                });
                (true, Some(call))
            }
            Mode::Symbols | Mode::Classes if !query.is_empty() => {
                let filter = if self.mode == Mode::Classes { SymbolFilter::Types } else { SymbolFilter::All };
                let call = backend.call(cx, move |host, w| async move {
                    let found = ops::nav::find_symbols(&host, &w, query, filter, LIMIT).await?;
                    Ok(found
                        .into_iter()
                        .map(|m| Item {
                            label: m.name,
                            detail: format!("{} {}", m.container.unwrap_or_default(), m.rel_path).trim().to_owned(),
                            path: m.path.to_path_buf(),
                            pos: Some(m.range.start),
                            find: None,
                            run: None,
                            pinned: false,
                        })
                        .collect::<Vec<_>>())
                });
                (true, Some(call))
            }
            _ => (false, None),
        };
        if !root {
            self.items.clear();
        }
        self.task = call.map(|call| {
            cx.spawn_in(window, async move |this, cx| {
                let items = call.await.unwrap_or_default();
                this.update(cx, |this, cx| {
                    if this.generation == generation {
                        this.items = items;
                        cx.notify();
                    }
                })
                .ok();
            })
        });
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.tools_column {
            let n = self.tools(cx).len() as isize;
            if n > 0 {
                self.tool_selected = (self.tool_selected as isize + delta).rem_euclid(n) as usize;
                cx.notify();
            }
            return;
        }
        let n = self.items.len() as isize;
        if n > 0 {
            self.selected = (self.selected as isize + delta).rem_euclid(n) as usize;
            self.load_preview(cx);
            cx.notify();
        }
    }

    /// Left and Right move between the tool windows and the files, while the speed search is empty.
    fn side(&mut self, tools: bool, cx: &mut Context<Self>) -> bool {
        if self.mode != Mode::Recent || !self.input.read(cx).value().is_empty() {
            return false;
        }
        self.tools_column = tools;
        cx.notify();
        true
    }

    pub fn choose_tool(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let tool = self.tools(cx).get(index).copied();
        self.close(window, cx);
        if let Some(tool) = tool {
            self.intel.update(cx, |i, cx| i.show(tool, cx));
        }
    }

    pub fn choose(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools_column {
            return self.choose_tool(self.tool_selected, window, cx);
        }
        let target = if self.mode == Mode::Line {
            let text = self.input.read(cx).value().to_string();
            let (line, col) = text.split_once(':').unwrap_or((&text, "1"));
            let (line, col) = (line.trim().parse::<u32>().ok(), col.trim().parse::<u32>().unwrap_or(1));
            self.active
                .clone()
                .zip(line)
                .map(|(path, line)| (path, Some(Pos::new(line.saturating_sub(1), col.saturating_sub(1)))))
        } else {
            self.items.get(index).map(|i| (i.path.clone(), i.pos))
        };
        let Some((path, pos)) = target else { return };
        let find = self.items.get(index).and_then(|i| i.find.clone()).filter(|_| self.mode != Mode::Line);
        let run = self.items.get(index).and_then(|i| i.run.clone()).filter(|_| self.mode != Mode::Line);
        self.close(window, cx);
        if let Some(run) = run {
            return (run.0)(window, cx);
        }
        if let Some((title, places)) = find {
            return self.intel.update(cx, |i, cx| i.references(title, places, cx));
        }
        self.intel.update(cx, |i, cx| i.open(path, pos, cx));
    }
}

impl Render for QuickOpen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        if std::mem::take(&mut self.focus_pending) {
            self.input.update(cx, |i, cx| i.focus(window, cx));
        }
        let p = *theme::palette(cx);
        let preview_on = cx.default_global::<PreviewOn>().0;
        let recent = self.mode == Mode::Recent;
        let tools: Vec<AnyElement> = if recent {
            self.tools(cx)
                .into_iter()
                .enumerate()
                .map(|(i, tool)| {
                    let on = self.tools_column && i == self.tool_selected;
                    div()
                        .id(("quick-tool", i))
                        .px_2()
                        .h(metrics::row())
                        .rounded(metrics::control_radius())
                        .flex()
                        .flex_row()
                        .gap_2()
                        .items_center()
                        .cursor_pointer()
                        .when(on, |d| d.bg(p.selected))
                        .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                        .child(crate::icons::icon(tool.icon(), metrics::ICON, cx))
                        .child(tool.label())
                        .on_click(cx.listener(move |this, _, window, cx| this.choose_tool(i, window, cx)))
                        .into_any_element()
                })
                .collect()
        } else {
            Vec::new()
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let grouped = self.mode == Mode::List;
        let tints = self.row_tints(cx);
        for (i, item) in self.items.iter().enumerate().take(12) {
            let first = i == 0 || self.items[i - 1].path != item.path;
            if grouped && item.pos.is_some() && first {
                let name = item.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                rows.push(
                    div()
                        .id(("quick-group", i))
                        .debug_selector(move || format!("quick-group-{i}"))
                        .px_2()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .items_center()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_secondary)
                        .child(crate::icons::file_icon(&name, metrics::ICON, cx))
                        .child(name)
                        .into_any_element(),
                );
            }
            rows.push(
                div()
                    .id(("quick", i))
                    .px_2()
                    .h(metrics::row())
                    .rounded(metrics::control_radius())
                    .flex()
                    .flex_row()
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .overflow_hidden()
                    .when_some(tints[i], |d, tint| d.bg(tint))
                    .when(i == self.selected, |d| d.bg(p.selected))
                    .when(i != self.selected, |d| d.hover(|d| d.bg(p.hover)))
                    .children(self.icons.get(i).map(|name| crate::icons::icon(name, metrics::ICON, cx)))
                    .child(item.label.clone())
                    .child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(item.detail.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| this.choose(i, window, cx)))
                    .into_any_element(),
            );
        }
        div()
            .key_context("QuickOpen")
            .on_action(cx.listener(|this, _: &QuickUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &QuickDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &QuickLeft, _, cx| {
                if !this.side(true, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &QuickRight, _, cx| {
                if !this.side(false, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &QuickClose, window, cx| this.close(window, cx)))
            .absolute()
            .top(px(50.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| this.close(window, cx)))
                    .w(px(560.))
                    .p_2()
                    .gap_1()
                    .flex()
                    .flex_col()
                    .rounded(metrics::POPUP_RADIUS)
                    .border_1()
                    .border_color(p.border_popup)
                    .bg(p.popup)
                    .text_color(p.fg)
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_secondary)
                            .child(self.title.clone())
                            .when(self.mode == Mode::List, |d| {
                                d.child(
                                    div()
                                        .id("quick-preview")
                                        .debug_selector(|| "quick-preview".to_owned())
                                        .px_2()
                                        .rounded(metrics::control_radius())
                                        .cursor_pointer()
                                        .when(preview_on, |d| d.bg(p.selected))
                                        .hover(|d| d.bg(p.hover))
                                        .child("Show Preview")
                                        .on_click(cx.listener(|this, _, _, cx| this.toggle_preview(cx))),
                                )
                            }),
                    )
                    .child(Input::new(&self.input))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .children(recent.then(|| {
                                div()
                                    .id("recent-tools")
                                    .debug_selector(|| "recent-tools".to_owned())
                                    .w(px(150.))
                                    .flex_none()
                                    .flex()
                                    .flex_col()
                                    .children(tools)
                            }))
                            .child(div().flex_1().flex().flex_col().children(rows)),
                    )
                    .children(self.preview.as_ref().map(|(lines, mark)| {
                        div()
                            .id("quick-preview-pane")
                            .mt_1()
                            .p_1()
                            .rounded(metrics::control_radius())
                            .border_1()
                            .border_color(p.border_popup)
                            .font_family(theme::CODE_FONT)
                            .text_size(metrics::fs_small())
                            .overflow_hidden()
                            .children(lines.iter().enumerate().map(|(i, (n, text))| {
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap_2()
                                    .whitespace_nowrap()
                                    .when(i == *mark, |d| d.bg(p.selected_inactive))
                                    .child(div().w(px(32.)).flex_none().text_color(p.fg_subtle).child(n.to_string()))
                                    .child(text.clone())
                            }))
                    })),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Item, ItemRun, listed, preview_lines, split_location};
    use core::prelude::v1::test;

    #[test]
    fn a_typed_list_filters_the_items_that_run_something() {
        let item = |label: &str| Item {
            label: label.to_owned(),
            detail: String::new(),
            path: "/p".into(),
            pos: None,
            find: None,
            run: Some(ItemRun::new(|_, _| {})),
            pinned: false,
        };
        assert!(listed(&item("kotlin(UNUSED_VARIABLE)"), "unused"));
        assert!(!listed(&item("java(UNUSED_IMPORT)"), "unused_var"));
        let mut pinned = item("Create New Test\u{2026}");
        assert!(!listed(&pinned, "zzz"));
        pinned.pinned = true;
        assert!(listed(&pinned, "zzz"));
        let mut inspect = item("kotlin(UNUSED_VARIABLE)");
        inspect.path = "/zzzproject".into();
        assert!(!listed(&inspect, "zzzproject"));
    }

    #[test]
    fn the_preview_takes_the_lines_around_the_usage() {
        let text = (1..=20).map(|n| format!("l{n}\n")).collect::<String>();
        let (lines, at) = preview_lines(&text, 10);
        assert_eq!((lines.first().unwrap().0, lines.last().unwrap().0, at), (7, 15, 4));
        let (lines, at) = preview_lines(&text, 1);
        assert_eq!((lines.first().unwrap().0, lines.len(), at), (1, 6, 1));
    }

    #[test]
    fn a_line_and_column_follow_the_name() {
        let at = |line, column| Some(ide_core::Pos::new(line, column));
        assert_eq!(split_location("main.rs:12"), ("main.rs", at(11, 0)));
        assert_eq!(split_location("main.rs:12:3"), ("main.rs", at(11, 2)));
        assert_eq!(split_location("main.rs(12,5)"), ("main.rs", at(11, 4)));
        assert_eq!(split_location("\"README.md\":2:3"), ("README.md", at(1, 2)));
        assert_eq!(split_location("'src/My File.ts'(12)"), ("src/My File.ts", at(11, 0)));
        assert_eq!(split_location("'src/My File.ts:4'"), ("src/My File.ts", at(3, 0)));
        assert_eq!(split_location("main.rs"), ("main.rs", None));
        assert_eq!(split_location("main.rs:"), ("main.rs:", None));
        assert_eq!(split_location("a:b"), ("a:b", None));
        assert_eq!(split_location("\""), ("\"", None));
        assert_eq!(split_location(":3"), ("", at(2, 0)));
    }

    #[test]
    fn a_query_takes_the_line_of_a_link_and_of_a_message() {
        let at = |line, col| Some(ide_core::Pos::new(line, col));
        for (query, name, pos) in [
            ("src/a.ts#L42", "src/a.ts", at(41, 0)),
            ("src/a.ts#L42C5", "src/a.ts", at(41, 4)),
            ("docs/README.md?plain=1#L42", "docs/README.md", at(41, 0)),
            ("build/Makefile#L7", "build/Makefile", at(6, 0)),
            ("\"My File.ts\"#L7", "My File.ts", at(6, 0)),
            ("src/a.ts#L42-L50", "src/a.ts", at(41, 0)),
            ("src/a.ts#L42-50", "src/a.ts", at(41, 0)),
            ("src/a.ts#L42C5-L50C9", "src/a.ts", at(41, 4)),
            ("Foo.kt[12]", "Foo.kt", at(11, 0)),
            ("Foo.kt[12,5]", "Foo.kt", at(11, 4)),
            ("foo.ts?l=5", "foo.ts", at(4, 0)),
            ("foo.py on line 3", "foo.py", at(2, 0)),
            ("\"src/my foo.py\" at line 3", "src/my foo.py", at(2, 0)),
        ] {
            assert_eq!(split_location(query), (name, pos), "{query}");
        }
        for name in [
            "app/[id]/page.tsx",
            "[slug]",
            "[12]",
            "#L42",
            "data[1]",
            "app/[12]",
            "a.ts[0]",
            "CacheLevel#L2",
            "com.acme.CacheLevel#L2",
            "a.ts#L0",
            "Foo#Label",
            "a.ts#L4x",
            "a.ts#section",
            "?l=5",
            "draw on line",
            "online 3",
        ] {
            assert_eq!(split_location(name), (name, None));
        }
    }
}
