//! The TODO tool window (`features/todo`): the TODO, FIXME, HACK and XXX comments of the project or of the current file,
//! grouped by file. The list comes from the project search with a keyword regexp; a match counts when it stands in a comment.

use crate::backend::{Backend, BackendEvent};
use crate::editor::EditorArea;
use crate::lsp;
use crate::theme::{self, metrics};
use crate::{ctxpop, icons};
use futures::StreamExt as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, IdeResult, Pos, RequestId};
use ide_host::ops::{self, Channel, search::SearchEvent};
use ide_search::{ProjectFileSet, SearchContext, SearchQuery, SearchScope};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

actions!(todo, [CopyTodo, JumpToTodo]);

const MENU_JUMP: usize = 0;
const MENU_COPY: usize = 1;
const MENU_COPY_LOCATION: usize = 2;

/// A TODO pattern of the settings (Editor › TODO), compiled.
#[derive(Clone, Debug)]
pub struct Pattern {
    regex: regex::Regex,
    /// The keyword its items show: the pattern's own word (`\bTODO\b` → `TODO`), else the matched text.
    label: Option<String>,
    /// `todo`, `error`, `warning` or `info`.
    pub icon: String,
}

/// `source` with `\b` between ASCII word characters only: the search reads it with Unicode letters, which hides a
/// keyword that touches Chinese or Cyrillic text (`TODO修复`). Beside a letter of another alphabet it stays as it is:
/// an ASCII `\b` never matches there.
fn ascii_word_edges(source: &str) -> String {
    let foreign = |c: Option<char>| c.is_some_and(|c| !c.is_ascii() && c.is_alphanumeric());
    let mut out = String::with_capacity(source.len());
    let mut chars = source.chars();
    let mut before = None;
    while let Some(c) = chars.next() {
        match (c == '\\').then(|| chars.next()).flatten() {
            Some('b') if !foreign(before) && !foreign(chars.clone().next()) => out.push_str(r"(?-u:\b)"),
            Some(escaped) => out.extend([c, escaped]),
            None => out.push(c),
        }
        before = Some(c);
    }
    out
}

impl Pattern {
    /// The patterns of `settings` with a valid regular expression (case-insensitive ones too: Match Case
    /// is the search's own switch).
    pub fn all(settings: &ide_core::settings::TodoSettings) -> Vec<Pattern> {
        settings
            .patterns
            .iter()
            .filter(|p| !p.pattern.trim().is_empty())
            .filter_map(|p| {
                let source = p.pattern.trim();
                let regex = regex::RegexBuilder::new(&format!("^(?:{source})$")).case_insensitive(true).build().ok()?;
                let word = source.trim_start_matches("\\b").trim_end_matches("\\b");
                let label = (!word.is_empty() && word.chars().all(|c| c.is_alphanumeric() || c == '_'))
                    .then(|| word.to_owned());
                Some(Pattern { regex, label, icon: p.icon.clone() })
            })
            .collect()
    }

    /// The regular expression the search runs: any of the patterns. Its `\b` counts only ASCII letters, as
    /// IDEA's does, so a `TODO` right beside Chinese text is one too; beside a letter of another alphabet
    /// in the pattern it stays as it is.
    fn query(patterns: &[Pattern]) -> Option<String> {
        let sources: Vec<String> = patterns
            .iter()
            .map(|p| {
                let s = p.regex.as_str();
                format!("(?:{})", ascii_word_edges(&s[4..s.len() - 2]))
            })
            .collect();
        (!sources.is_empty()).then(|| sources.join("|"))
    }

    /// The pattern a matched text belongs to.
    fn of<'a>(patterns: &'a [Pattern], matched: &str) -> Option<&'a Pattern> {
        patterns.iter().find(|p| p.regex.is_match(matched))
    }
}

/// The lines of `after` with a TODO item that `before` (the committed text) does not have: 0-based line and text.
pub fn new_items(before: Option<&str>, after: &str, patterns: &[Pattern]) -> Vec<(u32, String)> {
    let Some(regex) =
        Pattern::query(patterns).and_then(|q| regex::RegexBuilder::new(&q).case_insensitive(true).build().ok())
    else {
        return Vec::new();
    };
    let mut old: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for line in before.unwrap_or_default().lines().filter(|l| regex.is_match(l)) {
        *old.entry(line.trim()).or_default() += 1;
    }
    let mut out = Vec::new();
    for (i, line) in after.lines().enumerate().filter(|(_, l)| regex.is_match(l)) {
        match old.get_mut(line.trim()) {
            Some(n) if *n > 0 => *n -= 1,
            _ => out.push((i as u32, line.to_owned())),
        }
    }
    out
}

/// The icon of a TODO item whose pattern asks for `name`.
pub fn icon_of(name: &str) -> &'static str {
    match name {
        "error" => "error",
        "warning" => "warning",
        "info" => "info",
        _ => "toolwindow-todo",
    }
}

/// Results arriving from a scan show in one batch per this long.
const FLUSH_AFTER: Duration = Duration::from_millis(150);
/// Files changed on disk are scanned again after this quiet time.
const RESCAN_AFTER: Duration = Duration::from_millis(600);
/// More changed files than this scan the whole project again.
const MAX_INCREMENTAL: usize = 200;
const IGNORED: [&str; 8] = [".git", "node_modules", "target", "dist", "build", ".idea", ".gradle", "__pycache__"];

/// The file sets of the Scope Based tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scoped {
    Production,
    Test,
    Open,
}

impl Scoped {
    const ALL: [Scoped; 3] = [Scoped::Production, Scoped::Test, Scoped::Open];

    fn label(self) -> &'static str {
        match self {
            Scoped::Production => "Project Production Files",
            Scoped::Test => "Project Test Files",
            Scoped::Open => "Open Files",
        }
    }
}

/// Rows drawn; the rest is counted in the header.
const MAX_ROWS: usize = 500;

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub line: u32,
    /// UTF-16 column of the keyword in the real line.
    pub col: u32,
    pub keyword: String,
    /// The comment from the keyword on.
    pub text: String,
    /// The icon of its pattern.
    pub icon: String,
}

struct Group {
    path: PathBuf,
    rel: String,
    items: Vec<Item>,
}

/// A file of the list: path, path from the project and the items the filter leaves.
type Listed = (PathBuf, String, Vec<Item>);

/// What a right click was on: a file row stands for its first item and has nothing to copy.
struct RowMenu {
    at: Point<Pixels>,
    path: PathBuf,
    item: Item,
    copy: bool,
}

/// `files` under their directories, both sorted; a directory is its path from the project, empty for the root.
fn by_directory(files: Vec<Listed>) -> Vec<(Option<String>, Vec<Listed>)> {
    let mut dirs: std::collections::BTreeMap<String, Vec<Listed>> = Default::default();
    for file in files {
        let dir = Path::new(&file.1).parent().map(|d| d.display().to_string()).unwrap_or_default();
        dirs.entry(dir).or_default().push(file);
    }
    dirs.into_iter().map(|(dir, files)| (Some(dir), files)).collect()
}

struct Preview {
    first: u32,
    hit: u32,
    lines: Vec<String>,
}

/// A comment opener that counts right after code: what may stand before it, and the end of its comment.
struct Opener {
    text: &'static str,
    before: fn(Option<char>) -> bool,
    /// The opener needs a space or the keyword after it.
    spaced: bool,
    end: Option<&'static str>,
}

/// Openers glued to code: `foo();//TODO`, JSX `{/* TODO */}`, `</div><!-- TODO -->`. What may stand before them drops
/// `${a}//${b}` and `(//|#)`.
const GLUED: [Opener; 3] = [
    Opener { text: "//", before: |c| c.is_some_and(|c| ";,(){}".contains(c)), spaced: true, end: None },
    Opener { text: "/*", before: |c| c.is_some_and(|c| ";,({[".contains(c)), spaced: true, end: Some("*/") },
    Opener { text: "<!--", before: |c| c == Some('>'), spaced: false, end: Some("-->") },
];

/// Comments of template languages: Jinja, Razor, ERB, JSP, FreeMarker and Blade. A `{` before `{#` is Handlebars.
const TEMPLATE: [Opener; 8] = [
    Opener { text: "{# ", before: |c| c != Some('{'), spaced: false, end: Some("#}") },
    Opener { text: "{#- ", before: |c| c != Some('{'), spaced: false, end: Some("#}") },
    Opener { text: "@*", before: |_| true, spaced: true, end: Some("*@") },
    Opener { text: "<%#", before: |_| true, spaced: true, end: Some("%>") },
    Opener { text: "<%-#", before: |_| true, spaced: true, end: Some("%>") },
    Opener { text: "<%--", before: |_| true, spaced: true, end: Some("--%>") },
    Opener { text: "<#--", before: |_| true, spaced: true, end: Some("-->") },
    Opener { text: "{{--", before: |_| true, spaced: true, end: Some("--}}") },
];

impl Opener {
    /// Whether `prefix` ends inside a comment this opener started.
    fn open_in(&self, prefix: &str) -> bool {
        prefix.match_indices(self.text).any(|(i, _)| {
            let rest = &prefix[i + self.text.len()..];
            let next = rest.chars().next();
            (self.before)(prefix[..i].chars().next_back())
                && (!self.spaced || next.is_none_or(|c| c.is_whitespace() || (self.text == "/*" && c == '*')))
                && !self.end.is_some_and(|end| rest.contains(end))
        })
    }
}

fn in_template_comment(prefix: &str) -> bool {
    TEMPLATE.iter().any(|o| o.open_in(prefix))
}

/// Whether the text before a keyword has a comment opener: `//`, `/*`, `<!--`, `#`, `--`, `{-`, `(*` at the start or
/// after a space, one of [`GLUED`] or [`TEMPLATE`], or `*`, `;`, `%`, `"""`, `'''` at the line start. A line the
/// search cut starts at any opener.
fn has_opener(prefix: &str, cut: bool) -> bool {
    const ANY: [&str; 8] = ["//", "/*", "<!--", "#", "--", "{-", "(*", "*"];
    if cut {
        return ANY.iter().chain(&[";", "%", "\"\"\"", "'''"]).any(|m| prefix.contains(m));
    }
    let after_space =
        |m: &str| prefix.match_indices(m).any(|(i, _)| i == 0 || prefix[..i].ends_with(char::is_whitespace));
    let lead = prefix.trim_start();
    ANY[..7].iter().any(|m| after_space(m))
        || GLUED.iter().any(|o| o.open_in(prefix))
        || in_template_comment(prefix)
        || [";", "%", "*", "\"\"\"", "'''"].iter().any(|m| lead.starts_with(m))
}

/// Whether the match at `from..to` of `text` stands in a comment. It may bring the opener itself: `#TODO`, `//@todo`.
fn in_comment(text: &str, from: usize, to: usize, cut: bool) -> bool {
    let punctuation = |c: &char| !c.is_alphanumeric() && !c.is_whitespace();
    let mut end = from;
    std::iter::once(0).chain(text[from..to].chars().take_while(punctuation).map(char::len_utf8)).any(|len| {
        end += len;
        has_opener(&text[..end], cut)
    })
}

/// The comment from the keyword on, without its end; brackets and separators may follow `*/`.
fn clean(text: &str, prefix: &str) -> String {
    let mut text = text.trim_end();
    let code = |c: char| c.is_whitespace() || ")]};,".contains(c);
    if let Some(rest) = text.trim_end_matches(code).strip_suffix("*/") {
        text = rest.trim_end();
    } else if let Some(rest) = ["-->", "-}", "*)", "\"\"\"", "'''"].iter().find_map(|end| text.strip_suffix(end)) {
        text = rest.trim_end();
    }
    if in_template_comment(prefix) {
        let ends = ["-#}", "#}", "*@", "--}}", "--%>", "-%>", "%>"];
        if let Some(rest) = ends.iter().find_map(|end| text.strip_suffix(end)) {
            text = rest.trim_end();
        }
    }
    text.to_owned()
}

pub fn count_label(total: usize, limit_hit: bool) -> String {
    let limit = if limit_hit { " (limit reached)" } else { "" };
    format!("{total} TODO item{}{limit}", if total == 1 { "" } else { "s" })
}

/// Line number, text, UTF-16 ranges and column offset of the text.
type SearchLine = (u32, String, Vec<(u32, u32)>, u32);
type ShownItem = (u32, String, String);

fn items_of(lines: &[SearchLine], patterns: &[Pattern]) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    for (line, text, ranges, offset) in lines {
        for &(from, to) in ranges {
            let (a, b) = (lsp::utf16_to_byte(text, from), lsp::utf16_to_byte(text, to));
            if !in_comment(text, a, b, *offset > 0) {
                continue;
            }
            let col = offset + from;
            if out.iter().any(|i| i.line == *line && i.col == col) {
                continue;
            }
            let matched = &text[a..b];
            let pattern = Pattern::of(patterns, matched);
            let keyword = pattern.and_then(|p| p.label.as_deref()).unwrap_or(matched).to_owned();
            let icon = pattern.map_or_else(String::new, |p| p.icon.clone());
            out.push(Item { line: *line, col, keyword, text: clean(&text[a..], &text[..a]), icon });
        }
    }
    out.sort_by_key(|i| (i.line, i.col));
    out
}

pub struct TodoPanel {
    backend: Backend,
    editors: Entity<EditorArea>,
    filter: Entity<InputState>,
    groups: Vec<Group>,
    collapsed: HashSet<PathBuf>,
    case: bool,
    /// The patterns of the last scan.
    patterns: std::rc::Rc<Vec<Pattern>>,
    current_file: bool,
    scope: Option<Scoped>,
    /// Files that arrived from the running scan and are not shown yet.
    incoming: Vec<Group>,
    flush: Option<Task<()>>,
    changed: HashSet<PathBuf>,
    removed: HashSet<PathBuf>,
    rescan_task: Option<Task<()>>,
    patching: Option<Task<()>>,
    scanned_file: Option<PathBuf>,
    started: bool,
    running: bool,
    limit_hit: bool,
    request: Option<RequestId>,
    selected: Option<(PathBuf, u32, u32)>,
    /// Group By › Directory.
    by_directory: bool,
    options_menu: Option<Point<Pixels>>,
    row_menu: Option<RowMenu>,
    focus: FocusHandle,
    preview: Option<Preview>,
    task: Option<Task<()>>,
    preview_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl TodoPanel {
    pub fn new(backend: Backend, editors: Entity<EditorArea>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter TODO items"));
        let subscriptions = vec![
            cx.subscribe_in(&filter, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| {
                if let BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) = event
                    && this.started
                    && Pattern::all(&this.settings())
                        .iter()
                        .map(|p| p.regex.as_str())
                        .ne(this.patterns.iter().map(|p| p.regex.as_str()))
                {
                    this.refresh(cx);
                }
                if let BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) = event {
                    let keep =
                        |p: &&ide_core::IpcPath| !p.components().any(|c| IGNORED.iter().any(|i| c.as_os_str() == *i));
                    let changed = created.iter().chain(modified).filter(keep).map(|p| p.to_path_buf()).collect();
                    let gone = removed.iter().filter(keep).map(|p| p.to_path_buf()).collect();
                    this.queue_rescan(changed, gone, RESCAN_AFTER, cx);
                }
            }),
            cx.observe(&editors, |this, _, cx| {
                if this.current_file && this.started && this.scanned_file != this.active(cx) {
                    this.refresh(cx);
                }
            }),
        ];
        let by_directory = crate::session::ui_load(&backend.dirs.data, "todo-by-directory").unwrap_or(false);
        Self {
            backend,
            editors,
            filter,
            groups: Vec::new(),
            collapsed: HashSet::new(),
            case: true,
            patterns: Default::default(),
            current_file: false,
            scope: None,
            incoming: Vec::new(),
            flush: None,
            changed: HashSet::new(),
            removed: HashSet::new(),
            rescan_task: None,
            patching: None,
            scanned_file: None,
            started: false,
            running: false,
            limit_hit: false,
            request: None,
            selected: None,
            by_directory,
            options_menu: None,
            row_menu: None,
            focus: cx.focus_handle(),
            preview: None,
            task: None,
            preview_task: None,
            _subscriptions: subscriptions,
        }
    }

    fn active(&self, cx: &App) -> Option<PathBuf> {
        self.editors.read(cx).active().map(|v| v.read(cx).path.clone())
    }

    pub fn set_current_file(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.current_file != on || self.scope.is_some() {
            self.current_file = on;
            self.scope = None;
            self.refresh(cx);
        }
    }

    /// The Scope Based tab over `scope`.
    pub fn set_scope(&mut self, scope: Scoped, cx: &mut Context<Self>) {
        if self.scope != Some(scope) || self.current_file {
            self.current_file = false;
            self.scope = Some(scope);
            self.refresh(cx);
        }
    }

    pub fn toggle_case(&mut self, cx: &mut Context<Self>) {
        self.case = !self.case;
        self.refresh(cx);
    }

    pub fn set_filter(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |f, cx| f.set_value(text.to_owned(), window, cx));
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn collapsed_count(&self) -> usize {
        self.collapsed.len()
    }

    pub fn collapse_all(&mut self, collapse: bool, cx: &mut Context<Self>) {
        self.collapsed = if collapse {
            let dirs = self.groups.iter().filter(|_| self.by_directory).filter_map(|g| g.path.parent());
            self.groups.iter().map(|g| g.path.clone()).chain(dirs.map(Path::to_path_buf)).collect()
        } else {
            HashSet::new()
        };
        cx.notify();
    }

    pub fn groups_by_directory(&self) -> bool {
        self.by_directory
    }

    pub fn toggle_by_directory(&mut self, cx: &mut Context<Self>) {
        self.by_directory = !self.by_directory;
        crate::session::ui_store(&self.backend.dirs.data, "todo-by-directory", &self.by_directory);
        cx.notify();
    }

    fn selected_item(&self) -> Option<(&Path, &Item)> {
        let (path, line, col) = self.selected.as_ref()?;
        let group = self.groups.iter().find(|g| g.path == *path)?;
        Some((path, group.items.iter().find(|i| i.line == *line && i.col == *col)?))
    }

    fn copy_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_item().map(|(_, item)| item.text.clone()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn run_row_menu(&mut self, command: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(RowMenu { path, item, .. }) = self.row_menu.take() else { return };
        match command {
            MENU_JUMP => self.jump(path, &item, window, cx),
            MENU_COPY => cx.write_to_clipboard(ClipboardItem::new_string(item.text)),
            _ => {
                let location = format!("{}:{}", path.display(), item.line + 1);
                cx.write_to_clipboard(ClipboardItem::new_string(location));
            }
        }
        cx.notify();
    }

    /// Opens the item and leaves the keyboard in the editor.
    fn jump(&mut self, path: PathBuf, item: &Item, window: &mut Window, cx: &mut Context<Self>) {
        self.select(path, item.line, item.col, window, cx);
        if let Some(view) = self.editors.read(cx).active() {
            view.read(cx).state.read(cx).focus_handle(cx).focus(window, cx);
        }
    }

    pub fn preview_lines(&self) -> Vec<String> {
        self.preview.as_ref().map(|p| p.lines.clone()).unwrap_or_default()
    }

    /// The files with their items after the filter text; the groups are kept sorted by relative path.
    fn visible(&self, cx: &App) -> Vec<Listed> {
        let needle = self.filter.read(cx).value().to_string();
        let lower = needle.to_lowercase();
        let keep = |i: &Item| {
            needle.is_empty()
                || if self.case { i.text.contains(&needle) } else { i.text.to_lowercase().contains(&lower) }
        };
        self.groups
            .iter()
            .map(|g| (g.path.clone(), g.rel.clone(), g.items.iter().filter(|i| keep(i)).cloned().collect::<Vec<_>>()))
            .filter(|(_, _, items)| !items.is_empty())
            .collect()
    }

    /// (relative path, [(line, keyword, text)]) as the list shows them.
    pub fn shown(&self, cx: &App) -> Vec<(String, Vec<ShownItem>)> {
        let item = |i: Item| (i.line, i.keyword, i.text);
        self.visible(cx).into_iter().map(|(_, rel, items)| (rel, items.into_iter().map(item).collect())).collect()
    }

    fn query(&self, cx: &App) -> Option<SearchQuery> {
        let scope = if self.current_file {
            SearchScope::Files { paths: vec![self.active(cx)?.into()] }
        } else {
            match self.scope {
                None => SearchScope::FileSet { set: ProjectFileSet::All },
                Some(Scoped::Production) => SearchScope::FileSet { set: ProjectFileSet::Production },
                Some(Scoped::Test) => SearchScope::FileSet { set: ProjectFileSet::Test },
                Some(Scoped::Open) => SearchScope::Files {
                    paths: self.editors.read(cx).tabs().iter().map(|t| t.read(cx).path.clone().into()).collect(),
                },
            }
        };
        Some(SearchQuery {
            pattern: Pattern::query(&self.patterns)?,
            is_regex: true,
            case_sensitive: self.case,
            whole_word: false,
            include: Vec::new(),
            exclude: Vec::new(),
            scope,
            max_matches: 0,
            context: SearchContext::Any,
            include_excluded: false,
            skip_large_files: true,
        })
    }

    /// Starts a search: its id, the events and the call that ends with it.
    fn stream(
        &self,
        query: SearchQuery,
        cx: &App,
    ) -> (RequestId, futures::channel::mpsc::UnboundedReceiver<SearchEvent>, Task<IdeResult<()>>) {
        let id = RequestId::next();
        let (tx, rx) = futures::channel::mpsc::unbounded();
        let call = self.backend.call(cx, move |host, w| async move {
            let sink = Channel::new(move |event| {
                tx.unbounded_send(event).ok();
            });
            ops::search::search_start(&host, &w, id, query, sink).await
        });
        (id, rx, call)
    }

    /// Scans again: the project, or the file in front.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.started = true;
        if let Some(id) = self.request.take() {
            self.backend.host.cancel_request(id);
        }
        self.task = None;
        self.patching = None;
        self.flush = None;
        self.incoming.clear();
        self.groups.clear();
        self.limit_hit = false;
        self.scanned_file = self.active(cx);
        self.patterns = std::rc::Rc::new(Pattern::all(&self.settings()));
        let Some(query) = self.query(cx) else {
            self.running = false;
            return cx.notify();
        };
        self.running = true;
        let (id, mut rx, call) = self.stream(query, cx);
        self.request = Some(id);
        self.task = Some(cx.spawn(async move |this, cx| {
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
            call.await.ok();
            this.update(cx, |this, cx| {
                if this.request == Some(id) {
                    this.flush_incoming();
                    this.running = false;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    /// The TODO settings of the project (its own patterns over the user's).
    fn settings(&self) -> ide_core::settings::TodoSettings {
        self.backend.effective().todo
    }

    fn group_of(&self, file: ide_search::FileMatches) -> Option<Group> {
        let lines: Vec<_> = file.matches.into_iter().map(|m| (m.line, m.text, m.ranges, m.text_offset)).collect();
        let items = items_of(&lines, &self.patterns);
        if items.is_empty() {
            return None;
        }
        let path = file.path.to_path_buf();
        let root = self.backend.host.project_root(&self.backend.window).ok();
        let rel =
            if file.rel_path.starts_with('/') { crate::problems::shown(&path, root.as_deref()) } else { file.rel_path };
        Some(Group { rel, path, items })
    }

    /// Moves the files that arrived into the list, which stays sorted.
    fn flush_incoming(&mut self) {
        self.flush = None;
        if self.incoming.is_empty() {
            return;
        }
        self.groups.append(&mut self.incoming);
        self.groups.sort_by(|a, b| a.rel.cmp(&b.rel));
    }

    fn on_event(&mut self, event: SearchEvent, cx: &mut Context<Self>) {
        match event {
            SearchEvent::File { file } => {
                self.incoming.extend(self.group_of(file));
                if self.flush.is_none() {
                    self.flush = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(FLUSH_AFTER).await;
                        this.update(cx, |this, cx| {
                            this.flush_incoming();
                            cx.notify();
                        })
                        .ok();
                    }));
                }
            }
            SearchEvent::Done { summary } => {
                self.flush_incoming();
                self.limit_hit = summary.limit_hit;
                self.running = false;
                cx.notify();
            }
        }
    }

    /// Files changed on disk are scanned again once the changes settle, as the web's TODO index does.
    fn queue_rescan(&mut self, changed: Vec<PathBuf>, removed: Vec<PathBuf>, delay: Duration, cx: &mut Context<Self>) {
        if !self.started || (changed.is_empty() && removed.is_empty()) {
            return;
        }
        self.changed.extend(changed);
        self.removed.extend(removed);
        self.rescan_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| this.rescan(cx)).ok();
        }));
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = std::mem::take(&mut self.changed).into_iter().collect();
        let gone: Vec<PathBuf> = std::mem::take(&mut self.removed).into_iter().collect();
        let whole = paths.len() > MAX_INCREMENTAL
            || self.scope.is_some()
            || (self.current_file && paths.iter().any(|p| Some(p) == self.scanned_file.as_ref()));
        if whole {
            return self.refresh(cx);
        }
        if self.current_file {
            return;
        }
        if self.running || self.patching.is_some() {
            return self.queue_rescan(paths, gone, Duration::from_secs(1), cx);
        }
        let before = self.groups.len();
        self.groups.retain(|g| !gone.iter().any(|r| g.path.starts_with(r)));
        if paths.is_empty() {
            if self.groups.len() != before {
                cx.notify();
            }
            return;
        }
        let at: Vec<PathBuf> = paths.clone();
        let mut query = self.query(cx);
        if let Some(q) = query.as_mut() {
            q.scope = SearchScope::Files { paths: at.iter().cloned().map(Into::into).collect() };
        }
        let Some(query) = query else { return };
        let (_, mut rx, call) = self.stream(query, cx);
        self.patching = Some(cx.spawn(async move |this, cx| {
            let mut found = Vec::new();
            while let Some(event) = rx.next().await {
                if let SearchEvent::File { file } = event {
                    found.push(file);
                }
            }
            call.await.ok();
            this.update(cx, |this, cx| {
                this.patching = None;
                this.groups.retain(|g| !at.contains(&g.path));
                let groups: Vec<Group> = found.into_iter().filter_map(|f| this.group_of(f)).collect();
                this.groups.extend(groups);
                this.groups.sort_by(|a, b| a.rel.cmp(&b.rel));
                cx.notify();
            })
            .ok();
        }));
    }

    /// Selects the item, shows its line in the preview and opens the file there.
    pub fn select(&mut self, path: PathBuf, line: u32, col: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some((path.clone(), line, col));
        self.editors.update(cx, |e, cx| e.open(path.clone(), Some(Pos::new(line, col)), window, cx));
        let first = line.saturating_sub(4);
        let host = self.backend.host.clone();
        let read = cx.background_spawn(async move {
            let text = crate::backend::read_text(&host, &path).unwrap_or_default();
            text.lines().skip(first as usize).take((line - first + 8) as usize).map(str::to_owned).collect::<Vec<_>>()
        });
        self.preview_task = Some(cx.spawn(async move |this, cx| {
            let lines = read.await;
            this.update(cx, |this, cx| {
                this.preview = Some(Preview { first, hit: line, lines });
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

fn button(id: &'static str, name: &'static str, pressed: bool, p: &theme::Palette, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(22.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(metrics::control_radius())
        .cursor_pointer()
        .when(pressed, |d| d.bg(p.selected))
        .hover(|d| d.bg(p.hover))
        .child(crate::icons::icon(name, metrics::ICON, cx))
}

impl TodoPanel {
    fn fold(&mut self, key: &Path, cx: &mut Context<Self>) {
        if !self.collapsed.remove(key) {
            self.collapsed.insert(key.to_path_buf());
        }
        cx.notify();
    }

    fn opens_row_menu(
        &self,
        path: &Path,
        item: &Item,
        copy: bool,
        cx: &Context<Self>,
    ) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
        let (path, item) = (path.to_path_buf(), item.clone());
        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
            window.focus(&this.focus, cx);
            if copy {
                this.selected = Some((path.clone(), item.line, item.col));
            }
            this.row_menu = Some(RowMenu { at: e.position, path: path.clone(), item: item.clone(), copy });
            cx.notify();
        })
    }

    fn row_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.row_menu.as_ref()?;
        let mut rows = vec![ctxpop::Row::item(MENU_JUMP, "Jump to Source").hint("F4")];
        if menu.copy {
            rows.push(ctxpop::Row::Sep);
            let copy = if cfg!(target_os = "macos") { "\u{2318}C" } else { "Ctrl+C" };
            rows.push(ctxpop::Row::item(MENU_COPY, "Copy").hint(copy));
            rows.push(ctxpop::Row::item(MENU_COPY_LOCATION, "Copy Location"));
        }
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = ctxpop::menu(
            "todo-row-menu",
            menu.at,
            &rows,
            move |id| {
                let panel = pick.clone();
                Box::new(move |_, window, cx| panel.update(cx, |this, cx| this.run_row_menu(id, window, cx)))
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.row_menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }

    fn options_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.options_menu?;
        let rows = [ctxpop::Row::item(0, "Group By Directory").active(self.by_directory)];
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = ctxpop::menu(
            "todo-options-menu",
            at,
            &rows,
            move |_| {
                let panel = pick.clone();
                Box::new(move |_, _, cx| {
                    panel.update(cx, |this, cx| {
                        this.options_menu = None;
                        this.toggle_by_directory(cx)
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.options_menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }
}

impl Render for TodoPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.started {
            self.started = true;
            cx.spawn(async move |this, cx| this.update(cx, |this, cx| this.refresh(cx)).ok().unwrap_or_default())
                .detach();
        }
        let p = *theme::palette(cx);
        let files = self.visible(cx);
        let total: usize = files.iter().map(|g| g.2.len()).sum();
        let tab = |id: &'static str, label: &'static str, mine: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .px_2()
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(self.scope.is_none() && self.current_file == mine, |d| d.bg(p.selected))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.set_current_file(mine, cx)))
        };
        let scope_tab = div()
            .id("todo-scope")
            .px_2()
            .h(px(24.))
            .flex()
            .items_center()
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(self.scope.is_some(), |d| d.bg(p.selected))
            .child(match self.scope {
                Some(s) => format!("Scope Based: {}", s.label()),
                None => "Scope Based".to_owned(),
            })
            .on_click(cx.listener(|this, _, _, cx| {
                let at = Scoped::ALL.iter().position(|s| Some(*s) == this.scope);
                this.set_scope(Scoped::ALL[at.map_or(0, |i| (i + 1) % Scoped::ALL.len())], cx)
            }));
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .child(tab("todo-project", "Project", false, cx))
            .child(tab("todo-file", "Current File", true, cx))
            .child(scope_tab)
            .child(div().flex_1())
            .child(
                button("todo-expand", "expand-all", false, &p, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(false, cx))),
            )
            .child(
                button("todo-collapse", "collapse-all", false, &p, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(true, cx))),
            )
            .child(
                button("todo-case", "case", self.case, &p, cx)
                    .tooltip(theme::tooltip("Match Case".to_owned()))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_case(cx))),
            )
            .child(
                button("todo-refresh", "refresh", false, &p, cx)
                    .tooltip(theme::tooltip("Refresh".to_owned()))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                button("todo-options", "more", self.options_menu.is_some(), &p, cx)
                    .debug_selector(|| "todo-options".to_owned())
                    .tooltip(theme::tooltip("Options".to_owned()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.options_menu = Some(window.mouse_position());
                        cx.notify()
                    })),
            );
        let menus = [self.options_menu(cx), self.row_menu(cx)];
        let root = self.backend.host.project(&self.backend.window).ok().map(|p| p.root.clone());
        let dirs = if self.by_directory { by_directory(files) } else { vec![(None, files)] };
        let deeper = if self.by_directory { px(16.) } else { px(0.) };
        let mut rows = Vec::new();
        let mut drawn = 0;
        let mut n = 0;
        for (d, (dir, files)) in dirs.into_iter().enumerate() {
            if drawn >= MAX_ROWS {
                break;
            }
            if let Some(dir) = dir {
                let key = files[0].0.parent().map(Path::to_path_buf).unwrap_or_default();
                let folded = self.collapsed.contains(&key);
                let label = match (dir.is_empty(), &root) {
                    (true, Some(root)) => root.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                    _ => dir,
                };
                let count: usize = files.iter().map(|f| f.2.len()).sum();
                rows.push(
                    div()
                        .id(("todo-dir-row", d))
                        .debug_selector(move || format!("todo-dir-{d}"))
                        .px_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if folded { "\u{25b8}" } else { "\u{25be}" })
                        .child(icons::icon("folder", metrics::ICON, cx))
                        .child(format!("{label} ({count})"))
                        .on_click(cx.listener(move |this, _, _, cx| this.fold(&key, cx)))
                        .into_any_element(),
                );
                if folded {
                    n += files.len();
                    continue;
                }
            }
            for (path, rel, items) in files {
                if drawn >= MAX_ROWS {
                    break;
                }
                let n = {
                    n += 1;
                    n - 1
                };
                let name = match Path::new(&rel).file_name() {
                    Some(name) if self.by_directory => name.to_string_lossy().into_owned(),
                    _ => rel,
                };
                let folded = self.collapsed.contains(&path);
                let key = path.clone();
                rows.push(
                    div()
                        .id(("todo-file-row", n))
                        .debug_selector(move || format!("todo-file-{n}"))
                        .pl(px(8.) + deeper)
                        .pr_2()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .cursor_pointer()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if folded { "\u{25b8}" } else { "\u{25be}" })
                        .child(format!("{name} ({})", items.len()))
                        .on_click(cx.listener(move |this, _, _, cx| this.fold(&key, cx)))
                        .on_mouse_down(MouseButton::Right, self.opens_row_menu(&path, &items[0], false, cx))
                        .into_any_element(),
                );
                if folded {
                    continue;
                }
                for (i, item) in items.into_iter().enumerate().take(MAX_ROWS - drawn) {
                    drawn += 1;
                    let (target, line, col) = (path.clone(), item.line, item.col);
                    let selected = self.selected.as_ref() == Some(&(path.clone(), line, col));
                    rows.push(
                        div()
                            .id(("todo-item", n * 100_000 + i))
                            .debug_selector(move || format!("todo-item-{n}-{i}"))
                            .pl(px(24.) + deeper)
                            .pr_2()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .cursor_pointer()
                            .when(selected, |d| d.bg(p.selected))
                            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                            .items_center()
                            .child(crate::icons::icon(icon_of(&item.icon), metrics::ICON, cx))
                            .child(div().flex_1().min_w_0().truncate().child(item.text.clone()))
                            .child(div().flex_none().text_color(p.fg_muted).child(format!("{}:{}", line + 1, col + 1)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.focus(&this.focus, cx);
                                this.select(target.clone(), line, col, window, cx)
                            }))
                            .on_mouse_down(MouseButton::Right, self.opens_row_menu(&path, &item, true, cx))
                            .into_any_element(),
                    );
                }
            }
        }
        let preview = self.preview.as_ref().map(|pv| {
            div().h(px(150.)).flex_none().overflow_hidden().border_t_1().border_color(p.border).children(
                pv.lines.iter().enumerate().map(|(n, text)| {
                    let line = pv.first + n as u32;
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .px_2()
                        .when(line == pv.hit, |d| d.bg(p.selected))
                        .child(div().w(px(36.)).text_color(p.fg_secondary).child((line + 1).to_string()))
                        .child(text.clone())
                }),
            )
        });
        let status = if self.running {
            "Scanning for TODO items\u{2026}".to_owned()
        } else if total == 0 {
            "No TODO items found".to_owned()
        } else {
            count_label(total, self.limit_hit)
        };
        div()
            .id("todo")
            .key_context("TodoPanel")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &CopyTodo, _, cx| this.copy_selected(cx)))
            .on_action(cx.listener(|this, _: &JumpToTodo, window, cx| {
                if let Some((path, item)) = this.selected_item().map(|(p, i)| (p.to_path_buf(), i.clone())) {
                    this.jump(path, &item, window, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(toolbar)
            .child(div().px_2().pb_1().child(Input::new(&self.filter)))
            .child(div().px_2().text_color(p.fg_muted).text_size(metrics::fs_small()).child(status))
            .child(div().id("todo-rows").flex_1().min_h_0().overflow_y_scroll().children(rows))
            .children(preview)
            .children(menus.into_iter().flatten())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_commit_check_finds_only_the_todo_items_the_change_adds() {
        let patterns = Pattern::all(&Default::default());
        let before = "fn a() {}\n// TODO: old one\n";
        let after = "// FIXME: new\nfn a() {}\n// TODO: old one\nlet x = 1; // TODO: another\n// TODO: old one\n";
        assert_eq!(
            new_items(Some(before), after, &patterns),
            [
                (0, "// FIXME: new".to_owned()),
                (3, "let x = 1; // TODO: another".to_owned()),
                (4, "// TODO: old one".to_owned()),
            ]
        );
        assert_eq!(new_items(None, "// TODO x", &patterns), [(0, "// TODO x".to_owned())], "a new file");
        assert!(new_items(Some(before), before, &patterns).is_empty());
        let beside = new_items(None, "// TODO\u{4fee}\u{590d}\n// XTODO", &patterns);
        assert_eq!(beside.iter().map(|i| i.0).collect::<Vec<_>>(), [0], "beside Chinese text, not inside a word");
    }

    fn one(text: &str, from: u32, to: u32, offset: u32) -> Vec<Item> {
        items_of(&[(3, text.to_owned(), vec![(from, to)], offset)], &Pattern::all(&Default::default()))
    }

    #[test]
    fn a_pattern_of_the_settings_names_its_items_and_gives_their_icon() {
        let settings = ide_core::settings::TodoSettings {
            patterns: vec![
                ide_core::settings::TodoPattern { pattern: "\\bNOTE\\b".into(), icon: "info".into() },
                ide_core::settings::TodoPattern { pattern: "BUG-\\d+".into(), icon: "error".into() },
                ide_core::settings::TodoPattern { pattern: "(".into(), icon: String::new() },
            ],
        };
        let patterns = Pattern::all(&settings);
        assert_eq!(patterns.len(), 2, "an invalid expression is left out");
        assert_eq!(Pattern::query(&patterns).as_deref(), Some(r"(?:(?-u:\b)NOTE(?-u:\b))|(?:BUG-\d+)"));
        assert_eq!(ascii_word_edges(r"\bИСПРАВИТЬ\b"), r"\bИСПРАВИТЬ\b", "a Cyrillic keyword keeps its edges");
        assert_eq!(ascii_word_edges(r"\\b\bx"), r"\\b(?-u:\b)x", "an escaped backslash is not an edge");
        assert_eq!(new_items(None, "// NOTE修复", &patterns).len(), 1, "text of another script may touch the keyword");
        let found = items_of(&[(0, "// note: and BUG-12".to_owned(), vec![(3, 7), (13, 19)], 0)], &patterns);
        assert_eq!((found[0].keyword.as_str(), found[0].icon.as_str()), ("NOTE", "info"));
        assert_eq!((found[1].keyword.as_str(), found[1].icon.as_str()), ("BUG-12", "error"));
        assert_eq!(icon_of(&found[1].icon), "error");
    }

    #[test]
    fn only_a_keyword_in_a_comment_is_an_item() {
        assert_eq!(one("  // TODO: fix this */", 5, 9, 0)[0].text, "TODO: fix this");
        assert_eq!(one("x = 1  # FIXME", 9, 14, 0)[0].keyword, "FIXME");
        assert_eq!(one("x = 1  # fixme", 9, 14, 0)[0].keyword, "FIXME", "the pattern name, not the text");
        assert!(one("let s = \"TODO\";", 9, 13, 0).is_empty());
        assert!(one("see http://x/TODO", 13, 17, 0).is_empty());
        assert_eq!(one(" * HACK around", 3, 7, 0).len(), 1);
        assert_eq!(one("TODO", 0, 4, 12).len(), 0);
    }

    fn texts(line: &str, patterns: &[&str]) -> Vec<String> {
        let patterns =
            patterns.iter().map(|p| ide_core::settings::TodoPattern { pattern: (*p).into(), icon: "".into() });
        let patterns = Pattern::all(&ide_core::settings::TodoSettings { patterns: patterns.collect() });
        let regex = regex::Regex::new(&Pattern::query(&patterns).unwrap()).unwrap();
        let units = |byte: usize| line[..byte].encode_utf16().count() as u32;
        let ranges = regex.find_iter(line).map(|m| (units(m.start()), units(m.end()))).collect();
        items_of(&[(0, line.to_owned(), ranges, 0)], &patterns).into_iter().map(|i| i.text).collect()
    }

    #[test]
    fn a_comment_right_after_code_and_a_template_comment_have_items() {
        for (line, text) in [
            ("{/* TODO: a */}", "TODO: a"),
            ("foo();//TODO", "TODO"),
            ("if (a) {// TODO", "TODO"),
            ("f(a,/*TODO*/ b)", "TODO*/ b)"),
            ("{{/* TODO: b */}}", "TODO: b"),
            ("f(/* a */ b, /* TODO: c */);", "TODO: c"),
            ("</div><!-- TODO -->", "TODO"),
            ("<p>{# TODO: a #}", "TODO: a"),
            ("{#- TODO: b -#}", "TODO: b"),
            ("{# a #}{# TODO #}", "TODO"),
            ("@* TODO: c *@", "TODO: c"),
            ("<%-- TODO: d --%>", "TODO: d"),
            ("<#-- TODO: e -->", "TODO: e"),
            ("{{-- TODO: f --}}", "TODO: f"),
            ("<%# TODO: g %>", "TODO: g"),
            ("<%-# TODO: h -%>", "TODO: h"),
            ("// TODO: drop <%= name %>", "TODO: drop <%= name %>"),
            ("# TODO: strip ${v%%#}", "TODO: strip ${v%%#}"),
        ] {
            assert_eq!(texts(line, &[r"\bTODO\b"]), [text], "{line}");
        }
        for line in [
            "get(\"https://example.com\"); TODO",
            "glob(\"{src,test}/**/*.ts\"); TODO",
            "out=(\"${lines[@]//TODO/DONE}\")",
            "setState(/*status=*/Status.TODO)",
            "{/* label */}<Tab>TODO</Tab>",
            "<p><!--label--><b>TODO</b></p>",
            "new URL(`${scheme}//${host}/TODO`)",
            "url(//cdn.example.com/TODO.png)",
            "grep -E '(//|#)TODO'",
            "html.startsWith(\"<!-- TODO\")",
            "color(#fff); TODO",
            "{#if ready}TODO{/if}",
            "echo ${#TODO}",
            "class A {#TODO = 1}",
            "{{# TODO}}x{{/TODO}}",
            "{#- label -#}TODO",
            "<%-- label--%>TODO",
            "<#-- label-->TODO",
            "{{-- label--}}TODO",
            "@* label *@TODO",
            "<%# label %>TODO",
            "import x from \"npm:pkg@*\"; TODO",
        ] {
            assert!(texts(line, &[r"\bTODO\b"]).is_empty(), "{line}");
        }
    }

    #[test]
    fn a_pattern_may_bring_its_own_comment_opener() {
        let patterns = [r"#TODO\b", r"//FIXME\b", r"//@todo\b"];
        assert_eq!(texts("    #TODO a", &patterns), ["#TODO a"]);
        assert_eq!(texts("f() //FIXME b", &patterns), ["//FIXME b"]);
        assert_eq!(texts("foo();//@todo x", &patterns), ["//@todo x"]);
        assert!(texts("x = \"#TODO c\"", &patterns).is_empty());
        assert!(texts("http://FIXME", &patterns).is_empty());
    }

    #[test]
    fn a_column_counts_from_the_real_line_start() {
        assert_eq!(one("// TODO", 3, 7, 40)[0].col, 43);
    }

    #[test]
    fn the_count_is_singular_for_one() {
        assert_eq!(count_label(1, false), "1 TODO item");
        assert_eq!(count_label(2, true), "2 TODO items (limit reached)");
    }
}
