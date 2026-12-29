//! Find and replace in files; also lists the references the editor asks for.

use crate::backend::Backend;
use crate::lsp::{self, Intel, IntelEvent};
use crate::prompt::{Choice, Level, Overlay, Prompt};
use futures::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeResult, Pos, RequestId, TextEdit};
use ide_host::ops::{self, Channel, search::SearchEvent, syntax::FunctionExtent};
use ide_lsp::types::ReferenceAccess;
use ide_search::{LineMatch, ProjectFileSet, ReplaceEvent, ReplaceTarget, SearchContext, SearchQuery, SearchScope};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

actions!(search, [ResultUp, ResultDown, ResultOpen, FindInFiles]);

/// Matches kept; the host stops there and the list says so.
pub const MAX_MATCHES: u32 = 1000;

pub struct Hit {
    pub line: u32,
    pub text: String,
    /// UTF-16 column ranges in `text`.
    pub ranges: Vec<(u32, u32)>,
    pub offset: u32,
    pub access: Option<ReferenceAccess>,
    /// Checksum of what the last match has after `text`; the replace compares it with the file.
    rest: Option<u32>,
}

impl Hit {
    /// Where each match starts in the file.
    fn starts(&self) -> impl Iterator<Item = Pos> + '_ {
        self.ranges.iter().map(|r| Pos::new(self.line, self.offset + r.0))
    }
}

/// Where `positions` of a text are after `edits` of it (disjoint, in document order, in the original coordinates).
/// A position inside replaced text is dropped.
fn moved(positions: &HashSet<Pos>, edits: &[TextEdit]) -> HashSet<Pos> {
    let mut sorted: Vec<Pos> = positions.iter().copied().collect();
    sorted.sort();
    // The end of the last edit before the position, in the old and in the new text.
    let (mut before, mut after) = (Pos::new(0, 0), Pos::new(0, 0));
    let shift = |pos: Pos, before: Pos, after: Pos| {
        let col = if pos.line == before.line { pos.col + after.col - before.col } else { pos.col };
        Pos::new(pos.line + after.line - before.line, col)
    };
    let mut edits = edits.iter().peekable();
    let mut out = HashSet::new();
    for pos in sorted {
        while let Some(edit) = edits.next_if(|e| e.range.end <= pos) {
            let start = shift(edit.range.start, before, after);
            let text = edit.new_text.replace("\r\n", "\n").replace('\r', "\n");
            let (lines, last) = (text.matches('\n').count() as u32, text.rsplit('\n').next().unwrap_or_default());
            let from = if lines == 0 { start.col } else { 0 };
            before = edit.range.end;
            after = Pos::new(start.line + lines, from + last.encode_utf16().count() as u32);
        }
        if edits.peek().is_none_or(|e| e.range.start > pos) {
            out.insert(shift(pos, before, after));
        }
    }
    out
}

/// Whether the line begins an import statement: `import a.b.C;`, `from a import C`.
pub fn is_import_statement(line: &str) -> bool {
    let line = line.trim_start();
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let after = |keyword: &str| line.strip_prefix(keyword).filter(|rest| !rest.starts_with(word));
    // `import("./m")` in the middle of an expression is a call.
    after("import").is_some_and(|rest| !rest.trim_start().starts_with('('))
        || after("from").is_some_and(|rest| rest.split(|c| !word(c)).any(|w| w == "import"))
}

/// The scope of a list of usages, by the kind of source root each file is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsageScope {
    All,
    Production,
    Test,
}

const USAGE_SCOPES: [(UsageScope, &str); 3] = [
    (UsageScope::All, "All Places"),
    (UsageScope::Production, "Project Production Files"),
    (UsageScope::Test, "Project Test Files"),
];

pub struct Group {
    pub path: PathBuf,
    pub rel: String,
    pub hits: Vec<Hit>,
    /// Whether a project file is a test; `None` outside the project and for matches of a search.
    pub test: Option<bool>,
}

pub const DEBOUNCE: Duration = Duration::from_millis(150);
/// Rows that only pass by while the list scrolls ask for no function names.
pub const FUNCTIONS_AFTER: Duration = Duration::from_millis(80);
/// Files whose functions are asked for at once: more than a screen of rows.
const MAX_FUNCTION_FILES: usize = 60;
/// Files whose functions are remembered from one search to the next.
const MAX_KNOWN_FUNCTIONS: usize = 200;

/// The innermost of `functions` (enclosing ones first) at `at`. A syntax node can start after the first words of its
/// line (`export function`, `const f = () =>`): those belong to the function too.
fn enclosing_function(functions: &[FunctionExtent], at: Pos) -> Option<&str> {
    let around = functions.iter().rfind(|f| f.range.start <= at && at < f.range.end);
    let declared = functions
        .iter()
        .find(|f| f.range.start.line == at.line && f.range.start.col > at.col)
        .filter(|_| around.is_none_or(|f| f.range.start.line != at.line));
    declared.or(around).map(|f| f.name.as_str())
}
const PREVIEW_BEFORE: u32 = 4;
const PREVIEW_AFTER: u32 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Project,
    Module,
    Directory,
    Named,
}

pub const SCOPES: [(Scope, &str); 4] = [
    (Scope::Project, "In Project"),
    (Scope::Module, "Module"),
    (Scope::Directory, "Directory"),
    (Scope::Named, "Scope"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Named {
    Project,
    Production,
    Test,
    Open,
    Recent,
}

pub const NAMED: [(Named, &str); 5] = [
    (Named::Project, "Project Files"),
    (Named::Production, "Project Production Files"),
    (Named::Test, "Project Test Files"),
    (Named::Open, "Open Files"),
    (Named::Recent, "Recently Viewed Files"),
];

const BUILD_FILES: [&str; 8] = [
    "Cargo.toml",
    "package.json",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "go.mod",
    "CMakeLists.txt",
    "meson.build",
];

/// The nearest folder of `file` (up to `root`) that holds a build file.
pub fn module_root(file: &Path, root: &Path) -> PathBuf {
    file.ancestors()
        .skip(1)
        .take_while(|d| d.starts_with(root))
        .find(|d| BUILD_FILES.iter().any(|b| d.join(b).is_file()))
        .unwrap_or(root)
        .to_path_buf()
}

pub const CONTEXTS: [(SearchContext, &str); 6] = [
    (SearchContext::Any, "Anywhere"),
    (SearchContext::InComments, "In Comments"),
    (SearchContext::InStringLiterals, "In String Literals"),
    (SearchContext::ExceptComments, "Except Comments"),
    (SearchContext::ExceptStringLiterals, "Except String Literals"),
    (SearchContext::ExceptCommentsAndStringLiterals, "Except Comments and String Literals"),
];

const RECENT_MAX: usize = 10;

/// Masks and search strings of earlier searches, newest first; shared by all panels.
#[derive(Default)]
struct Recent {
    masks: Vec<String>,
    finds: Vec<String>,
}

impl Global for Recent {}

fn remember(list: &mut Vec<String>, text: &str) {
    list.retain(|t| t != text);
    list.insert(0, text.to_owned());
    list.truncate(RECENT_MAX);
}

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Masks,
    History,
    UsageScope,
    Options,
    /// The row a right click was on.
    Row(usize),
}

/// The Clear row under the recent searches or masks.
const MENU_CLEAR: usize = usize::MAX;
const MENU_AUTOSCROLL: usize = 0;
const MENU_EXPORT: usize = 1;
const MENU_JUMP: usize = 2;
const MENU_EXCLUDE: usize = 3;

pub enum PanelEvent {
    Opened,
}

#[derive(Default)]
struct Results {
    groups: Vec<Group>,
    rows: Vec<Row>,
    matches: u32,
    limit_hit: bool,
    title: Option<String>,
    origin: Option<(PathBuf, Pos)>,
    listed: Option<SearchQuery>,
    selected: usize,
    excluded: HashSet<(usize, usize)>,
}

struct Tab {
    label: String,
    results: Results,
}

struct Preview {
    first: u32,
    lines: Vec<String>,
    styles: Vec<crate::syntax::LineStyles>,
    hit: u32,
    /// The editor soft-wraps this file.
    wrap: bool,
}

#[derive(Clone, Copy)]
enum Row {
    Head(usize),
    Hit(usize, usize),
}

pub struct SearchPanel {
    pub(crate) workspace: Option<WeakEntity<crate::workspace::Workspace>>,
    intel: Entity<Intel>,
    overlay: Entity<Overlay>,
    backend: Backend,
    query: Entity<InputState>,
    include: Entity<InputState>,
    mask_on: bool,
    menu: Option<(Menu, Point<Pixels>)>,
    exclude: Entity<InputState>,
    replace: Entity<InputState>,
    regex: bool,
    case: bool,
    word: bool,
    dirty: bool,
    listed: Option<SearchQuery>,
    groups: Vec<Group>,
    rows: Vec<Row>,
    matches: u32,
    limit_hit: bool,
    running: bool,
    title: Option<String>,
    origin: Option<(PathBuf, Pos)>,
    excluded: HashSet<(usize, usize)>,
    /// Excluded matches of the list before a replace, at their new places: the search after it excludes them again.
    carried: HashMap<PathBuf, HashSet<Pos>>,
    /// Show read, show write accesses (the usages window's two buttons).
    access: (bool, bool),
    /// Show import statements (the button next to them).
    imports: bool,
    usage_scope: UsageScope,
    /// Autoscroll to Source of the tool window: the arrow keys show the selected row in the editor.
    autoscroll: bool,
    preview_scroll: ScrollHandle,
    tabs: Vec<Tab>,
    live: usize,
    popup: bool,
    replacing: bool,
    preserve_case: bool,
    context: SearchContext,
    scope: Scope,
    named: Named,
    directory: Entity<InputState>,
    active: Option<PathBuf>,
    open_files: Vec<PathBuf>,
    preview: Option<Preview>,
    preview_task: Option<Task<()>>,
    /// The functions of the files in the popup's list. A new search asks again; until then the old answer shows.
    functions: HashMap<PathBuf, Vec<FunctionExtent>>,
    functions_asked: HashSet<PathBuf>,
    functions_wanted: Vec<PathBuf>,
    functions_task: Option<Task<()>>,
    debounce: Option<Task<()>>,
    request: Option<RequestId>,
    task: Option<Task<()>>,
    selected: usize,
    focus: FocusHandle,
    focus_query: bool,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PanelEvent> for SearchPanel {}

impl SearchPanel {
    pub fn new(
        overlay: Entity<Overlay>,
        backend: Backend,
        intel: Entity<Intel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let field = |hint: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(hint))
        };
        let directory = field("Directory", window, cx);
        let (query, include, exclude, replace) = (
            field("Find in files", window, cx),
            field("Files to include, e.g. *.rs", window, cx),
            field("Files to exclude", window, cx),
            field("Replace with", window, cx),
        );
        let subscriptions = vec![
            cx.subscribe_in(&query, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.changed(window, cx),
                InputEvent::PressEnter { .. } if !this.dirty && !this.rows.is_empty() => this.open_selected(cx),
                InputEvent::PressEnter { .. } => this.start(window, cx),
                _ => {}
            }),
            cx.subscribe_in(&include, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.changed(window, cx);
                }
            }),
            cx.subscribe_in(&exclude, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.changed(window, cx);
                }
            }),
            cx.subscribe_in(&directory, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.changed(window, cx);
                }
            }),
            cx.subscribe_in(&intel, window, |this, _, event: &IntelEvent, window, cx| match event {
                IntelEvent::References(title, locations, origin, access) if !this.popup => {
                    this.show_references(title.clone(), locations.clone(), origin.clone(), access.clone(), window, cx)
                }
                _ => {}
            }),
        ];
        let access = crate::session::ui_load(&backend.dirs.data, "usages-access").unwrap_or((true, true));
        let imports = crate::session::ui_load(&backend.dirs.data, "usages-imports").unwrap_or(true);
        let autoscroll = crate::session::ui_load(&backend.dirs.data, "usages-autoscroll").unwrap_or(false);
        Self {
            workspace: None,
            intel,
            overlay,
            backend,
            query,
            include,
            mask_on: true,
            menu: None,
            exclude,
            replace,
            regex: false,
            case: false,
            word: false,
            dirty: true,
            listed: None,
            groups: Vec::new(),
            rows: Vec::new(),
            matches: 0,
            limit_hit: false,
            running: false,
            title: None,
            origin: None,
            excluded: HashSet::new(),
            carried: HashMap::new(),
            access,
            imports,
            usage_scope: UsageScope::All,
            autoscroll,
            preview_scroll: ScrollHandle::new(),
            tabs: Vec::new(),
            live: 0,
            popup: false,
            replacing: false,
            preserve_case: false,
            context: SearchContext::Any,
            scope: Scope::Project,
            named: Named::Project,
            directory,
            active: None,
            open_files: Vec::new(),
            preview: None,
            preview_task: None,
            functions: HashMap::new(),
            functions_asked: HashSet::new(),
            functions_wanted: Vec::new(),
            functions_task: None,
            debounce: None,
            request: None,
            task: None,
            selected: 0,
            focus: cx.focus_handle(),
            focus_query: false,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    pub fn groups(&self) -> &[Group] {
        &self.groups
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn limit_hit(&self) -> bool {
        self.limit_hit
    }

    pub fn query_input(&self) -> &Entity<InputState> {
        &self.query
    }

    pub fn replace_input(&self) -> &Entity<InputState> {
        &self.replace
    }

    pub fn mask_enabled(&self) -> bool {
        self.mask_on
    }

    pub fn toggle_mask(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mask_on = !self.mask_on;
        self.changed(window, cx);
        cx.notify();
    }

    /// The masks of earlier searches, newest first.
    pub fn recent_masks(cx: &mut App) -> Vec<String> {
        cx.default_global::<Recent>().masks.clone()
    }

    pub fn include_input(&self) -> &Entity<InputState> {
        &self.include
    }

    pub fn set_options(&mut self, regex: bool, case: bool, word: bool) {
        (self.regex, self.case, self.word) = (regex, case, word);
    }

    pub fn focus_query(&mut self, cx: &mut Context<Self>) {
        self.focus_query = true;
        cx.notify();
    }

    pub fn set_popup(&mut self, popup: bool) {
        self.popup = popup;
    }

    pub fn set_context(&mut self, active: Option<PathBuf>, open_files: Vec<PathBuf>) {
        self.active = active;
        self.open_files = open_files;
    }

    pub fn set_replacing(&mut self, replacing: bool) {
        self.replacing = replacing;
    }

    pub fn set_scope(&mut self, scope: Scope, named: Named, cx: &mut Context<Self>) {
        (self.scope, self.named) = (scope, named);
        self.dirty = true;
        cx.notify();
    }

    pub fn next_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let at = CONTEXTS.iter().position(|c| c.0 == self.context).unwrap_or(0);
        self.context = CONTEXTS[(at + 1) % CONTEXTS.len()].0;
        self.changed(window, cx);
        cx.notify();
    }

    /// Searches the folder `dir` only.
    pub fn search_in(&mut self, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.set_scope(Scope::Directory, Named::Project, cx);
        let dir = dir.to_string_lossy().into_owned();
        self.directory.update(cx, |i, cx| i.set_value(dir, window, cx));
    }

    pub fn directory_input(&self) -> &Entity<InputState> {
        &self.directory
    }

    pub fn tab_labels(&self) -> Vec<String> {
        (0..self.tabs.len()).map(|i| self.tab_label(i)).collect()
    }

    pub fn preview_lines(&self) -> Vec<String> {
        self.preview.as_ref().map(|p| p.lines.clone()).unwrap_or_default()
    }

    /// The hits the usages window lists now, as (file, line).
    pub fn listed_hits(&self) -> Vec<(String, u32)> {
        self.rows
            .iter()
            .filter_map(|r| {
                if let Row::Hit(g, h) = r {
                    Some((self.groups[*g].rel.clone(), self.groups[*g].hits[*h].line))
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn excluded_count(&self) -> usize {
        self.excluded.len()
    }

    /// A field changed: the popup searches after a pause, the tool window waits for Enter.
    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dirty = true;
        if !self.popup {
            return;
        }
        if self.query.read(cx).value().is_empty() {
            self.cancel();
            self.reset();
            return cx.notify();
        }
        self.debounce = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            this.update_in(cx, |this, window, cx| this.start(window, cx)).ok();
        }));
    }

    /// The query, options and scope of `other` in this panel; the search runs again here.
    pub fn adopt(&mut self, other: &Entity<SearchPanel>, window: &mut Window, cx: &mut Context<Self>) {
        let (text, include, replace, dir, o) = {
            let o = other.read(cx);
            (
                o.query.read(cx).value().to_string(),
                o.include.read(cx).value().to_string(),
                o.replace.read(cx).value().to_string(),
                o.directory.read(cx).value().to_string(),
                (o.regex, o.case, o.word, o.scope, o.named, o.preserve_case, o.context),
            )
        };
        (self.regex, self.case, self.word, self.scope, self.named, self.preserve_case, self.context) = o;
        for (input, value) in
            [(&self.query, text), (&self.include, include), (&self.replace, replace), (&self.directory, dir)]
        {
            input.update(cx, |i, cx| i.set_value(value, window, cx));
        }
        if !self.groups.is_empty() {
            self.open_tab();
        }
        self.start(window, cx);
    }

    fn live_label(&self, cx: &App) -> String {
        self.title.clone().unwrap_or_else(|| {
            let q = self.query.read(cx).value().to_string();
            if q.is_empty() { "Find".into() } else { q }
        })
    }

    fn tab_label(&self, i: usize) -> String {
        self.tabs[i].label.clone()
    }

    fn take_results(&mut self) -> Results {
        Results {
            groups: std::mem::take(&mut self.groups),
            rows: std::mem::take(&mut self.rows),
            matches: std::mem::take(&mut self.matches),
            limit_hit: std::mem::take(&mut self.limit_hit),
            title: self.title.take(),
            origin: self.origin.take(),
            listed: self.listed.take(),
            selected: std::mem::take(&mut self.selected),
            excluded: std::mem::take(&mut self.excluded),
        }
    }

    fn put_results(&mut self, r: Results) {
        (self.groups, self.rows, self.matches, self.limit_hit) = (r.groups, r.rows, r.matches, r.limit_hit);
        (self.title, self.origin) = (r.title, r.origin);
        (self.listed, self.selected, self.excluded) = (r.listed, r.selected, r.excluded);
        self.preview = None;
    }

    /// Keeps the list as a tab of its own; the next result fills a new one.
    pub fn open_tab(&mut self) {
        self.cancel();
        let label = self.title.clone().unwrap_or_else(|| "Find".into());
        if self.tabs.is_empty() {
            self.tabs.push(Tab { label: String::new(), results: Results::default() });
            self.live = 0;
        }
        let results = self.take_results();
        self.tabs[self.live] = Tab { label, results };
        self.tabs.push(Tab { label: String::new(), results: Results::default() });
        self.live = self.tabs.len() - 1;
    }

    /// Selects the results tab `step` places after the shown one, wrapping; `false` with fewer than two tabs.
    pub fn cycle_tab(&mut self, step: isize, cx: &mut Context<Self>) -> bool {
        if self.tabs.len() < 2 {
            return false;
        }
        self.select_tab((self.live as isize + step).rem_euclid(self.tabs.len() as isize) as usize, cx);
        true
    }

    pub fn live_tab(&self) -> usize {
        self.live
    }

    pub fn select_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.tabs.len() || i == self.live {
            return;
        }
        self.cancel();
        let label = self.live_label(cx);
        let live = self.take_results();
        self.tabs[self.live] = Tab { label, results: live };
        let next = std::mem::take(&mut self.tabs[i].results);
        self.put_results(next);
        self.live = i;
        cx.notify();
    }

    pub fn close_tab(&mut self, i: usize, cx: &mut Context<Self>) {
        if i >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            self.tabs.clear();
            self.cancel();
            self.reset();
            return cx.notify();
        }
        if i == self.live {
            self.cancel();
            let j = if i + 1 < self.tabs.len() { i + 1 } else { i - 1 };
            let next = std::mem::take(&mut self.tabs[j].results);
            self.put_results(next);
            self.tabs.remove(i);
            self.live = if j > i { j - 1 } else { j };
        } else {
            self.tabs.remove(i);
            if i < self.live {
                self.live -= 1;
            }
        }
        if self.tabs.len() == 1 {
            self.tabs.clear();
        }
        cx.notify();
    }

    pub fn close_other_tabs(&mut self, cx: &mut Context<Self>) {
        self.tabs.clear();
        cx.notify();
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The caret the listed usages were asked from.
    pub fn origin(&self) -> Option<&(PathBuf, Pos)> {
        self.origin.as_ref()
    }

    /// The result tabs kept next to the live one.
    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn status(&self) -> String {
        let more = if self.limit_hit {
            format!("; only the first {MAX_MATCHES} are listed, narrow the search")
        } else {
            String::new()
        };
        let what = self.title.as_deref().unwrap_or("Matches");
        let busy = if self.running { " (searching\u{2026})" } else { "" };
        format!("{what}: {} in {} files{more}{busy}", self.matches, self.groups.len())
    }

    fn scope_for(&self, cx: &App) -> SearchScope {
        let root = self.backend.host.project_root(&self.backend.window).unwrap_or_default();
        match self.scope {
            Scope::Project => SearchScope::Project,
            Scope::Module => {
                let dir = self.active.as_deref().map_or_else(|| root.to_path_buf(), |a| module_root(a, &root));
                SearchScope::Directory { path: dir.into() }
            }
            Scope::Directory => {
                let text = self.directory.read(cx).value().trim().to_owned();
                let path = if text.is_empty() { root.to_path_buf() } else { PathBuf::from(text) };
                SearchScope::Directory { path: path.into() }
            }
            Scope::Named => match self.named {
                Named::Project | Named::Recent => SearchScope::FileSet { set: ProjectFileSet::All },
                Named::Production => SearchScope::FileSet { set: ProjectFileSet::Production },
                Named::Test => SearchScope::FileSet { set: ProjectFileSet::Test },
                Named::Open => SearchScope::Files { paths: self.open_files.iter().cloned().map(Into::into).collect() },
            },
        }
    }

    fn query_for(&self, cx: &App) -> SearchQuery {
        let list = |input: &Entity<InputState>| {
            let text = input.read(cx).value().trim().to_owned();
            if text.is_empty() { Vec::new() } else { vec![text] }
        };
        SearchQuery {
            pattern: self.query.read(cx).value().to_string(),
            is_regex: self.regex,
            case_sensitive: self.case,
            whole_word: self.word,
            include: if self.mask_on { list(&self.include) } else { Vec::new() },
            exclude: list(&self.exclude),
            scope: self.scope_for(cx),
            max_matches: MAX_MATCHES,
            context: self.context,
            include_excluded: false,
            skip_large_files: false,
        }
    }

    fn reset(&mut self) {
        self.groups.clear();
        self.rows.clear();
        self.matches = 0;
        self.limit_hit = false;
        self.selected = 0;
        self.title = None;
        self.origin = None;
        self.listed = None;
        self.excluded.clear();
        self.carried.clear();
        self.preview = None;
        self.functions_asked.clear();
        self.functions_wanted.clear();
        self.functions_task = None;
        if self.functions.len() > MAX_KNOWN_FUNCTIONS {
            self.functions.clear();
        }
    }

    /// The list was not made by what the fields hold now, or is still being made.
    fn stale(&self, cx: &App) -> bool {
        self.running || self.dirty || !same(self.listed.as_ref(), &self.query_for(cx))
    }

    pub fn cancel(&mut self) {
        if let Some(id) = self.request.take() {
            self.backend.host.cancel_request(id);
        }
        self.task = None;
        self.running = false;
    }

    /// Starts a search; one still running is cancelled first.
    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.read(cx).value().is_empty() {
            return;
        }
        let (find, mask) = (self.query.read(cx).value().to_string(), self.include.read(cx).value().trim().to_owned());
        let recent = cx.default_global::<Recent>();
        remember(&mut recent.finds, &find);
        if self.mask_on && !mask.is_empty() {
            remember(&mut recent.masks, &mask);
        }
        self.cancel();
        self.debounce = None;
        self.reset();
        self.dirty = false;
        self.running = true;
        let (id, query) = (RequestId::next(), self.query_for(cx));
        self.listed = Some(query.clone());
        self.request = Some(id);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let recent = self.scope == Scope::Named && self.named == Named::Recent;
        let call = self.backend.call(cx, move |host, w| async move {
            let sink = Channel::new(move |event| {
                tx.unbounded_send(event).ok();
            });
            let mut query = query;
            if recent {
                query.scope = SearchScope::Files { paths: ops::nav::recent_files(&host, &w)? };
            }
            ops::search::search_start(&host, &w, id, query, sink).await
        });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    if this.request == Some(id) {
                        this.on_event(event, cx);
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
            let failed = call.await.err();
            this.update(cx, |this, cx| {
                if this.request == Some(id) {
                    this.running = false;
                    if let Some(e) = failed {
                        this.overlay
                            .update(cx, |o, cx| o.notify(Level::Error, format!("Search failed: {}", e.message), cx));
                    }
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn on_event(&mut self, event: SearchEvent, cx: &mut Context<Self>) {
        match event {
            SearchEvent::File { file } => {
                let hits: Vec<Hit> = file
                    .matches
                    .into_iter()
                    .map(|m| Hit {
                        line: m.line,
                        text: m.text,
                        ranges: m.ranges,
                        offset: m.text_offset,
                        access: None,
                        rest: m.rest,
                    })
                    .collect();
                let g = self.groups.len();
                if let Some(carried) = self.carried.get_mut(&*file.path) {
                    for (h, hit) in hits.iter().enumerate() {
                        let out = hit.starts().filter(|at| carried.remove(at)).count();
                        if out > 0 {
                            self.excluded.insert((g, h));
                        }
                    }
                }
                self.matches += hits.iter().map(|h| h.ranges.len().max(1) as u32).sum::<u32>();
                self.push_group(Group { path: file.path.to_path_buf(), rel: file.rel_path, hits, test: None });
                if !matches!(self.rows.get(self.selected), Some(Row::Hit(..)))
                    && let Some(first) = self.rows.iter().position(|r| matches!(r, Row::Hit(..)))
                {
                    self.selected = first;
                    self.load_preview(cx);
                }
            }
            SearchEvent::Done { summary } => {
                self.limit_hit = summary.limit_hit;
                self.running = false;
            }
        }
        cx.notify();
    }

    /// Asks for the functions of the files of `rows`, which are on the screen.
    fn want_functions(&mut self, rows: std::ops::Range<usize>, cx: &mut Context<Self>) {
        let before = self.functions_wanted.len();
        for row in rows {
            let Some(Row::Hit(g, _)) = self.rows.get(row) else { continue };
            let path = &self.groups[*g].path;
            if !self.functions_asked.contains(path) && !self.functions_wanted.contains(path) {
                self.functions_wanted.push(path.clone());
            }
        }
        if self.functions_wanted.len() == before {
            return;
        }
        self.functions_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FUNCTIONS_AFTER).await;
            this.update(cx, |this, cx| {
                let wanted = std::mem::take(&mut this.functions_wanted);
                for path in wanted.into_iter().rev().take(MAX_FUNCTION_FILES) {
                    this.functions_asked.insert(path.clone());
                    let of = path.clone();
                    let call = this
                        .backend
                        .call(cx, move |host, w| async move { ops::syntax::syntax_functions(&host, &w, of).await });
                    cx.spawn(async move |this, cx| {
                        let Ok(functions) = call.await else { return };
                        this.update(cx, |this, cx| {
                            this.functions.insert(path, functions);
                            cx.notify();
                        })
                        .ok();
                    })
                    .detach();
                }
            })
            .ok();
        }));
    }

    /// The function or method a match is in, as the popup's rows show it.
    pub fn function_of(&self, g: usize, h: usize) -> Option<&str> {
        let group = &self.groups[g];
        enclosing_function(self.functions.get(&group.path)?, group.hits[h].starts().next()?)
    }

    fn push_group(&mut self, group: Group) {
        self.groups.push(group);
        self.rows.extend(self.group_rows(self.groups.len() - 1));
    }

    /// Whether the scope and the buttons of the usages window leave `hit` in the list (unclassified usages always stay).
    fn shown(&self, group: &Group, hit: &Hit) -> bool {
        if self.title.is_none() {
            return true;
        }
        let access = match hit.access {
            Some(ReferenceAccess::Read) => self.access.0,
            Some(ReferenceAccess::Write) => self.access.1,
            _ => true,
        };
        let scope = match self.usage_scope {
            UsageScope::All => true,
            UsageScope::Production => group.test == Some(false),
            UsageScope::Test => group.test == Some(true),
        };
        access && scope && (self.imports || !is_import_statement(&hit.text))
    }

    fn group_rows(&self, g: usize) -> Vec<Row> {
        let group = &self.groups[g];
        let hits: Vec<_> = (0..group.hits.len()).filter(|&h| self.shown(group, &group.hits[h])).collect();
        let head = (!hits.is_empty()).then_some(Row::Head(g));
        head.into_iter().chain(hits.into_iter().map(|h| Row::Hit(g, h))).collect()
    }

    pub fn toggle_access(&mut self, write: bool, cx: &mut Context<Self>) {
        if write {
            self.access.1 = !self.access.1
        } else {
            self.access.0 = !self.access.0
        }
        if !self.access.0 && !self.access.1 {
            if write { self.access.0 = true } else { self.access.1 = true }
        }
        crate::session::ui_store(&self.backend.dirs.data, "usages-access", &self.access);
        self.filter_again(cx);
    }

    pub fn toggle_imports(&mut self, cx: &mut Context<Self>) {
        self.imports = !self.imports;
        crate::session::ui_store(&self.backend.dirs.data, "usages-imports", &self.imports);
        self.filter_again(cx);
    }

    pub fn set_usage_scope(&mut self, scope: UsageScope, cx: &mut Context<Self>) {
        self.usage_scope = scope;
        self.filter_again(cx);
    }

    pub fn autoscroll(&self) -> bool {
        self.autoscroll
    }

    pub fn toggle_autoscroll(&mut self, cx: &mut Context<Self>) {
        self.autoscroll = !self.autoscroll;
        crate::session::ui_store(&self.backend.dirs.data, "usages-autoscroll", &self.autoscroll);
        cx.notify();
    }

    fn filter_again(&mut self, cx: &mut Context<Self>) {
        self.rows = (0..self.groups.len()).flat_map(|g| self.group_rows(g)).collect();
        self.matches = self.rows.iter().filter(|r| matches!(r, Row::Hit(..))).count() as u32;
        self.selected = self.rows.iter().position(|r| matches!(r, Row::Hit(..))).unwrap_or(0);
        self.preview = None;
        self.load_preview(cx);
        cx.notify();
    }

    pub fn shown_rows(&self) -> usize {
        self.rows.iter().filter(|r| matches!(r, Row::Hit(..))).count()
    }

    fn show_references(
        &mut self,
        title: String,
        locations: Vec<(PathBuf, ide_core::Range)>,
        origin: Option<(PathBuf, Pos)>,
        access: Vec<Option<ReferenceAccess>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel();
        let again = origin.is_some() && self.origin == origin;
        if !self.groups.is_empty() && !again {
            self.open_tab();
        }
        self.reset();
        self.origin = origin;
        let root = self.backend.host.project_root(&self.backend.window).unwrap_or_default();
        let locations = locations.into_iter().enumerate().map(|(i, (p, r))| (p, r, access.get(i).cloned().flatten()));
        let locations: Vec<_> = locations.collect();
        let host = self.backend.host.clone();
        let project = host.project(&self.backend.window).ok();
        let read = cx.background_spawn(async move {
            let roots = project.map(|p| p.roots());
            references_in(&host, &root, roots.as_ref(), locations)
        });
        self.title = Some(title);
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let groups = read.await;
            this.update(cx, |this, cx| {
                groups.into_iter().for_each(|g| this.push_group(g));
                this.matches = this.shown_rows() as u32;
                this.selected = 1;
                this.load_preview(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn place(&self, g: usize, h: usize) -> (PathBuf, Pos) {
        let hit = &self.groups[g].hits[h];
        let col = hit.offset + hit.ranges.first().map_or(0, |r| r.0);
        (self.groups[g].path.clone(), Pos::new(hit.line, col))
    }

    fn open_row(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(Row::Hit(g, h)) = self.rows.get(row).copied() else { return };
        self.selected = row;
        let (path, pos) = self.place(g, h);
        self.intel.update(cx, |i, cx| i.open(path, Some(pos), cx));
        cx.emit(PanelEvent::Opened);
        self.load_preview(cx);
        cx.notify();
    }

    pub fn open_selected(&mut self, cx: &mut Context<Self>) {
        let row = (self.selected..self.rows.len()).find(|&i| matches!(self.rows[i], Row::Hit(..)));
        if let Some(row) = row {
            self.open_row(row, cx);
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let mut i = self.selected as isize;
        loop {
            i += delta;
            match self.rows.get(usize::try_from(i).unwrap_or(usize::MAX)) {
                Some(Row::Hit(..)) => break,
                Some(_) => {}
                None => return,
            }
        }
        self.selected = i as usize;
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        self.load_preview(cx);
        if let Some(Row::Hit(g, h)) = self.rows.get(self.selected).copied().filter(|_| self.autoscroll && !self.popup) {
            let (path, pos) = self.place(g, h);
            self.intel.update(cx, |i, cx| i.reveal(path, pos, cx));
        }
        cx.notify();
    }

    fn select_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.selected = row;
        self.load_preview(cx);
        cx.notify();
    }

    /// The lines around the selected hit, read off the UI thread.
    fn load_preview(&mut self, cx: &mut Context<Self>) {
        let Some(Row::Hit(g, h)) = self.rows.get(self.selected).copied() else { return };
        let (path, line) = (self.groups[g].path.clone(), self.groups[g].hits[h].line);
        let ranges = self.groups[g].hits[h].ranges.clone();
        let path_ext = path.extension().map(|e| e.to_string_lossy().into_owned());
        let first = line.saturating_sub(PREVIEW_BEFORE);
        let wrap = crate::viewopts::soft_wrap(&self.backend.effective(), &path);
        let host = self.backend.host.clone();
        let read = cx.background_spawn(async move {
            let text = crate::backend::read_text(&host, &path).unwrap_or_default();
            text.lines()
                .skip(first as usize)
                .take((line - first + PREVIEW_AFTER) as usize)
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
        let selected = self.selected;
        let lang = path_ext.unwrap_or_default();
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let lines = read.await;
            this.update(cx, |this, cx| {
                if this.selected == selected {
                    let mut styles = crate::syntax::line_styles(&lang, &lines, cx);
                    let background = crate::theme::palette(cx).search_result;
                    if let (Some(text), Some(runs)) =
                        (lines.get((line - first) as usize), styles.get_mut((line - first) as usize))
                    {
                        let marks: Vec<_> = ranges
                            .iter()
                            .map(|&(a, b)| lsp::utf16_to_byte(text, a)..lsp::utf16_to_byte(text, b))
                            .collect();
                        *runs = with_background(std::mem::take(runs), &marks, text.len(), background);
                    }
                    this.preview = Some(Preview { first, lines, styles, hit: line, wrap });
                    this.preview_scroll.scroll_to_item((line - first) as usize);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    pub fn select(&mut self, row: usize, cx: &mut Context<Self>) {
        self.select_row(row, cx);
    }

    pub fn toggle_exclude(&mut self, row: usize, cx: &mut Context<Self>) {
        match self.rows.get(row).copied() {
            Some(Row::Hit(g, h)) => {
                if !self.excluded.remove(&(g, h)) {
                    self.excluded.insert((g, h));
                }
            }
            Some(Row::Head(g)) => {
                let all = (0..self.groups[g].hits.len()).all(|h| self.excluded.contains(&(g, h)));
                for h in 0..self.groups[g].hits.len() {
                    if all {
                        self.excluded.remove(&(g, h));
                    } else {
                        self.excluded.insert((g, h));
                    }
                }
            }
            None => {}
        }
        cx.notify();
    }

    fn kept(&self) -> (u32, usize) {
        let (mut matches, mut files) = (0, 0);
        for (g, group) in self.groups.iter().enumerate() {
            let kept: u32 = group
                .hits
                .iter()
                .enumerate()
                .filter(|(h, _)| !self.excluded.contains(&(g, *h)))
                .map(|(_, hit)| hit.ranges.len().max(1) as u32)
                .sum();
            matches += kept;
            files += usize::from(kept > 0);
        }
        (matches, files)
    }

    /// The list as text: the title, the count, then each file with its folder and its lines; without what is excluded.
    pub fn report(&self, cx: &App) -> String {
        let plural = |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let (mut body, mut matches, mut files) = (String::new(), 0, 0);
        for (g, group) in self.groups.iter().enumerate() {
            let kept: Vec<&Hit> = (0..group.hits.len())
                .filter(|&h| !self.excluded.contains(&(g, h)) && self.shown(group, &group.hits[h]))
                .map(|h| &group.hits[h])
                .collect();
            if kept.is_empty() {
                continue;
            }
            let count: usize = kept.iter().map(|h| h.ranges.len().max(1)).sum();
            (matches, files) = (matches + count, files + 1);
            let rel = Path::new(&group.rel);
            let name = rel.file_name().unwrap_or_default().to_string_lossy();
            let dir = rel.parent().map(|d| format!("{}  ", d.display())).filter(|d| d != "  ").unwrap_or_default();
            body += &format!("    {name}  {dir}({})\n", plural(count, "match", "matches"));
            for hit in kept {
                body += &format!("        {}  {}\n", hit.line + 1, hit.text.trim());
            }
        }
        let count = format!("{} in {}", plural(matches, "match", "matches"), plural(files, "file", "files"));
        format!("{}\n{count}\n{body}", self.live_label(cx))
    }

    fn can_export(&self) -> bool {
        !self.running && self.rows.iter().any(|r| matches!(r, Row::Hit(g, h) if !self.excluded.contains(&(*g, *h))))
    }

    /// Export to Text File…: asks for the file and writes the list as it is shown.
    pub fn export(&mut self, cx: &mut Context<Self>) {
        if !self.can_export() {
            return;
        }
        let text = self.report(cx);
        let name: String = self
            .live_label(cx)
            .chars()
            .map(|c| if c.is_alphanumeric() || " -_.".contains(c) { c } else { '_' })
            .collect();
        let name = name.trim_matches(['.', ' ']).chars().take(80).collect::<String>();
        let name = if name.is_empty() { "find.txt".to_owned() } else { format!("{name}.txt") };
        let dir = self.backend.host.project(&self.backend.window).map(|p| p.root.to_path_buf());
        let asked = cx.prompt_for_new_path(&dir.unwrap_or_else(|_| std::env::temp_dir()), Some(&name));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = asked.await else { return };
            let written = cx.background_spawn(async move { std::fs::write(path, text) }).await;
            if let Err(e) = written {
                let text = crate::locale::message("Cannot export the results: {error}", "error", &e.to_string());
                this.update(cx, |this, cx| this.overlay.update(cx, |o, cx| o.notify(Level::Error, text, cx))).ok();
            }
        })
        .detach();
    }

    fn opens_menu(&self, kind: Menu, cx: &Context<Self>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, e: &ClickEvent, _, cx| {
            this.menu = Some((kind, e.position()));
            cx.notify();
        })
    }

    fn opens_row_menu(
        &self,
        row: usize,
        cx: &Context<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
            window.focus(&this.focus, cx);
            this.select_row(row, cx);
            this.menu = Some((Menu::Row(row), e.position));
        })
    }

    fn options_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        div().debug_selector(|| "search-options".to_owned()).child(
            Button::new("search-options")
                .ghost()
                .small()
                .tooltip("Options")
                .child(crate::icons::icon("more", crate::theme::metrics::ICON, cx))
                .on_click(self.opens_menu(Menu::Options, cx)),
        )
    }

    fn menu_rows(&self, kind: Menu, recent: &[String]) -> Vec<crate::ctxpop::Row> {
        use crate::ctxpop::Row as Entry;
        let export = Entry::item(MENU_EXPORT, "Export to Text File\u{2026}").when(self.can_export());
        match kind {
            Menu::Masks | Menu::History => {
                let mut rows: Vec<_> = recent.iter().enumerate().map(|(i, t)| Entry::data(i, t.clone())).collect();
                if !rows.is_empty() {
                    rows.push(Entry::Sep);
                    let clear = if kind == Menu::Masks { "Clear Recent File Masks" } else { "Clear Recent Searches" };
                    rows.push(Entry::item(MENU_CLEAR, clear));
                }
                rows
            }
            Menu::UsageScope => (USAGE_SCOPES.iter().enumerate())
                .map(|(i, (scope, label))| Entry::item(i, *label).active(*scope == self.usage_scope))
                .collect(),
            Menu::Options => {
                vec![Entry::item(MENU_AUTOSCROLL, "Autoscroll to Source").active(self.autoscroll), Entry::Sep, export]
            }
            Menu::Row(row) => {
                let mut rows = vec![Entry::item(MENU_JUMP, "Jump to Source").hint("F4"), Entry::Sep];
                if self.replacing || !(self.popup || self.title.is_some()) {
                    let out = match self.rows.get(row) {
                        Some(Row::Hit(g, h)) => self.excluded.contains(&(*g, *h)),
                        Some(Row::Head(g)) => (0..self.groups[*g].hits.len()).all(|h| self.excluded.contains(&(*g, h))),
                        None => false,
                    };
                    rows.push(Entry::item(MENU_EXCLUDE, if out { "Include" } else { "Exclude" }));
                }
                rows.push(export);
                rows
            }
        }
    }

    fn run_menu(&mut self, kind: Menu, id: usize, recent: &[String], window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        match kind {
            Menu::Masks | Menu::History if id == MENU_CLEAR => {
                let list = cx.default_global::<Recent>();
                if kind == Menu::Masks { list.masks.clear() } else { list.finds.clear() }
            }
            Menu::Masks | Menu::History => {
                if kind == Menu::Masks {
                    self.mask_on = true;
                }
                let field = if kind == Menu::Masks { &self.include } else { &self.query };
                field.update(cx, |i, cx| i.set_value(recent[id].clone(), window, cx));
            }
            Menu::UsageScope => self.set_usage_scope(USAGE_SCOPES[id].0, cx),
            Menu::Options | Menu::Row(_) if id == MENU_EXPORT => self.export(cx),
            Menu::Options => self.toggle_autoscroll(cx),
            Menu::Row(row) if id == MENU_EXCLUDE => self.toggle_exclude(row, cx),
            Menu::Row(_) => self.open_selected(cx),
        }
        cx.notify();
    }

    /// Asks before replacing, with the number of matches and files.
    pub fn replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.groups.is_empty() || self.title.is_some() {
            return;
        }
        if self.stale(cx) {
            let text = "The search fields changed since the list was made. Search again first.";
            return self.overlay.update(cx, |o, cx| o.notify(Level::Warning, text, cx));
        }
        let with = self.replace.read(cx).value().to_string();
        if let Some(Err(e)) = self.listed.as_ref().map(|q| ide_search::validate_replacement(q, &with)) {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
        }
        let (matches, files) = self.kept();
        if matches == 0 {
            return;
        }
        let prompt = Prompt {
            title: "Replace in files?".into(),
            body: crate::locale::messages(
                if self.limit_hit {
                    "Replace at least {matches} matches in at least {files} files with \"{with}\"? Open files without unsaved changes are saved; files that already have unsaved changes stay unsaved."
                } else {
                    "Replace {matches} matches in {files} files with \"{with}\"? Open files without unsaved changes are saved; files that already have unsaved changes stay unsaved."
                },
                &[("matches", &matches.to_string()), ("files", &files.to_string()), ("with", &with)],
            ),
            input: None,
            choices: vec![
                {
                    let panel = cx.entity();
                    Choice::new("Replace", move |_, window, cx| {
                        panel.update(cx, |p, cx| p.do_replace(with, window, cx))
                    })
                    .primary()
                },
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Where the excluded matches start, also of those that the list has no longer.
    fn excluded_starts(&self) -> HashMap<PathBuf, HashSet<Pos>> {
        let mut out = self.carried.clone();
        for &(g, h) in &self.excluded {
            let group = &self.groups[g];
            out.entry(group.path.clone()).or_default().extend(group.hits[h].starts());
        }
        out.retain(|_, starts| !starts.is_empty());
        out
    }

    fn do_replace(&mut self, with: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(query) = self.listed.clone().filter(|_| !self.stale(cx)) else {
            let text = "The search fields changed since the list was made. Search again first.";
            return self.overlay.update(cx, |o, cx| o.notify(Level::Warning, text, cx));
        };
        let all = self.limit_hit;
        let targets: Vec<ReplaceTarget> = if all {
            // Every match in the scope is replaced; one can be excluded without being in the refreshed list.
            let target = |(path, skip): (PathBuf, HashSet<Pos>)| ReplaceTarget {
                path: path.into(),
                only: None,
                skip: Some(skip.into_iter().collect()),
                found: None,
            };
            self.excluded_starts().into_iter().map(target).collect()
        } else {
            let target = |(g, group): (usize, &Group)| {
                let excluded = &self.excluded;
                let kept = || (0..group.hits.len()).filter(move |h| !excluded.contains(&(g, *h)));
                let found = |h: usize| {
                    let hit = &group.hits[h];
                    LineMatch {
                        line: hit.line,
                        text: hit.text.clone(),
                        ranges: hit.ranges.clone(),
                        text_offset: hit.offset,
                        rest: hit.rest,
                    }
                };
                ReplaceTarget {
                    path: group.path.clone().into(),
                    only: Some(kept().flat_map(|h| group.hits[h].starts()).collect()),
                    skip: None,
                    found: Some(kept().map(found).collect()),
                }
            };
            self.groups.iter().enumerate().map(target).collect()
        };
        let preserve_case = self.preserve_case;
        if let Some(workspace) = self.workspace.clone()
            && self.backend.host.remote_link().is_none()
            && let Ok(project) = self.backend.host.project(&self.backend.window)
        {
            let replaced = query.clone();
            let origin = project.clone();
            let task = self.backend.call_trusted(cx, move |host, w| async move {
                if !std::sync::Arc::ptr_eq(&origin, &host.project(&w)?) {
                    return Err(ide_core::IdeError::cancelled());
                }
                ops::search::commands::plan_replacement(&host, &w, query, with, preserve_case, targets, all).await
            });
            cx.spawn_in(window, async move |panel, cx| {
                let plan = match task.await {
                    Ok(plan) => plan,
                    Err(error) => {
                        panel
                            .update(cx, |p, cx| p.overlay.update(cx, |o, cx| o.notify(Level::Error, error.message, cx)))
                            .ok();
                        return;
                    }
                };
                let Some(ide_core::FileEdit::Edit { path, .. }) = plan.edit.files.first() else {
                    panel
                        .update_in(cx, |p, w, cx| p.finish_replace(replaced, Ok(()), Some(plan.summary), vec![], w, cx))
                        .ok();
                    return;
                };
                let first = path.to_path_buf();
                workspace
                    .update_in(cx, |ws, window, cx| {
                        if !ws
                            .backend
                            .host
                            .project(&ws.backend.window)
                            .is_ok_and(|p| std::sync::Arc::ptr_eq(&p, &project))
                        {
                            return;
                        }
                        ws.open_file(first.clone(), None, window, cx);
                        let timeout = panel.clone();
                        ws.when_synced_or(
                            first,
                            window,
                            cx,
                            move |_, window, cx| {
                                panel
                                    .update(cx, |p, cx| {
                                        let edit = plan.edit.clone();
                                        let applied = edit
                                            .files
                                            .iter()
                                            .filter_map(|f| match f {
                                                ide_core::FileEdit::Edit { path, edits, .. } => {
                                                    Some((path.to_path_buf(), edits.clone()))
                                                }
                                                _ => None,
                                            })
                                            .collect();
                                        let (project, summary, replaced) =
                                            (project.clone(), plan.summary.clone(), replaced.clone());
                                        let task = p.backend.call_trusted(cx, move |host, w| async move {
                                            if !std::sync::Arc::ptr_eq(&project, &host.project(&w)?) {
                                                return Err(ide_core::IdeError::cancelled());
                                            }
                                            ops::lsp::apply_workspace_edit(&host, &w, edit).await
                                        });
                                        cx.spawn_in(window, async move |panel, cx| {
                                            let result = task.await;
                                            panel
                                                .update_in(cx, |p, w, cx| {
                                                    p.finish_replace(replaced, result, Some(summary), applied, w, cx)
                                                })
                                                .ok();
                                        })
                                        .detach();
                                    })
                                    .ok();
                            },
                            move |cx| {
                                timeout
                                    .update(cx, |p, cx| {
                                        p.overlay.update(cx, |o, cx| {
                                            o.notify(
                                                Level::Error,
                                                "Could not open the first match. No files changed.",
                                                cx,
                                            )
                                        })
                                    })
                                    .ok();
                            },
                        );
                    })
                    .ok();
            })
            .detach();
            return;
        }
        let replaced = query.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            let sink = Channel::new(move |event| {
                tx.unbounded_send(event).ok();
            });
            ops::search::commands::replace_in_files(
                &host,
                &w,
                RequestId::next(),
                query,
                with,
                preserve_case,
                targets,
                all,
                sink,
            )
            .await
        });
        cx.spawn_in(window, async move |this, cx| {
            let (mut summary, mut applied) = (None, Vec::new());
            while let Some(event) = rx.next().await {
                match event {
                    ReplaceEvent::Done { summary: done } => summary = Some(done),
                    ReplaceEvent::File { path, edits, .. } | ReplaceEvent::Failed { path, edits, .. } => {
                        applied.push((path.to_path_buf(), edits));
                    }
                }
            }
            let result: IdeResult<()> = call.await;
            this.update_in(cx, |this, window, cx| {
                this.finish_replace(replaced, result, summary, applied, window, cx);
            })
            .ok();
        })
        .detach();
    }
    fn finish_replace(
        &mut self,
        replaced: SearchQuery,
        result: IdeResult<()>,
        summary: Option<ide_search::ReplaceSummary>,
        applied: Vec<(PathBuf, Vec<TextEdit>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let applied = if result.is_err() { Vec::new() } else { applied };
        let skipped = summary.as_ref().map_or(0, |s| s.skipped);
        let level = if result.is_err() {
            Level::Error
        } else if skipped > 0 {
            Level::Warning
        } else {
            Level::Info
        };
        let text = match (result, summary) {
            (Err(e), _) => format!("Replace failed: {}", e.message),
            (Ok(()), Some(s)) if s.skipped > 0 => format!(
                "Replaced {} matches in {} files, {} skipped because the file changed",
                s.replacements, s.files, s.skipped
            ),
            (Ok(()), Some(s)) => format!("Replaced {} matches in {} files", s.replacements, s.files),
            (Ok(()), None) => "Replace finished".into(),
        };
        self.overlay.update(cx, |o, cx| o.notify(level, text, cx));
        let live = self.listed.as_ref();
        if same(live, &replaced) || same(live, &self.query_for(cx)) {
            let mut carried = self.excluded_starts();
            for (path, edits) in applied {
                if let Some(positions) = carried.get_mut(&path) {
                    *positions = moved(positions, &edits);
                }
            }
            self.start(window, cx);
            self.carried = carried;
        }
        // A list opened meanwhile (usages, another tab) stays. The replaced one then waits in a tab of its own
        // and no longer matches the files: it asks for a new search before another replace.
        let old = self.tabs.iter_mut().filter(|t| same(t.results.listed.as_ref(), &replaced));
        old.for_each(|t| t.results.listed = None);
    }

    fn toggle(label: &'static str, on: bool, cx: &mut Context<Self>, flip: fn(&mut Self) -> &mut bool) -> Button {
        Button::new(label).ghost().small().selected(on).label(label).on_click(cx.listener(
            move |this, _, window, cx| {
                let flag = flip(this);
                *flag = !*flag;
                this.changed(window, cx);
                cx.notify();
            },
        ))
    }
}

/// Whether the list `listed` was made by `query`.
fn same(listed: Option<&SearchQuery>, query: &SearchQuery) -> bool {
    listed.is_some_and(|q| serde_json::to_value(q).ok() == serde_json::to_value(query).ok())
}

/// The text of each reference's line, grouped by file.
fn references_in(
    host: &ide_host::Host,
    root: &std::path::Path,
    roots: Option<&ide_workspace::roots::ProjectRoots>,
    mut locations: Vec<(PathBuf, ide_core::Range, Option<ReferenceAccess>)>,
) -> Vec<Group> {
    locations.sort_by(|a, b| (&a.0, a.1.start).cmp(&(&b.0, b.1.start)));
    let mut groups: Vec<Group> = Vec::new();
    let mut file = String::new();
    // The line `rest` starts at: the locations of a file come in order, so its text is walked once.
    let (mut at, mut rest) = (0, 0);
    for (path, range, access) in locations {
        if groups.last().is_none_or(|g| g.path != path) {
            file = crate::backend::read_text(host, &path).unwrap_or_default();
            (at, rest) = (0, 0);
            let rel = path.strip_prefix(root).unwrap_or(&path).display().to_string();
            let inside = path.strip_prefix(root).ok().map(|rel| rel.to_string_lossy().replace('\\', "/"));
            let test = roots.zip(inside).map(|(roots, rel)| roots.is_test(&rel));
            groups.push(Group { path: path.clone(), rel, hits: Vec::new(), test });
        }
        while at < range.start.line && rest < file.len() {
            rest = file[rest..].find('\n').map_or(file.len(), |i| rest + i + 1);
            at += 1;
        }
        let text: String = file[rest..].lines().next().unwrap_or_default().chars().take(300).collect();
        let end = if range.end.line == range.start.line { range.end.col } else { text.encode_utf16().count() as u32 };
        let hit =
            Hit { line: range.start.line, text, ranges: vec![(range.start.col, end)], offset: 0, access, rest: None };
        groups.last_mut().expect("a group was just pushed").hits.push(hit);
    }
    groups
}

impl SearchPanel {
    /// The head of a list of usages: no search form, only what it lists and, from a caret, a way to ask again.
    fn usages_header(&mut self, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let rerun = self.origin.clone().map(|(path, at)| {
            Button::new("rerun-usages").small().label("Rerun").on_click(cx.listener(move |this, _, _, cx| {
                this.intel.update(cx, |i, cx| i.rerun_usages(path.clone(), at, cx));
            }))
        });
        let classified = self.groups.iter().flat_map(|g| &g.hits).any(|h| {
            matches!(h.access, Some(ReferenceAccess::Read | ReferenceAccess::Write | ReferenceAccess::ReadWrite))
        });
        let access = classified.then(|| {
            [
                ("show-read-access", "Show read accesses", false, self.access.0),
                ("show-write-access", "Show write accesses", true, self.access.1),
            ]
            .map(|(icon, tip, write, on)| {
                div().debug_selector(move || icon.to_owned()).child(
                    Button::new(icon)
                        .ghost()
                        .small()
                        .selected(on)
                        .tooltip(tip)
                        .child(crate::icons::icon(icon, crate::theme::metrics::ICON, cx))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_access(write, cx))),
                )
            })
        });
        let imports = self.groups.iter().flat_map(|g| &g.hits).any(|h| is_import_statement(&h.text)).then(|| {
            div().debug_selector(|| "show-import-statements".to_owned()).child(
                Button::new("show-import-statements")
                    .ghost()
                    .small()
                    .selected(self.imports)
                    .tooltip("Show import statements")
                    .child(crate::icons::icon("show-import-statements", crate::theme::metrics::ICON, cx))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_imports(cx))),
            )
        });
        let scope = USAGE_SCOPES.iter().find(|s| s.0 == self.usage_scope).map_or("", |s| s.1);
        let scope = div().debug_selector(|| "usages-scope".to_owned()).child(
            Button::new("usages-scope")
                .ghost()
                .small()
                .selected(self.usage_scope != UsageScope::All)
                .label(crate::locale::text(scope))
                .tooltip("Scope")
                .on_click(self.opens_menu(Menu::UsageScope, cx)),
        );
        let options = self.options_button(cx);
        div()
            .debug_selector(|| "usages-header".to_owned())
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_1()
            .p_1()
            .border_b_1()
            .border_color(border)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title.clone().unwrap_or_default()),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(scope)
                    .children(access.into_iter().flatten())
                    .children(imports)
                    .children(rerun)
                    .child(options),
            )
    }

    fn controls(&mut self, cx: &mut Context<Self>) -> Div {
        let toggles = [
            Self::toggle("Aa", self.case, cx, |t| &mut t.case),
            Self::toggle("W", self.word, cx, |t| &mut t.word),
            Self::toggle(".*", self.regex, cx, |t| &mut t.regex),
        ];
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let action = if self.running {
            Button::new("cancel").small().label("Cancel").on_click(cx.listener(|this, _, _, cx| {
                this.cancel();
                cx.notify();
            }))
        } else {
            Button::new("go")
                .primary()
                .small()
                .label(if self.groups.is_empty() { "Search" } else { "Rerun" })
                .on_click(cx.listener(|this, _, window, cx| this.start(window, cx)))
        };
        let scopes = SCOPES.iter().map(|&(scope, label)| {
            Button::new(label).ghost().small().selected(self.scope == scope).label(label).on_click(cx.listener(
                move |this, _, _, cx| {
                    let named = this.named;
                    this.set_scope(scope, named, cx)
                },
            ))
        });
        let named = NAMED.iter().find(|(n, _)| *n == self.named).map_or("", |(_, l)| *l);
        let next = NAMED[(NAMED.iter().position(|(n, _)| *n == self.named).unwrap_or(0) + 1) % NAMED.len()].0;
        let replace = self.replacing || !self.popup;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .border_b_1()
            .border_color(border)
            .when(self.popup, |d| {
                d.child(div().font_weight(FontWeight::SEMIBOLD).child(if self.replacing {
                    "Replace in Files"
                } else {
                    "Find in Files"
                }))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().child(Input::new(&self.query)))
                    .child(
                        div().debug_selector(|| "search-history".to_owned()).child(
                            Button::new("search-history")
                                .ghost()
                                .small()
                                .label("\u{25be}")
                                .on_click(self.opens_menu(Menu::History, cx)),
                        ),
                    )
                    .children(toggles)
                    .when(!self.popup, |d| d.child(action)),
            )
            .child(
                div().flex().flex_row().gap_1().children(scopes).child(
                    div().debug_selector(|| "search-context".to_owned()).child(
                        Button::new("search-context")
                            .ghost()
                            .small()
                            .selected(self.context != SearchContext::Any)
                            .label(CONTEXTS.iter().find(|c| c.0 == self.context).map_or("", |c| c.1))
                            .on_click(cx.listener(|this, _, window, cx| this.next_context(window, cx))),
                    ),
                ),
            )
            .when(self.scope == Scope::Directory, |d| d.child(Input::new(&self.directory)))
            .when(self.scope == Scope::Named, |d| {
                d.child(
                    Button::new("named")
                        .small()
                        .label(named)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_scope(Scope::Named, next, cx))),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        Checkbox::new("search-mask-on")
                            .label("File mask")
                            .checked(self.mask_on)
                            .on_click(cx.listener(|this, _, window, cx| this.toggle_mask(window, cx))),
                    )
                    .child(div().flex_1().child(Input::new(&self.include)))
                    .child(
                        Button::new("search-masks")
                            .ghost()
                            .small()
                            .label("\u{25be}")
                            .on_click(self.opens_menu(Menu::Masks, cx)),
                    )
                    .when(!self.popup, |d| d.child(div().flex_1().child(Input::new(&self.exclude)))),
            )
            .when(replace, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .child(div().flex_1().child(Input::new(&self.replace)))
                        .child(Self::toggle("Preserve case", self.preserve_case, cx, |t| &mut t.preserve_case))
                        .child(
                            Button::new("replace-all")
                                .small()
                                .label("Replace all")
                                .on_click(cx.listener(|this, _, window, cx| this.replace_all(window, cx))),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(div().flex_1().min_w_0().truncate().text_sm().text_color(muted).child(self.status()))
                    .when(!self.popup, |d| d.child(self.options_button(cx))),
            )
    }

    fn tab_strip(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        if self.tabs.len() < 2 {
            return None;
        }
        let live = self.live_label(cx);
        let tabs: Vec<_> = (0..self.tabs.len())
            .map(|i| {
                let label = if i == self.live { live.clone() } else { self.tab_label(i) };
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new(("find-tab", i))
                            .ghost()
                            .small()
                            .selected(i == self.live)
                            .label(label)
                            .on_click(cx.listener(move |this, _, _, cx| this.select_tab(i, cx))),
                    )
                    .child(
                        Button::new(("find-tab-close", i))
                            .ghost()
                            .small()
                            .label("\u{d7}")
                            .on_click(cx.listener(move |this, _, _, cx| this.close_tab(i, cx))),
                    )
            })
            .collect();
        Some(
            div().flex().flex_row().gap_2().px_1().children(tabs).child(
                Button::new("close-others")
                    .ghost()
                    .small()
                    .label("Close other tabs")
                    .on_click(cx.listener(|this, _, _, cx| this.close_other_tabs(cx))),
            ),
        )
    }

    /// The match colour of the web (`--bg-search-match`).
    pub fn hit_color(cx: &App) -> Hsla {
        crate::theme::palette(cx).search_match
    }

    pub fn preview_styles(&self) -> Vec<crate::syntax::LineStyles> {
        self.preview.as_ref().map(|p| p.styles.clone()).unwrap_or_default()
    }

    fn preview_pane(&self, cx: &App) -> Option<Stateful<Div>> {
        let p = self.preview.as_ref()?;
        let theme = cx.theme();
        let lines = p.lines.iter().zip(&p.styles).enumerate().map(|(n, (text, styles))| {
            let line = p.first + n as u32;
            div()
                .flex()
                .flex_row()
                .gap_2()
                .px_2()
                .flex_none()
                .min_h(px(18.))
                .when(!p.wrap, |d| d.h(px(18.)).whitespace_nowrap())
                .when(line == p.hit, |d| {
                    d.debug_selector(|| "search-preview-hit".to_owned()).bg(crate::theme::palette(cx).current_line)
                })
                .child(div().w(px(36.)).flex_none().text_color(theme.muted_foreground).child(format!("{}", line + 1)))
                .child(
                    div()
                        .when(p.wrap, |d| d.flex_1().min_w_0())
                        .child(StyledText::new(text.clone()).with_highlights(styles.clone())),
                )
        });
        Some(
            div()
                .id("search-preview")
                .debug_selector(|| "search-preview".to_owned())
                .h(px(160.))
                .min_h(px(40.))
                .flex_shrink(1.)
                .flex()
                .flex_col()
                .font_family(theme.mono_font_family.clone())
                .overflow_x_hidden()
                .overflow_y_scroll()
                .track_scroll(&self.preview_scroll)
                .border_t_1()
                .border_color(theme.border)
                .children(lines),
        )
    }
}

/// `runs` (sorted, apart) with `background` laid under the `marks` only: the syntax colours stay on the match.
fn with_background(
    runs: crate::syntax::LineStyles,
    marks: &[std::ops::Range<usize>],
    len: usize,
    background: Hsla,
) -> crate::syntax::LineStyles {
    let mut cuts: Vec<usize> = [0, len].into_iter().chain(marks.iter().flat_map(|m| [m.start, m.end])).collect();
    cuts.extend(runs.iter().flat_map(|(r, _)| [r.start, r.end]));
    cuts.retain(|c| *c <= len);
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|w| {
            let (a, b) = (w[0], w[1]);
            let mut style = runs.iter().find(|(r, _)| r.start <= a && b <= r.end).map(|(_, s)| *s).unwrap_or_default();
            if marks.iter().any(|m| m.start <= a && b <= m.end) {
                style.background_color = Some(background);
            }
            (style != HighlightStyle::default()).then_some((a..b, style))
        })
        .collect()
}

impl Render for SearchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_query) {
            self.query.update(cx, |q, cx| {
                q.focus(window, cx);
                q.select_all(window, cx);
            });
        }
        let top = if self.title.is_some() {
            self.usages_header(cx).into_any_element()
        } else {
            self.controls(cx).into_any_element()
        };
        let tabs = self.tab_strip(cx);
        let preview = self.preview_pane(cx);
        let marking = self.replacing || !(self.popup || self.title.is_some());
        let popup = self.popup;
        let list = uniform_list(
            "search-rows",
            self.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                if popup {
                    this.want_functions(range.clone(), cx);
                }
                let theme = cx.theme();
                range
                    .filter_map(|i| this.rows.get(i).copied().map(|row| (i, row)))
                    .map(|(i, row)| match row {
                        Row::Head(g) => {
                            let name = this.groups[g].rel.rsplit('/').next().unwrap_or_default().to_owned();
                            let off = (0..this.groups[g].hits.len()).all(|h| this.excluded.contains(&(g, h)));
                            div()
                                .id(("head", i))
                                .debug_selector(|| "search-head".to_owned())
                                .w_full()
                                .h(px(22.))
                                .px_2()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .items_center()
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(marking, |d| {
                                    d.child(
                                        Checkbox::new(("skip-file", i))
                                            .checked(!off)
                                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_exclude(i, cx))),
                                    )
                                })
                                .child(crate::icons::file_icon(&name, crate::theme::metrics::ICON, cx))
                                .child(format!("{} ({})", this.groups[g].rel, this.groups[g].hits.len()))
                                .on_mouse_down(MouseButton::Right, this.opens_row_menu(i, cx))
                                .into_any_element()
                        }
                        Row::Hit(g, h) => {
                            let hit = &this.groups[g].hits[h];
                            let trimmed = hit.text.trim_start();
                            let cut = hit.text.len() - trimmed.len();
                            let marks: Vec<_> = hit
                                .ranges
                                .iter()
                                .filter_map(|&(a, b)| {
                                    let (a, b) = (lsp::utf16_to_byte(&hit.text, a), lsp::utf16_to_byte(&hit.text, b));
                                    (a >= cut && b > a).then(|| {
                                        let style = HighlightStyle {
                                            background_color: Some(Self::hit_color(cx)),
                                            ..Default::default()
                                        };
                                        (a - cut..b - cut, style)
                                    })
                                })
                                .collect();
                            let kept = !this.excluded.contains(&(g, h));
                            div()
                                .id(("hit", i))
                                .debug_selector(move || format!("search-hit-{i}"))
                                .on_mouse_down(MouseButton::Right, this.opens_row_menu(i, cx))
                                .w_full()
                                .h(px(22.))
                                .pl_6()
                                .pr_2()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .items_center()
                                .cursor_pointer()
                                .overflow_hidden()
                                .when(i == this.selected, |d| d.bg(theme.list_active))
                                .when(i != this.selected, |d| d.hover(|d| d.bg(theme.list_hover)))
                                .when(marking, |d| {
                                    d.child(
                                        div().debug_selector(|| "skip-hit".to_owned()).child(
                                            Checkbox::new(("skip-hit", i)).checked(kept).on_click(
                                                cx.listener(move |this, _, _, cx| this.toggle_exclude(i, cx)),
                                            ),
                                        ),
                                    )
                                })
                                .child(div().text_color(theme.muted_foreground).child(format!("{}", hit.line + 1)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .child(StyledText::new(trimmed.to_owned()).with_highlights(marks)),
                                )
                                .children(this.function_of(g, h).filter(|_| popup).map(|name| {
                                    let name: SharedString = name.to_owned().into();
                                    div()
                                        .id(("hit-function", i))
                                        .debug_selector(move || format!("search-function-{i}"))
                                        .flex_none()
                                        .max_w(relative(0.2))
                                        .truncate()
                                        .text_color(theme.muted_foreground)
                                        .tooltip({
                                            let name = name.clone();
                                            move |window, cx| Tooltip::new(name.clone()).build(window, cx)
                                        })
                                        .child(name)
                                }))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    window.focus(&this.focus, cx);
                                    if popup {
                                        this.select_row(i, cx);
                                    } else {
                                        this.open_row(i, cx);
                                    }
                                }))
                                .into_any_element()
                        }
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h(px(66.));
        let menu = self.menu.map(|(kind, at)| {
            let list = cx.default_global::<Recent>();
            let recent = if kind == Menu::Masks { list.masks.clone() } else { list.finds.clone() };
            let rows = self.menu_rows(kind, &recent);
            let (pick, close) = (cx.entity(), cx.entity());
            crate::ctxpop::menu(
                "search-recent",
                at,
                &rows,
                move |id| {
                    let (panel, recent) = (pick.clone(), recent.clone());
                    Box::new(move |_, window, cx| panel.update(cx, |p, cx| p.run_menu(kind, id, &recent, window, cx)))
                },
                move |_, cx| {
                    close.update(cx, |p, cx| {
                        p.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .key_context("SearchResults")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &ResultUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &ResultDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &ResultOpen, _, cx| this.open_selected(cx)))
            .size_full()
            .flex()
            .flex_col()
            .child(top)
            .children(tabs)
            .child(list)
            .children(preview)
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn import_statements_are_told_from_code_that_mentions_import() {
        for line in [
            "import a.b.Bean;",
            "  import static java.util.Objects.requireNonNull;",
            "import { Bean } from \"./bean\";",
            "from myapp.models import Bean",
        ] {
            assert!(is_import_statement(line), "{line}");
        }
        for line in ["Bean b;", "const m = await import(\"./m\");", "import(\"./m\")", "important(1)", "from(x)", ""] {
            assert!(!is_import_statement(line), "{line}");
        }
    }

    #[test]
    fn a_match_is_in_the_innermost_function_around_it() {
        let function = |name: &str, from: (u32, u32), to: (u32, u32)| FunctionExtent {
            name: name.to_owned(),
            range: ide_core::Range { start: Pos::new(from.0, from.1), end: Pos::new(to.0, to.1) },
        };
        let functions = [
            function("outer", (1, 7), (9, 1)),
            function("inner", (3, 14), (5, 3)),
            function("one", (11, 0), (11, 10)),
            function("two", (11, 11), (11, 20)),
        ];
        let name = |line, col| enclosing_function(&functions, Pos::new(line, col));
        assert_eq!(name(0, 0), None);
        assert_eq!(name(1, 0), Some("outer"), "`export` of `export function outer`");
        assert_eq!(name(2, 4), Some("outer"));
        assert_eq!(name(3, 8), Some("inner"), "the name of `const inner = () =>`");
        assert_eq!(name(5, 3), Some("outer"), "after its end");
        assert_eq!(name(9, 1), None);
        assert_eq!(name(11, 4), Some("one"));
        assert_eq!(name(11, 12), Some("two"));
    }
}
