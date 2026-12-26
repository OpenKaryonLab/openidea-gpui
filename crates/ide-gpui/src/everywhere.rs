//! Search Everywhere: one popup over classes, files, symbols, actions and text, with a tab per kind.
//! Web source: `src/features/search/everywhere/model.ts` (tabs, sections, limits).

use crate::backend::{Backend, BackendEvent};
use crate::lsp::Intel;
use crate::quick::{QuickClose, QuickDown, QuickUp};
use crate::theme::{self, metrics};
use futures::StreamExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, Pos, RequestId, SymbolKind};
use ide_host::ops::{self, Channel, search::SearchEvent};
use ide_index::SymbolFilter;
use ide_search::{SearchContext, SearchQuery, SearchScope};
use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

actions!(everywhere, [SearchEverywhere, SearchActions, ToggleNonProject]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sec {
    Recent,
    RecentActions,
    Classes,
    Files,
    Symbols,
    Endpoints,
    Actions,
    Text,
    Commands,
}

const SECTIONS: [Sec; 9] = [
    Sec::Commands,
    Sec::Recent,
    Sec::RecentActions,
    Sec::Classes,
    Sec::Files,
    Sec::Symbols,
    Sec::Endpoints,
    Sec::Actions,
    Sec::Text,
];

impl Sec {
    fn title(self) -> &'static str {
        match self {
            Sec::Recent => "Recent Files",
            Sec::RecentActions => "Recent Actions",
            Sec::Classes => "Classes",
            Sec::Files => "Files",
            Sec::Symbols => "Symbols",
            Sec::Endpoints => "Endpoints",
            Sec::Actions => "Actions",
            Sec::Text => "Text",
            Sec::Commands => "Commands",
        }
    }
    fn index(self) -> usize {
        SECTIONS.iter().position(|s| *s == self).unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    All,
    Classes,
    Files,
    Symbols,
    Endpoints,
    Actions,
    Text,
}

pub const TABS: [(Tab, &str); 7] = [
    (Tab::All, "All"),
    (Tab::Classes, "Classes"),
    (Tab::Files, "Files"),
    (Tab::Symbols, "Symbols"),
    (Tab::Endpoints, "Endpoints"),
    (Tab::Actions, "Actions"),
    (Tab::Text, "Text"),
];

/// The sections a tab queries, for an empty and a non-empty query.
pub fn sections_for(tab: Tab, empty: bool) -> Vec<Sec> {
    match (tab, empty) {
        (Tab::All, true) => vec![Sec::Recent, Sec::RecentActions],
        (Tab::Files, true) => vec![Sec::Recent],
        (Tab::Actions, true) => vec![Sec::RecentActions],
        (_, true) => vec![],
        (Tab::All, false) => vec![Sec::Classes, Sec::Files, Sec::Symbols, Sec::Endpoints, Sec::Actions, Sec::Text],
        (Tab::Classes, false) => vec![Sec::Classes],
        (Tab::Files, false) => vec![Sec::Files],
        (Tab::Symbols, false) => vec![Sec::Symbols],
        (Tab::Endpoints, false) => vec![Sec::Endpoints],
        (Tab::Actions, false) => vec![Sec::Actions],
        (Tab::Text, false) => vec![Sec::Text],
    }
}

const PREVIEW_BEFORE: u32 = 4;
const PREVIEW_AFTER: u32 = 8;
const ALL_LIMIT: u32 = 6;
const TAB_LIMIT: u32 = 50;
const MORE_ALL: u32 = 15;
const MORE_TAB: u32 = 50;
const RECENT_LIMIT: usize = 15;
/// Typing pauses this long before the endpoint list is asked for.
const ENDPOINTS_DELAY: Duration = Duration::from_millis(150);
const DOUBLE_SHIFT: Duration = Duration::from_millis(300);

/// `/files foo` is the Files tab with the query `foo`.
pub fn split_command(query: &str) -> Option<(Tab, &str)> {
    let rest = query.strip_prefix('/')?;
    let (word, tail) = rest.split_once(' ')?;
    TABS.iter().find(|(_, label)| label.eq_ignore_ascii_case(word)).map(|(tab, _)| (*tab, tail))
}

/// `/` or `/fi` lists the scope commands that start with the typed word (the All tab has none).
/// `src/` in All or Files looks for folders only: the name to look for. A lone `/` lists the commands.
pub fn directories(tab: Tab, query: &str) -> Option<&str> {
    let name = query.trim().strip_suffix('/')?;
    (matches!(tab, Tab::All | Tab::Files) && !name.is_empty()).then_some(name)
}

pub fn command_list(query: &str) -> Vec<(String, &'static str)> {
    let Some(word) = query.strip_prefix('/').filter(|w| !w.contains(char::is_whitespace)) else { return Vec::new() };
    let word = word.to_lowercase();
    TABS.iter()
        .skip(1)
        .map(|(_, label)| (format!("/{}", label.to_lowercase()), *label))
        .filter(|(name, _)| name.starts_with(&format!("/{word}")))
        .collect()
}

/// Matched char positions of `query` in `text`: a substring, else word or camel-hump starts.
/// Every whitespace separated word of the query must match. Higher is better.
pub fn match_text(text: &str, query: &str) -> Option<(i32, Vec<usize>)> {
    let query = query.trim();
    if query.is_empty() {
        return Some((0, Vec::new()));
    }
    let chars: Vec<char> = text.chars().collect();
    let lower: Vec<char> = text.to_lowercase().chars().collect();
    let mut all = Vec::new();
    let mut score = 0;
    for word in query.split_whitespace() {
        let q: Vec<char> = word.to_lowercase().chars().collect();
        let at = (0..lower.len().saturating_sub(q.len() - 1)).find(|&i| lower[i..i + q.len()] == q[..]);
        let hit: Vec<usize> = match at {
            Some(i) => (i..i + q.len()).collect(),
            None => hump(&chars, &q)?,
        };
        let contiguous = hit.windows(2).all(|w| w[1] == w[0] + 1);
        score += if lower == q {
            1000
        } else if hit[0] == 0 && contiguous {
            800
        } else if contiguous {
            600 - (hit[0] as i32).min(100) * 2
        } else {
            400
        };
        all.extend(hit);
    }
    all.sort_unstable();
    all.dedup();
    Some((score / query.split_whitespace().count() as i32 - (chars.len() as i32).min(60), all))
}

fn hump(chars: &[char], q: &[char]) -> Option<Vec<usize>> {
    let start = |i: usize| {
        i == 0 || !chars[i - 1].is_alphanumeric() || (chars[i].is_uppercase() && chars[i - 1].is_lowercase())
    };
    let (mut hit, mut at) = (Vec::new(), 0);
    for &c in q {
        let found = (at..chars.len()).find(|&i| {
            chars[i].to_lowercase().next() == Some(c) && (start(i) || hit.last() == Some(&(i.wrapping_sub(1))))
        })?;
        hit.push(found);
        at = found + 1;
    }
    Some(hit)
}

/// Two presses of Shift within 300 ms with no key between; fed by the window.
#[derive(Default)]
pub struct DoubleShift {
    last: Option<std::time::Instant>,
    down: bool,
}

impl DoubleShift {
    /// A key pressed between the two presses cancels the gesture. GPUI also reports a modifier
    /// released alone as a keystroke named after it, which is the gesture itself, not a key.
    pub fn key(&mut self, key: &str) {
        if !matches!(key, "shift" | "control" | "alt" | "platform" | "function") {
            self.last = None;
        }
    }

    /// `shift` is whether Shift alone is held now; true when this press completes the gesture.
    pub fn modifiers(&mut self, shift: bool, others: bool, now: std::time::Instant) -> bool {
        if others {
            self.last = None;
        }
        let pressed = shift && !others && !self.down;
        self.down = shift;
        if !pressed {
            return false;
        }
        match self.last.take() {
            Some(t) if now.duration_since(t) <= DOUBLE_SHIFT => true,
            _ => {
                self.last = Some(now);
                false
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub label: String,
    pub detail: String,
    pub icon: &'static str,
    pub marks: Vec<Range<usize>>,
    pub path: PathBuf,
    pub pos: Option<Pos>,
    pub action: Option<&'static str>,
    /// The data of `action` (a plugin command names its plugin and command).
    pub args: Option<serde_json::Value>,
}

#[derive(Clone, Copy)]
enum Row {
    /// The result of an arithmetic query, above every match.
    Result,
    Head(Sec),
    Entry(Sec, usize),
    More(Sec),
}

#[derive(Default)]
struct Section {
    entries: Vec<Entry>,
    more: bool,
    limit: u32,
    generation: u64,
    request: Option<RequestId>,
}

fn marks_of(label: &str, chars: &[u32]) -> Vec<Range<usize>> {
    let offsets: Vec<usize> = label.char_indices().map(|(b, _)| b).collect();
    chars
        .iter()
        .filter_map(|&c| offsets.get(c as usize).map(|&b| b..b + label[b..].chars().next().map_or(0, char::len_utf8)))
        .collect()
}

/// The characters of `label` that the UTF-16 units `units` fall on.
fn unit_marks(label: &str, units: &[u32]) -> Vec<Range<usize>> {
    let mut unit = 0;
    label
        .char_indices()
        .filter_map(|(at, c)| {
            let hit = units.contains(&unit);
            unit += c.len_utf16() as u32;
            hit.then(|| at..at + c.len_utf8())
        })
        .collect()
}

fn is_type(kind: SymbolKind) -> bool {
    use SymbolKind::*;
    matches!(kind, Class | Interface | Trait | Struct | Enum | TypeAlias)
}

/// Every action of the application menus, by its menu title.
pub fn action_titles() -> Vec<(String, &'static str)> {
    fn walk(menu: &Menu, out: &mut Vec<(String, &'static str)>) {
        for item in &menu.items {
            match item {
                // Plugins' commands are listed as such.
                MenuItem::Action { action, .. } if action.as_any().is::<crate::plugins::ui::RunCommand>() => {}
                MenuItem::Action { name, action, .. } => {
                    out.push((name.trim_end_matches('\u{2026}').to_string(), action.name()))
                }
                MenuItem::Submenu(menu) => walk(menu, out),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    crate::menus::menus().iter().for_each(|m| walk(m, &mut out));
    out
}

/// The actions of the keymap that no menu has and that do something where the focus is (the editor's refactorings).
fn focused_titles(window: &Window, cx: &App) -> Vec<(String, &'static str)> {
    let listed: HashSet<_> = action_titles().into_iter().map(|(_, name)| name).collect();
    crate::keymap::keymap_actions()
        .into_iter()
        .filter(|a| !listed.contains(a.action.name()) && window.is_action_available(a.action.as_ref(), cx))
        .filter(|a| cx.build_action(a.action.name(), None).is_ok())
        .map(|a| (crate::locale::text(a.label.trim_end_matches('\u{2026}')).to_string(), a.action.name()))
        .collect()
}

/// [`match_text`] for an action's title in the interface language, or else by its English name, with nothing to mark then.
fn match_title(title: &str, query: &str) -> Option<(i32, Vec<usize>)> {
    match_text(title, query).or_else(|| {
        let english = crate::locale::sources(title).iter().filter_map(|t| match_text(t, query));
        english.map(|(score, _)| score).max().map(|score| (score, Vec::new()))
    })
}

/// The funnel of a tab: what it leaves out (file extensions of Files, symbol kinds of Classes and Symbols) and the Text file mask.
#[derive(Default)]
struct Filters {
    types: HashSet<String>,
    kinds: [HashSet<SymbolKind>; 2],
}

const CLASS_KINDS: [SymbolKind; 6] = [
    SymbolKind::Class,
    SymbolKind::Interface,
    SymbolKind::Struct,
    SymbolKind::Enum,
    SymbolKind::Trait,
    SymbolKind::TypeAlias,
];

const SYMBOL_KINDS: [SymbolKind; 17] = [
    SymbolKind::Class,
    SymbolKind::Interface,
    SymbolKind::Struct,
    SymbolKind::Enum,
    SymbolKind::Trait,
    SymbolKind::TypeAlias,
    SymbolKind::Function,
    SymbolKind::Method,
    SymbolKind::Constructor,
    SymbolKind::Field,
    SymbolKind::Property,
    SymbolKind::Variable,
    SymbolKind::Constant,
    SymbolKind::EnumMember,
    SymbolKind::Module,
    SymbolKind::Namespace,
    SymbolKind::Macro,
];

fn kind_label(kind: SymbolKind) -> &'static str {
    match kind {
        SymbolKind::Class => "Classes",
        SymbolKind::Interface => "Interfaces",
        SymbolKind::Struct => "Structs",
        SymbolKind::Enum => "Enums",
        SymbolKind::Trait => "Traits",
        SymbolKind::TypeAlias => "Type Aliases",
        SymbolKind::Function => "Functions",
        SymbolKind::Method => "Methods",
        SymbolKind::Constructor => "Constructors",
        SymbolKind::Field => "Fields",
        SymbolKind::Property => "Properties",
        SymbolKind::Variable => "Variables",
        SymbolKind::Constant => "Constants",
        SymbolKind::EnumMember => "Enum Members",
        SymbolKind::Module => "Modules",
        SymbolKind::Namespace => "Namespaces",
        _ => "Macros",
    }
}

fn extension(path: &std::path::Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// A mask as the Text tab takes it: comma separated globs, `!` in front leaves the matches out.
pub fn split_mask(mask: &str) -> (Vec<String>, Vec<String>) {
    let (mut include, mut exclude) = (Vec::new(), Vec::new());
    for part in mask.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match part.strip_prefix('!') {
            Some(rest) => exclude.push(rest.to_owned()),
            None => include.push(part.to_owned()),
        }
    }
    (include, exclude)
}

/// The lines around the selected entry that the preview pane shows.
struct Preview {
    key: (PathBuf, u32),
    first: u32,
    hit: u32,
    lines: Vec<String>,
    styles: Vec<crate::syntax::LineStyles>,
}

pub struct Everywhere {
    preview_on: bool,
    preview: Option<Preview>,
    preview_key: Option<(PathBuf, u32)>,
    preview_task: Option<Task<()>>,
    filters: Filters,
    mask: Entity<InputState>,
    filter_open: bool,
    /// Files lists the entries of the library archives too.
    non_project: bool,
    libraries: Vec<PathBuf>,
    seen: BTreeSet<String>,
    input: Entity<InputState>,
    tab: Tab,
    open: bool,
    sections: [Section; 9],
    result: Option<String>,
    rows: Vec<Row>,
    selected: usize,
    recent_actions: Vec<&'static str>,
    /// [`focused_titles`] of the place the popup was opened from.
    here: Vec<(String, &'static str)>,
    tasks: [Option<Task<()>>; 9],
    scroll: UniformListScrollHandle,
    restore: Option<FocusHandle>,
    focus_pending: bool,
    active: Option<PathBuf>,
    intel: Entity<Intel>,
    backend: Backend,
    _subscription: Subscription,
    _mask_subscription: Subscription,
    _index_subscription: Subscription,
}

impl Everywhere {
    pub fn new(backend: Backend, intel: Entity<Intel>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => this.query_changed(window, cx),
            InputEvent::PressEnter { .. } => this.choose(this.selected, window, cx),
            _ => {}
        });
        let mask = cx.new(|cx| InputState::new(window, cx).placeholder("*.rs, !*.test.*"));
        let on_mask = cx.subscribe_in(&mask, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.query_changed(window, cx);
            }
        });
        // A query asked while the index was still filling came back empty: ask again when it is done.
        let on_index = cx.subscribe_in(&backend.events.clone(), window, |this, _, event: &BackendEvent, window, cx| {
            if matches!(event, BackendEvent::Ide(IdeEvent::IndexState { indexing: false, .. })) && this.open {
                this.query_changed(window, cx);
            }
        });
        Self {
            preview_on: false,
            preview: None,
            preview_key: None,
            preview_task: None,
            filters: Filters::default(),
            non_project: false,
            libraries: Vec::new(),
            mask,
            filter_open: false,
            seen: BTreeSet::new(),
            _mask_subscription: on_mask,
            _index_subscription: on_index,
            input,
            tab: Tab::All,
            open: false,
            sections: Default::default(),
            result: None,
            rows: Vec::new(),
            selected: 0,
            recent_actions: Vec::new(),
            here: Vec::new(),
            tasks: Default::default(),
            scroll: UniformListScrollHandle::new(),
            restore: None,
            focus_pending: false,
            active: None,
            intel,
            backend,
            _subscription: subscription,
        }
    }

    pub fn preview_lines(&self) -> Vec<String> {
        self.preview.as_ref().map(|p| p.lines.clone()).unwrap_or_default()
    }

    pub fn toggle_preview(&mut self, cx: &mut Context<Self>) {
        self.preview_on = !self.preview_on;
        self.preview_key = None;
        self.preview = None;
        cx.notify();
    }

    /// Loads the lines around the selected file, symbol or text hit when it is not what the pane shows.
    fn sync_preview(&mut self, cx: &mut Context<Self>) {
        let entry = match self.rows.get(self.selected) {
            Some(Row::Entry(sec, n)) => self.sections[sec.index()].entries.get(*n),
            _ => None,
        };
        let key = entry
            .filter(|e| e.action.is_none() && (self.backend.is_remote() || e.path.is_file()))
            .map(|e| (e.path.clone(), e.pos.map_or(0, |p| p.line)));
        if key == self.preview_key {
            return;
        }
        self.preview_key = key.clone();
        let Some((path, line)) = key else {
            self.preview = None;
            return;
        };
        let first = line.saturating_sub(PREVIEW_BEFORE);
        let read = cx.background_spawn({
            let (path, host) = (path.clone(), self.backend.host.clone());
            async move {
                let text = crate::backend::read_text(&host, &path).unwrap_or_default();
                text.lines()
                    .skip(first as usize)
                    .take((line - first + PREVIEW_AFTER) as usize)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            }
        });
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let lines = read.await;
            this.update(cx, |this, cx| {
                if this.preview_key.as_ref() == Some(&(path.clone(), line)) {
                    let lang = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
                    let styles = crate::syntax::line_styles(&lang, &lines, cx);
                    this.preview = Some(Preview { key: (path, line), first, hit: line, lines, styles });
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    fn preview_pane(&self, cx: &App) -> Option<Div> {
        let p = self.preview.as_ref().filter(|p| Some(&p.key) == self.preview_key.as_ref())?;
        let theme = cx.theme();
        let lines = p.lines.iter().zip(&p.styles).enumerate().map(|(n, (text, styles))| {
            let line = p.first + n as u32;
            div()
                .flex()
                .flex_row()
                .gap_2()
                .px_2()
                .h(px(18.))
                .when(line == p.hit, |d| d.bg(theme::palette(cx).current_line))
                .child(div().w(px(36.)).text_color(theme.muted_foreground).child(format!("{}", line + 1)))
                .child(StyledText::new(text.clone()).with_highlights(styles.clone()))
        });
        Some(
            div()
                .h(px(160.))
                .flex_none()
                .font_family(theme.mono_font_family.clone())
                .overflow_hidden()
                .border_t_1()
                .border_color(theme.border)
                .children(lines),
        )
    }

    /// The archives "Include non-project items" searches.
    pub fn set_libraries(&mut self, libraries: Vec<PathBuf>) {
        self.libraries = libraries;
    }

    pub fn toggle_non_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab == Tab::Files {
            self.non_project = !self.non_project;
            self.query_changed(window, cx);
        }
    }

    /// Whether the funnel of the shown tab leaves something out.
    pub fn filter_active(&self, cx: &App) -> bool {
        match self.tab {
            Tab::Files => !self.filters.types.is_empty(),
            Tab::Classes => !self.filters.kinds[0].is_empty(),
            Tab::Symbols => !self.filters.kinds[1].is_empty(),
            Tab::Text => !self.mask.read(cx).value().trim().is_empty(),
            _ => false,
        }
    }

    /// The funnel popup of the shown tab: file types, symbol kinds or the file mask; its rows toggle by index.
    pub fn toggle_filter(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.tab {
            Tab::Files => {
                let Some(ext) = self.seen.iter().nth(index).cloned() else { return };
                if !self.filters.types.remove(&ext) {
                    self.filters.types.insert(ext);
                }
            }
            Tab::Classes | Tab::Symbols => {
                let (n, list): (usize, &[SymbolKind]) =
                    if self.tab == Tab::Classes { (0, &CLASS_KINDS) } else { (1, &SYMBOL_KINDS) };
                let Some(kind) = list.get(index).copied() else { return };
                if !self.filters.kinds[n].remove(&kind) {
                    self.filters.kinds[n].insert(kind);
                }
            }
            _ => return,
        }
        self.query_changed(window, cx);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn generation(&self, sec: Sec) -> u64 {
        self.sections[sec.index()].generation
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn input(&self) -> &Entity<InputState> {
        &self.input
    }

    pub fn entries(&self, sec: Sec) -> &[Entry] {
        &self.sections[sec.index()].entries
    }

    /// The calculator's result, shown above the matches.
    pub fn result(&self) -> Option<&str> {
        self.result.as_deref()
    }

    pub fn titles(&self) -> Vec<&'static str> {
        self.rows.iter().filter_map(|r| if let Row::Head(s) = r { Some(s.title()) } else { None }).collect()
    }

    pub fn show(&mut self, tab: Tab, active: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.restore = window.focused(cx).filter(|_| !self.open);
        if !self.open {
            self.here = focused_titles(window, cx);
        }
        self.tab = tab;
        self.active = active;
        self.open = true;
        self.focus_pending = true;
        self.input.update(cx, |i, cx| i.set_value("", window, cx));
        self.query_changed(window, cx);
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        self.cancel_all();
        if let Some(handle) = self.restore.take() {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    pub fn set_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.tab = tab;
        self.filter_open = false;
        self.query_changed(window, cx);
    }

    fn cancel_all(&mut self) {
        for (section, task) in self.sections.iter_mut().zip(&mut self.tasks) {
            section.generation += 1;
            *task = None;
            if let Some(id) = section.request.take() {
                self.backend.host.cancel_request(id);
            }
        }
    }

    fn query_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut query = self.input.read(cx).value().to_string();
        if let Some((tab, rest)) = split_command(&query) {
            self.tab = tab;
            query = rest.to_owned();
            self.input.update(cx, |i, cx| i.set_value(query.clone(), window, cx));
        }
        self.cancel_all();
        self.selected = 0;
        let commands = command_list(&query);
        let section = &mut self.sections[Sec::Commands.index()];
        section.entries = commands
            .into_iter()
            .map(|(name, label)| Entry {
                label: name,
                detail: label.to_owned(),
                icon: "search",
                marks: Vec::new(),
                path: PathBuf::new(),
                pos: None,
                action: None,
                args: None,
            })
            .collect();
        let listing = !section.entries.is_empty();
        self.result = (self.tab == Tab::All).then(|| crate::calculator::calculate(&query)).flatten();
        let wanted = if listing {
            Vec::new()
        } else if directories(self.tab, &query).is_some() {
            vec![Sec::Files]
        } else {
            sections_for(self.tab, query.trim().is_empty())
        };
        for sec in SECTIONS.into_iter().filter(|s| *s != Sec::Commands) {
            let section = &mut self.sections[sec.index()];
            if !wanted.contains(&sec) {
                *section = Section { generation: section.generation, ..Default::default() };
                continue;
            }
            section.limit = if self.tab == Tab::All { ALL_LIMIT } else { TAB_LIMIT };
            self.run(sec, query.trim().to_owned(), window, cx);
        }
        self.rebuild(cx);
    }

    fn run(&mut self, sec: Sec, query: String, window: &mut Window, cx: &mut Context<Self>) {
        let i = sec.index();
        let limit = self.sections[i].limit;
        self.sections[i].generation += 1;
        let generation = self.sections[i].generation;
        if let Some(id) = self.sections[i].request.take() {
            self.backend.host.cancel_request(id);
        }
        let backend = self.backend.clone();
        let off_types = self.filters.types.clone();
        let off_kinds = self.filters.kinds[usize::from(self.tab == Tab::Symbols)].clone();
        let mask = self.mask.read(cx).value().to_string();
        let publish = move |this: &mut Self, mut entries: Vec<Entry>, cx: &mut Context<Self>| {
            if sec == Sec::Files {
                this.seen.extend(entries.iter().map(|e| extension(&e.path)));
                entries.retain(|e| !off_types.contains(&extension(&e.path)));
            }
            let section = &mut this.sections[i];
            if section.generation == generation {
                section.more = entries.len() as u32 > limit;
                section.entries = entries.into_iter().take(limit as usize).collect();
                this.rebuild(cx);
            }
        };
        match sec {
            Sec::Commands => {}
            Sec::RecentActions => {
                let titles: Vec<_> = action_titles().into_iter().chain(self.here.clone()).collect();
                let entries = self
                    .recent_actions
                    .iter()
                    .filter_map(|name| titles.iter().find(|(_, n)| n == name))
                    .map(|(title, name)| action_entry(title, name, Vec::new()))
                    .collect();
                publish(self, entries, cx);
            }
            Sec::Actions => {
                let mut hits: Vec<_> = action_titles()
                    .into_iter()
                    .chain(self.here.clone())
                    .filter_map(|(title, name)| {
                        match_title(&title, &query).map(|(score, at)| {
                            (
                                score,
                                action_entry(
                                    &title,
                                    name,
                                    marks_of(&title, &at.iter().map(|&a| a as u32).collect::<Vec<_>>()),
                                ),
                            )
                        })
                    })
                    .collect();
                // Ask the platform only when a matching command is requested. Never read the
                // clipboard from the workspace's per-frame render path.
                let title = "Compare with Clipboard";
                if self.active.is_some()
                    && let Some((score, at)) = match_text(title, &query)
                    && crate::compare::clipboard_has_text(cx)
                {
                    let marks = marks_of(title, &at.iter().map(|&a| a as u32).collect::<Vec<_>>());
                    hits.push((score, action_entry(title, crate::actions::CompareWithClipboard.name(), marks)));
                }
                for (id, name) in crate::recorder::names(cx) {
                    for delete in [false, true] {
                        let title = format!("{} Macro · {name}", if delete { "Delete" } else { "Play" });
                        if let Some((score, at)) = match_text(&title, &query) {
                            let marks = marks_of(&title, &at.iter().map(|&a| a as u32).collect::<Vec<_>>());
                            let action = crate::recorder::NamedMacro { id, delete };
                            let mut entry = action_entry(&title, action.name(), marks);
                            entry.args = serde_json::to_value(action).ok();
                            hits.push((score, entry));
                        }
                    }
                }
                for list in crate::quicklists::lists(cx) {
                    let title = format!("{} · {}", crate::locale::text("Quick List"), list.name);
                    if let Some((score, at)) = match_text(&title, &query) {
                        let marks = marks_of(&title, &at.iter().map(|&a| a as u32).collect::<Vec<_>>());
                        let action = crate::quicklists::ShowQuickList { id: list.id };
                        let mut entry = action_entry(&title, action.name(), marks);
                        entry.args = serde_json::to_value(action).ok();
                        hits.push((score, entry));
                    }
                }
                let (facts, window) = (crate::plugins::ui::facts(&backend, cx), backend.window.clone());
                let offered = |c: &crate::plugins::PluginCommand| crate::plugins::ui::offered(c, &facts);
                hits.extend(crate::plugins::ui::commands(&window, cx).into_iter().filter(offered).filter_map(|c| {
                    let title = c.title();
                    match_text(&title, &query).map(|(score, at)| {
                        let marks = marks_of(&title, &at.iter().map(|&a| a as u32).collect::<Vec<_>>());
                        let mut entry = action_entry(&title, crate::plugins::RUN_COMMAND, marks);
                        entry.detail = c.plugin_name.clone();
                        entry.args = Some(c.args());
                        (score, entry)
                    })
                }));
                hits.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
                publish(self, hits.into_iter().map(|(_, e)| e).collect(), cx);
            }
            Sec::Endpoints => {
                let want = limit + 1;
                let call = move |cx: &App| {
                    backend.call_trusted(cx, move |host, w| async move {
                        let root = host.project_root(&w)?;
                        let found = ops::routes::routes_search(&host, &w, query, want).await?;
                        Ok(found
                            .into_iter()
                            .map(|e| {
                                let path = e.path.to_path_buf();
                                let rel = path.strip_prefix(&root).unwrap_or(&path).to_string_lossy().into_owned();
                                let label = format!("{} {}", e.method, e.url);
                                Entry {
                                    marks: Vec::new(),
                                    icon: crate::icons::file_icon_name(&rel),
                                    detail: format!("{}.{} {rel}", e.controller, e.method_name),
                                    label,
                                    path,
                                    pos: Some(Pos::new(e.line, e.col)),
                                    action: None,
                                    args: None,
                                }
                            })
                            .collect::<Vec<_>>())
                    })
                };
                self.tasks[i] = Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor().timer(ENDPOINTS_DELAY).await;
                    let Ok(call) = cx.update(|_, cx| call(cx)) else { return };
                    let entries = call.await.unwrap_or_default();
                    this.update(cx, |this, cx| publish(this, entries, cx)).ok();
                }));
            }
            Sec::Text => {
                let id = RequestId::next();
                self.sections[i].request = Some(id);
                let (include, exclude) = if self.tab == Tab::Text { split_mask(&mask) } else { Default::default() };
                let search = SearchQuery {
                    pattern: query,
                    is_regex: false,
                    case_sensitive: false,
                    whole_word: false,
                    include,
                    exclude,
                    scope: SearchScope::Project,
                    max_matches: limit + 1,
                    context: SearchContext::Any,
                    include_excluded: false,
                    skip_large_files: false,
                };
                let (tx, mut rx) = futures::channel::mpsc::unbounded();
                let call = backend.call(cx, move |host, w| async move {
                    let sink = Channel::new(move |event| {
                        tx.unbounded_send(event).ok();
                    });
                    ops::search::search_start(&host, &w, id, search, sink).await
                });
                self.tasks[i] = Some(cx.spawn_in(window, async move |this, cx| {
                    let mut entries: Vec<Entry> = Vec::new();
                    while let Some(event) = rx.next().await {
                        if let SearchEvent::File { file } = event {
                            for m in file.matches {
                                let text = m.text.trim_start();
                                let cut = m.text.len() - text.len();
                                let marks = m
                                    .ranges
                                    .iter()
                                    .map(|&(a, b)| {
                                        (crate::lsp::utf16_to_byte(&m.text, a), crate::lsp::utf16_to_byte(&m.text, b))
                                    })
                                    .filter(|&(a, b)| a >= cut && b > a)
                                    .map(|(a, b)| a - cut..b - cut)
                                    .collect();
                                entries.push(Entry {
                                    label: text.chars().take(200).collect(),
                                    detail: format!("{}:{}", file.rel_path, m.line + 1),
                                    icon: crate::icons::file_icon_name(&file.rel_path),
                                    marks,
                                    path: file.path.to_path_buf(),
                                    pos: Some(Pos::new(m.line, m.text_offset + m.ranges.first().map_or(0, |r| r.0))),
                                    action: None,
                                    args: None,
                                });
                            }
                            let snapshot = entries.clone();
                            if this.update(cx, |this, cx| publish(this, snapshot, cx)).is_err() {
                                return;
                            }
                        }
                    }
                    call.await.ok();
                }));
            }
            Sec::Files if let Some(name) = directories(self.tab, &query).map(str::to_owned) => {
                let call = backend.call(cx, move |host, w| async move {
                    let root = host.project(&w)?.root.clone();
                    let found = ops::nav::find_dirs(&host, &w, name, limit + 1).await?;
                    let entry = |m: ide_index::FileMatch| Entry {
                        icon: "folder",
                        ..file_entry(m.path.to_path_buf(), m.rel_path, &m.indices, &root)
                    };
                    Ok(found.into_iter().map(entry).collect::<Vec<_>>())
                });
                self.tasks[i] = Some(cx.spawn_in(window, async move |this, cx| {
                    let found = call.await.unwrap_or_default();
                    this.update(cx, |this, cx| publish(this, found, cx)).ok();
                }));
            }
            Sec::Recent | Sec::Files | Sec::Classes | Sec::Symbols => {
                let outside = sec == Sec::Files && self.tab == Tab::Files && self.non_project && !query.is_empty();
                let libraries = if outside { self.libraries.clone() } else { Vec::new() };
                let (query, pos) = match sec {
                    Sec::Files => {
                        let (name, pos) = crate::quick::split_location(&query);
                        (name.to_owned(), pos)
                    }
                    _ => (query, None),
                };
                let call = backend.call(cx, move |host, w| async move {
                    let root = host.project_root(&w)?;
                    let want = limit as usize + 1;
                    let want_files = if sec == Sec::Files { want * 2 } else { want };
                    Ok(match sec {
                        Sec::Recent => ops::nav::recent_files(&host, &w)?
                            .into_iter()
                            .take(RECENT_LIMIT)
                            .map(|p| file_entry(p.to_path_buf(), String::new(), &[], &root))
                            .collect(),
                        Sec::Files => {
                            let mut found = ops::nav::find_files(&host, &w, query.clone(), want_files as u32).await?;
                            if !libraries.is_empty() {
                                let roots = libraries.into_iter().map(Into::into).collect();
                                let entries =
                                    ops::nav::find_library_files(&host, &w, roots, query, want_files as u32).await?;
                                found.extend(entries);
                            }
                            found
                        }
                        .into_iter()
                        .map(|m| Entry { pos, ..file_entry(m.path.to_path_buf(), m.rel_path, &m.indices, &root) })
                        .collect(),
                        _ => {
                            let filter = if sec == Sec::Classes { SymbolFilter::Types } else { SymbolFilter::All };
                            let over = if sec == Sec::Symbols { want * 2 } else { want };
                            ops::nav::find_symbols(&host, &w, query, filter, over as u32)
                                .await?
                                .into_iter()
                                .filter(|m| (sec == Sec::Classes || !is_type(m.kind)) && !off_kinds.contains(&m.kind))
                                .map(|m| Entry {
                                    marks: unit_marks(&m.name, &m.indices),
                                    icon: crate::deco_ui::symbol_icon(m.kind),
                                    detail: format!("{} {}", m.container.unwrap_or_default(), m.rel_path)
                                        .trim()
                                        .to_owned(),
                                    label: m.name,
                                    path: m.path.to_path_buf(),
                                    pos: Some(m.range.start),
                                    action: None,
                                    args: None,
                                })
                                .collect::<Vec<_>>()
                        }
                    })
                });
                self.tasks[i] = Some(cx.spawn_in(window, async move |this, cx| {
                    let entries = call.await.unwrap_or_default();
                    this.update(cx, |this, cx| publish(this, entries, cx)).ok();
                }));
            }
        }
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rows.clear();
        self.rows.extend(self.result.is_some().then_some(Row::Result));
        for sec in SECTIONS {
            let section = &self.sections[sec.index()];
            if section.entries.is_empty() {
                continue;
            }
            if self.tab == Tab::All && sec != Sec::Commands {
                self.rows.push(Row::Head(sec));
            }
            self.rows.extend((0..section.entries.len()).map(|n| Row::Entry(sec, n)));
            if section.more {
                self.rows.push(Row::More(sec));
            }
        }
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
        let picks = |r: &Row| matches!(r, Row::Entry(..) | Row::Result);
        if !self.rows.get(self.selected).is_some_and(picks) {
            self.selected = self.rows.iter().position(picks).unwrap_or(0);
        }
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let mut i = self.selected as isize;
        loop {
            i += delta;
            match self.rows.get(usize::try_from(i).unwrap_or(usize::MAX)) {
                Some(Row::Head(_)) => {}
                Some(_) => break,
                None => return,
            }
        }
        self.selected = i as usize;
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    pub fn choose(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.rows.get(row).copied() {
            Some(Row::Result) => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.result.clone().unwrap_or_default()));
                self.close(window, cx);
            }
            Some(Row::More(sec)) => {
                let query = self.input.read(cx).value().trim().to_owned();
                let step = if self.tab == Tab::All { MORE_ALL } else { MORE_TAB };
                self.sections[sec.index()].limit += step;
                self.run(sec, query, window, cx);
            }
            Some(Row::Entry(Sec::Commands, n)) => {
                let label = self.sections[Sec::Commands.index()].entries[n].detail.clone();
                if let Some((tab, _)) = TABS.iter().find(|(_, l)| *l == label) {
                    self.tab = *tab;
                }
                self.input.update(cx, |i, cx| i.set_value("", window, cx));
                self.query_changed(window, cx);
            }
            Some(Row::Entry(sec, n)) => {
                let entry = self.sections[sec.index()].entries[n].clone();
                self.close(window, cx);
                if let Some(name) = entry.action {
                    if entry.args.is_none() {
                        self.recent_actions.retain(|a| *a != name);
                        self.recent_actions.insert(0, name);
                        self.recent_actions.truncate(RECENT_LIMIT);
                    }
                    if name == crate::plugins::RUN_COMMAND {
                        crate::plugins::choose_command(entry.args.clone(), cx);
                    }
                    if let Some(action) = entry.build_action(cx) {
                        window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
                    }
                } else {
                    self.intel.update(cx, |i, cx| i.open(entry.path, entry.pos, cx));
                }
            }
            _ => {}
        }
    }
}

impl Everywhere {
    fn filter_popup(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let rows: Vec<(String, bool)> = match self.tab {
            Tab::Files => self.seen.iter().map(|e| (format!(".{e}"), !self.filters.types.contains(e))).collect(),
            Tab::Classes | Tab::Symbols => {
                let (n, list): (usize, &[SymbolKind]) =
                    if self.tab == Tab::Classes { (0, &CLASS_KINDS) } else { (1, &SYMBOL_KINDS) };
                list.iter().map(|k| (kind_label(*k).to_owned(), !self.filters.kinds[n].contains(k))).collect()
            }
            _ => Vec::new(),
        };
        let title = match self.tab {
            Tab::Files => "File Types",
            Tab::Classes => "Kinds",
            Tab::Symbols => "Symbol Kinds",
            _ => "File mask",
        };
        div()
            .id("se-filter-popup")
            .debug_selector(|| "se-filter-popup".to_owned())
            .occlude()
            .absolute()
            .top(metrics::titlebar())
            .right(px(8.))
            .w(px(240.))
            .max_h(px(360.))
            .overflow_y_scroll()
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(metrics::POPUP_RADIUS)
            .border_1()
            .border_color(p.border_popup)
            .bg(p.popup)
            .shadow_lg()
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(title))
            .when(self.tab == Tab::Text, |d| d.child(Input::new(&self.mask)))
            .children(rows.into_iter().enumerate().map(|(i, (label, on))| {
                div()
                    .id(("se-filter-row", i))
                    .debug_selector(move || format!("se-filter-row-{i}"))
                    .child(Checkbox::new(("se-filter-box", i)).label(label).checked(on))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| this.toggle_filter(i, window, cx)),
                    )
            }))
            .into_any_element()
    }
}

impl Entry {
    fn build_action(&self, cx: &App) -> Option<Box<dyn Action>> {
        let name = self.action?;
        if name == crate::recorder::NamedMacro::name_for_type() {
            return Some(Box::new(serde_json::from_value::<crate::recorder::NamedMacro>(self.args.clone()?).ok()?));
        }
        if name == crate::quicklists::ShowQuickList::name_for_type() {
            return Some(Box::new(
                serde_json::from_value::<crate::quicklists::ShowQuickList>(self.args.clone()?).ok()?,
            ));
        }
        cx.build_action(name, None).ok()
    }
}

fn action_entry(title: &str, name: &'static str, marks: Vec<Range<usize>>) -> Entry {
    Entry {
        label: title.to_owned(),
        detail: String::new(),
        icon: "symbol-event",
        marks,
        path: PathBuf::new(),
        pos: None,
        action: Some(name),
        args: None,
    }
}

fn file_entry(path: PathBuf, rel: String, indices: &[u32], root: &std::path::Path) -> Entry {
    let rel = if rel.is_empty() { path.strip_prefix(root).unwrap_or(&path).display().to_string() } else { rel };
    let label = path.file_name().map_or_else(|| rel.clone(), |n| n.to_string_lossy().into_owned());
    let skip = rel.encode_utf16().count() - label.encode_utf16().count();
    let in_name: Vec<u32> = indices.iter().filter(|&&i| i as usize >= skip).map(|&i| i - skip as u32).collect();
    Entry {
        marks: unit_marks(&label, &in_name),
        icon: crate::icons::file_icon_name(&label),
        label,
        detail: rel,
        path,
        pos: None,
        action: None,
        args: None,
    }
}

impl Render for Everywhere {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        if std::mem::take(&mut self.focus_pending) {
            self.input.update(cx, |i, cx| i.focus(window, cx));
        }
        if self.preview_on {
            self.sync_preview(cx);
        }
        let p = *theme::palette(cx);
        let tabs = TABS
            .iter()
            .map(|&(tab, label)| {
                div()
                    .id(label)
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .when(tab == self.tab, |d| d.bg(p.selected))
                    .when(tab != self.tab, |d| d.hover(|d| d.bg(p.hover)))
                    .child(crate::locale::text(label))
                    .on_click(cx.listener(move |this, _, window, cx| this.set_tab(tab, window, cx)))
            })
            .collect::<Vec<_>>();
        let eye = div()
            .id("se-preview")
            .debug_selector(|| "se-preview".to_owned())
            .ml_auto()
            .size(px(26.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .tooltip(theme::tooltip("Preview"))
            .when(self.preview_on, |d| d.bg(p.selected))
            .when(!self.preview_on, |d| d.hover(|d| d.bg(p.hover)))
            .child(crate::icons::icon("editor-preview", metrics::ICON, cx))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_preview(cx)));
        let pane = self.preview_on.then(|| self.preview_pane(cx)).flatten();
        let funnel = matches!(self.tab, Tab::Files | Tab::Classes | Tab::Symbols | Tab::Text).then(|| {
            let on = self.filter_active(cx);
            div()
                .id("se-filter")
                .debug_selector(|| "se-filter".to_owned())
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(on || self.filter_open, |d| d.bg(p.selected))
                .when(!on && !self.filter_open, |d| d.hover(|d| d.bg(p.hover)))
                .child(crate::icons::icon("filter", metrics::ICON, cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.filter_open = !this.filter_open;
                    cx.notify();
                }))
        });
        let popup = self.filter_open.then(|| self.filter_popup(cx));
        let height = (self.rows.len() as f32 * f32::from(metrics::row())).min(480.);
        let list = uniform_list(
            "everywhere-rows",
            self.rows.len(),
            cx.processor(move |this, range: Range<usize>, window, cx| {
                let p = *theme::palette(cx);
                range
                    .filter_map(|i| this.rows.get(i).copied().map(|row| (i, row)))
                    .map(|(i, row)| match row {
                        Row::Head(sec) => div()
                            .id(("head", i))
                            .w_full()
                            .h(metrics::row())
                            .px_2()
                            .flex()
                            .items_center()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_secondary)
                            .child(crate::locale::text(sec.title()))
                            .into_any_element(),
                        Row::Result => div()
                            .id(("result", i))
                            .debug_selector(|| "calculator-result".to_owned())
                            .w_full()
                            .h(metrics::row())
                            .px_2()
                            .rounded(metrics::control_radius())
                            .flex()
                            .gap_2()
                            .items_center()
                            .cursor_pointer()
                            .when(i == this.selected, |d| d.bg(p.selected))
                            .when(i != this.selected, |d| d.hover(|d| d.bg(p.hover)))
                            .child(crate::icons::icon("evaluate-expression", metrics::ICON, cx))
                            .child(
                                crate::locale::text("Result: {}")
                                    .replace("{}", this.result.as_deref().unwrap_or_default()),
                            )
                            .child(
                                div()
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_secondary)
                                    .child(crate::locale::text("Copy to Clipboard")),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| this.choose(i, window, cx)))
                            .into_any_element(),
                        Row::More(_) => div()
                            .id(("more", i))
                            .w_full()
                            .h(metrics::row())
                            .px_2()
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .text_color(p.fg_secondary)
                            .when(i == this.selected, |d| d.bg(p.selected))
                            .child(crate::locale::text("More\u{2026}"))
                            .on_click(cx.listener(move |this, _, window, cx| this.choose(i, window, cx)))
                            .into_any_element(),
                        Row::Entry(sec, n) => {
                            let e = &this.sections[sec.index()].entries[n];
                            let marks = e.marks.iter().map(|r| {
                                (
                                    r.clone(),
                                    HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() },
                                )
                            });
                            let keys =
                                e.build_action(cx).and_then(|a| crate::ctxmenu::shortcut(window, a.as_ref(), None));
                            div()
                                .id(("entry", i))
                                .w_full()
                                .px_2()
                                .h(metrics::row())
                                .rounded(metrics::control_radius())
                                .flex()
                                .flex_row()
                                .gap_2()
                                .items_center()
                                .cursor_pointer()
                                .overflow_hidden()
                                .when(i == this.selected, |d| d.bg(p.selected))
                                .when(i != this.selected, |d| d.hover(|d| d.bg(p.hover)))
                                .child(crate::icons::icon(e.icon, metrics::ICON, cx))
                                .child(StyledText::new(e.label.clone()).with_highlights(marks))
                                .child(
                                    div()
                                        .text_size(metrics::fs_small())
                                        .text_color(p.fg_secondary)
                                        .child(e.detail.clone()),
                                )
                                .children(keys.map(|keys| {
                                    div()
                                        .ml_auto()
                                        .debug_selector(|| "entry-keys".to_owned())
                                        .text_size(metrics::fs_small())
                                        .text_color(p.fg_secondary)
                                        .child(keys)
                                }))
                                .on_click(cx.listener(move |this, _, window, cx| this.choose(i, window, cx)))
                                .into_any_element()
                        }
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .h(px(height));
        div()
            .key_context("QuickOpen")
            .on_action(cx.listener(|this, _: &ToggleNonProject, window, cx| this.toggle_non_project(window, cx)))
            .on_action(cx.listener(|this, _: &QuickUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &QuickDown, _, cx| this.step(1, cx)))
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
                    .w(px(680.))
                    .max_h(px(600.))
                    .flex()
                    .flex_col()
                    .rounded(metrics::POPUP_RADIUS)
                    .border_1()
                    .border_color(p.border_popup)
                    .bg(p.popup)
                    .text_color(p.fg)
                    .shadow_lg()
                    .relative()
                    .child(
                        div()
                            .h(px(44.))
                            .px_2()
                            .flex()
                            .flex_row()
                            .gap_1()
                            .items_center()
                            .children(tabs)
                            .child(eye)
                            .children(funnel),
                    )
                    .child(
                        div()
                            .h(px(30.))
                            .px_2()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(Input::new(&self.input)))
                            .when(self.tab == Tab::Files, |d| {
                                d.child(
                                    div()
                                        .id("se-non-project")
                                        .debug_selector(|| "se-non-project".to_owned())
                                        .flex_none()
                                        .tooltip(theme::tooltip("\u{2325}N"))
                                        .child(
                                            Checkbox::new("se-non-project-box")
                                                .label(crate::locale::text("Include non-project items"))
                                                .checked(self.non_project),
                                        )
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, window, cx| this.toggle_non_project(window, cx)),
                                        ),
                                )
                            })
                            .when(self.tab == Tab::All, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .debug_selector(|| "se-hint".to_owned())
                                        .text_size(metrics::fs_small())
                                        .text_color(p.fg_subtle)
                                        .child(crate::locale::text("Type / to see commands")),
                                )
                            }),
                    )
                    .child(list)
                    .children(pane)
                    .children(popup),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{DoubleShift, Entry, Tab, file_entry, match_text, match_title, split_command, unit_marks};
    use std::time::{Duration, Instant};

    #[test]
    fn an_action_is_found_by_its_russian_and_its_english_name() {
        crate::locale::set("ru");
        let title = crate::locale::text("Agent Settings").to_string();
        let found = |query: &str| match_title(&title, query).map(|(_, marks)| marks.len());
        let hits = (found("настройки"), found("agent sett"), found("nothing"));
        crate::locale::set("en");
        assert_eq!(hits, (Some(9), Some(0), None));
        assert!(match_title(&title, "agent").is_none());
    }

    #[test]
    fn commands_pick_a_tab() {
        assert_eq!(split_command("/files main"), Some((Tab::Files, "main")));
        assert_eq!(split_command("/Actions "), Some((Tab::Actions, "")));
        assert_eq!(split_command("/nothing x"), None);
        assert_eq!(split_command("files x"), None);
    }

    #[test]
    fn a_slash_lists_the_commands_that_start_with_the_word() {
        let names = |q: &str| super::command_list(q).into_iter().map(|c| c.0).collect::<Vec<_>>();
        assert_eq!(names("/fi"), ["/files"]);
        assert_eq!(names("/").len(), 6);
        assert!(names("/files x").is_empty() && names("src/a").is_empty() && names("/zz").is_empty());
    }

    #[test]
    fn matching_prefers_substring_then_humps() {
        let (exact, _) = match_text("Save", "save").unwrap();
        let (inner, _) = match_text("Save All", "all").unwrap();
        assert!(exact > inner);
        assert_eq!(match_text("Save All", "sa").unwrap().1, vec![0, 1]);
        assert_eq!(match_text("GoToLine", "gtl").unwrap().1, vec![0, 2, 4]);
        assert!(match_text("Save", "xyz").is_none());
        assert_eq!(match_text("Go to Line", "go line").unwrap().1, vec![0, 1, 6, 7, 8, 9]);
    }

    #[test]
    fn two_shifts_fire_unless_a_key_came_between() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut d = DoubleShift::default();
        assert!(!d.modifiers(true, false, at(0)));
        assert!(!d.modifiers(false, false, at(50)));
        assert!(d.modifiers(true, false, at(100)));
        assert!(!d.modifiers(false, false, at(150)));
        assert!(!d.modifiers(true, false, at(200)));
        d.key("a");
        assert!(!d.modifiers(false, false, at(210)));
        assert!(!d.modifiers(true, false, at(220)));
        assert!(!d.modifiers(false, false, at(230)));
        assert!(!d.modifiers(true, false, at(800)));
    }

    #[test]
    fn the_release_of_shift_reported_as_a_keystroke_does_not_cancel_the_gesture() {
        let t = Instant::now();
        let at = |ms| t + Duration::from_millis(ms);
        let mut d = DoubleShift::default();
        assert!(!d.modifiers(true, false, at(0)));
        assert!(!d.modifiers(false, false, at(50)));
        d.key("shift");
        assert!(d.modifiers(true, false, at(100)));
    }

    #[test]
    fn match_highlights_count_utf16_units() {
        let marked = |e: &Entry| e.marks.iter().map(|r| &e.label[r.clone()]).collect::<String>();
        let root = std::path::Path::new("/p");
        let entry = |rel: &str, units: &[u32]| file_entry(root.join(rel), rel.into(), units, root);
        assert_eq!(marked(&entry("🚀docs/readme.md", &[7, 8, 9])), "rea");
        assert_eq!(marked(&entry("notes/𠮷野.md", &[6, 7, 8])), "𠮷野");
        assert_eq!(unit_marks("𠮷Order", &[2, 3]), [4..5, 5..6]);
    }
}
