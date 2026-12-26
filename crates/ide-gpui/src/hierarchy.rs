//! The Hierarchy tool window, as `code-insight/hierarchy.ts`: the call hierarchy (Ctrl+Alt+H) or the type hierarchy
//! (Ctrl+H) of the symbol at the caret, with the levels below a node asked for when it is opened. The method hierarchy
//! (Ctrl+Shift+H) is the type hierarchy of the class declaring the method at the caret, each class marked by whether it
//! defines the method.

use crate::backend::Backend;
use crate::deco_ui::symbol_icon;
use crate::editor::{DocView, EditorArea};
use crate::icons;
use crate::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{DocId, IdeResult, OutlineItem, Pos, RequestId, SymbolKind};
use ide_host::Host;
use ide_host::ops::{doc as docs, lsp};
use ide_lsp::types::{HierarchyDirection, HierarchyItem};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

actions!(hierarchy, [TypeHierarchy, CallHierarchy, MethodHierarchy]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Call,
    Type,
    Method,
}

const OPTIONS_KEY: &str = "hierarchy-options";
const SCOPE_KEY: &str = "hierarchy-scopes";

/// The scopes every project has, by the name `filecolor` knows them under and the label shown.
const SCOPES: [(&str, &str); 5] = [
    ("", "All"),
    ("Production", "Production"),
    ("Tests", "Tests"),
    ("Project Files", "Project Files"),
    (CURRENT_FILE, "Current File"),
];
const CURRENT_FILE: &str = "Current File";

/// The toggles of the window, kept for every project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Options {
    sort_alphabetically: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Load {
    Idle,
    Loading,
    Done(usize),
    Failed,
}

struct Node {
    id: usize,
    item: HierarchyItem,
    depth: usize,
    load: Load,
    open: bool,
    recursion: bool,
    /// Method hierarchy: whether the class declares the method itself; unknown until its outline was read, or when the
    /// outline cannot tell.
    defines: Option<bool>,
}

/// The type hierarchy of a method: the signature the classes are marked by.
mod method {
    use super::*;

    fn is_type(kind: SymbolKind) -> bool {
        use SymbolKind::*;
        matches!(kind, Class | Interface | Struct | Enum | Trait)
    }

    fn is_method(kind: SymbolKind) -> bool {
        matches!(kind, SymbolKind::Method | SymbolKind::Function)
    }

    fn holds(item: &OutlineItem, at: Pos) -> bool {
        let r = item.range;
        (r.start.line, r.start.col) <= (at.line, at.col) && (at.line, at.col) <= (r.end.line, r.end.col)
    }

    /// The method around `at` and the type that declares it.
    pub(super) fn at(outline: &[OutlineItem], at: Pos) -> Option<(&OutlineItem, &OutlineItem)> {
        let (mut level, mut owner, mut found) = (outline, None, None);
        while let Some(hit) = level.iter().find(|i| holds(i, at)) {
            if is_type(hit.kind) {
                (owner, found) = (Some(hit), None);
            } else if is_method(hit.kind) && found.is_none() {
                found = Some(hit);
            }
            level = &hit.children;
        }
        Some((owner?, found?))
    }

    /// Whether `at` is on the name `method` is declared with.
    pub(super) fn names(method: &OutlineItem, at: Pos) -> bool {
        let r = method.selection_range;
        (r.start.line, r.start.col) <= (at.line, at.col) && (at.line, at.col) <= (r.end.line, r.end.col)
    }

    /// The hierarchy of the method called at `at`, with its signature: the class that declares it may be in another
    /// file. `None` when the caret is on no call or no server knows.
    pub(super) async fn called(
        host: &Host,
        w: &str,
        doc: DocId,
        at: Pos,
        direction: HierarchyDirection,
    ) -> Option<((Option<HierarchyItem>, Vec<HierarchyItem>), Option<String>)> {
        let found = lsp::lsp_goto(host, w, doc, at, ide_lsp::types::GotoKind::Definition).await.ok()?;
        let target = found.into_iter().next().filter(|t| t.uri.is_none())?;
        let path = target.path.to_path_buf();
        let opened = docs::doc_open(host, w, path.clone()).await.ok()?;
        let found = async {
            let outline = docs::doc_outline(host, w, opened.id).await.ok()?;
            let (owner, method) = self::at(&outline, target.range.start)?;
            if !names(method, target.range.start) {
                return None;
            }
            let at = owner.selection_range.start;
            let related = query(host, w, opened.id, &path, at, Mode::Method, direction).await.ok()?;
            Some((related, Some(signature(method))))
        }
        .await;
        docs::doc_close(host, w, opened.id).await.ok();
        found
    }

    /// `beta(int)` (jdtls) and `beta` name the same method.
    pub(super) fn base_name(name: &str) -> &str {
        name.split(['(', '<']).next().unwrap_or(name).split(" :").next().unwrap_or(name).trim()
    }

    /// The parameter types between the first parentheses of `text`; None when it names no parameters.
    fn parameters(text: &str) -> Option<Vec<String>> {
        let from = text.find('(')? + 1;
        let (mut depth, mut start, mut out) = (0usize, from, Vec::new());
        for (i, c) in text.char_indices().skip_while(|(i, _)| *i < from) {
            match c {
                '<' | '(' | '[' => depth += 1,
                ')' if depth == 0 => {
                    out.push(parameter_type(&text[start..i]));
                    out.retain(|p| !p.is_empty());
                    return Some(out);
                }
                '>' | ')' | ']' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    out.push(parameter_type(&text[start..i]));
                    start = i + 1;
                }
                _ => {}
            }
        }
        None
    }

    /// `final String s` and `String` are the same parameter.
    fn parameter_type(parameter: &str) -> String {
        let text = parameter.split_whitespace().filter(|w| *w != "final").collect::<Vec<_>>().join(" ");
        let mut depth = 0i32;
        let mut space = None;
        for (i, c) in text.char_indices() {
            match c {
                '<' | '[' => depth += 1,
                '>' | ']' => depth -= 1,
                ' ' if depth == 0 => space = Some(i),
                _ => {}
            }
        }
        match space {
            Some(i) if text[i + 1..].chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '$')) => {
                text[..i].to_owned()
            }
            _ => text,
        }
    }

    /// The signature a server names a method with: in the name (`eat(String)`, jdtls) or in the detail
    /// (`(String s): void`); the bare name when neither has a parameter list.
    pub(super) fn signature(item: &OutlineItem) -> String {
        let detail = item.detail.as_deref().map(str::trim).filter(|d| d.starts_with('('));
        match parameters(&item.name).or_else(|| detail.and_then(parameters)) {
            Some(types) => format!("{}({})", base_name(&item.name), types.join(", ")),
            None => base_name(&item.name).to_owned(),
        }
    }

    fn type_at(outline: &[OutlineItem], at: Pos) -> Option<&OutlineItem> {
        outline.iter().find_map(|i| {
            if is_type(i.kind) && i.selection_range.start.line == at.line { Some(i) } else { type_at(&i.children, at) }
        })
    }

    /// Whether the type at `at` declares the method `wanted`. None when a method of the same name and parameter count
    /// has other types (`save(Order)` for a generic `save(T)`): only the server could tell.
    pub(super) fn defines(outline: &[OutlineItem], at: Pos, wanted: &str) -> Option<bool> {
        let owner = type_at(outline, at)?;
        let named: Vec<String> = owner
            .children
            .iter()
            .filter(|c| is_method(c.kind) && base_name(&c.name) == base_name(wanted))
            .map(signature)
            .collect();
        if named.iter().any(|s| s == wanted) {
            return Some(true);
        }
        let count = |s: &str| parameters(s).map(|p| p.len());
        match count(wanted) {
            Some(n) if named.iter().all(|s| count(s).is_some_and(|m| m != n)) => Some(false),
            None if named.is_empty() => Some(false),
            _ => None,
        }
    }

    /// `defines` for each of `items`, whose files are read once each.
    pub(super) async fn mark(
        host: Arc<Host>,
        w: Arc<str>,
        items: Vec<(usize, HierarchyItem)>,
        wanted: String,
    ) -> IdeResult<Vec<(usize, Option<bool>)>> {
        let mut outlines: HashMap<PathBuf, Vec<OutlineItem>> = HashMap::new();
        let mut out = Vec::new();
        for (id, item) in items.into_iter().filter(|(_, i)| i.uri.is_none()) {
            let path = item.path.to_path_buf();
            if !outlines.contains_key(&path) {
                let Ok(opened) = docs::doc_open(&host, &w, path.clone()).await else { continue };
                let outline = docs::doc_outline(&host, &w, opened.id).await.unwrap_or_default();
                docs::doc_close(&host, &w, opened.id).await.ok();
                outlines.insert(path.clone(), outline);
            }
            out.push((id, defines(&outlines[&path], item.selection_range.start, &wanted)));
        }
        Ok(out)
    }
}

pub struct HierarchyPanel {
    editors: Entity<EditorArea>,
    backend: Backend,
    mode: Mode,
    direction: HierarchyDirection,
    nodes: Vec<Node>,
    selected: Option<usize>,
    generation: u64,
    next_id: usize,
    loading: bool,
    view: Option<WeakEntity<DocView>>,
    /// Method hierarchy: the signature of the method.
    method: Option<String>,
    options: Options,
    scope: String,
    scope_menu: Option<Point<Pixels>>,
    /// Expand All, while it loads levels.
    expanding: Option<Task<()>>,
}

/// The most levels one Expand All loads, and how many at a time.
const MAX_EXPAND_LOADS: usize = 500;
const EXPAND_AT_ONCE: usize = 4;

fn key(item: &HierarchyItem) -> (PathBuf, u32, u32, String) {
    let p = item.selection_range.start;
    (item.path.to_path_buf(), p.line, p.col, item.name.clone())
}

pub fn title(mode: Mode, direction: HierarchyDirection, name: &str) -> String {
    let what = match (mode, direction) {
        (Mode::Call, HierarchyDirection::Incoming) => "Callers",
        (Mode::Call, HierarchyDirection::Outgoing) => "Callees",
        (Mode::Method, _) => "Method Hierarchy",
        (Mode::Type, HierarchyDirection::Incoming) => "Supertypes",
        (Mode::Type, HierarchyDirection::Outgoing) => "Subtypes",
    };
    format!("{what} of {name}")
}

fn none_found(mode: Mode, direction: HierarchyDirection) -> &'static str {
    match (mode, direction) {
        (Mode::Call, HierarchyDirection::Incoming) => "\u{2014} no callers found",
        (Mode::Call, HierarchyDirection::Outgoing) => "\u{2014} no callees found",
        (_, HierarchyDirection::Incoming) => "\u{2014} no supertypes found",
        (_, HierarchyDirection::Outgoing) => "\u{2014} no subtypes found",
    }
}

/// Where a node leads: a caller's call site, else the symbol itself.
fn target(mode: Mode, direction: HierarchyDirection, item: &HierarchyItem) -> Pos {
    match (mode, direction, item.from_ranges.first()) {
        (Mode::Call, HierarchyDirection::Incoming, Some(r)) => r.start,
        _ => item.selection_range.start,
    }
}

async fn query(
    host: &Host,
    w: &str,
    doc: DocId,
    path: &Path,
    at: Pos,
    mode: Mode,
    direction: HierarchyDirection,
) -> IdeResult<(Option<HierarchyItem>, Vec<HierarchyItem>)> {
    match mode {
        Mode::Call => {
            let found = lsp::lsp_call_hierarchy(host, w, RequestId::next(), doc, at, direction).await?;
            Ok((found.root, found.items))
        }
        _ if python::is_python(path) => python::query(host, w, doc, path, at, direction).await,
        _ => {
            let root = lsp::lsp_prepare_type_hierarchy(host, w, doc, at).await?;
            Ok((root, lsp::lsp_type_hierarchy(host, w, ide_core::RequestId::next(), doc, at, direction).await?))
        }
    }
}

/// The Python type hierarchy, as `pythonHierarchy.ts`: basedpyright and pyrefly have no type-hierarchy
/// provider, so it comes from the project's inheritance graph (every `class X(Base)`, attached roots
/// included), merged with whatever a server does answer.
mod python {
    use super::*;
    use ide_core::Range;
    use ide_host::ops::nav::{self, ClassInheritance};
    use std::collections::HashSet;

    pub(super) fn is_python(path: &Path) -> bool {
        matches!(path.extension().and_then(|e| e.to_str()), Some("py" | "pyi"))
    }

    /// The innermost class whose extent holds `at`.
    pub(super) fn enclosing_class(items: &[OutlineItem], at: Pos) -> Option<&OutlineItem> {
        let holds = |r: &Range| {
            (r.start.line, r.start.col) <= (at.line, at.col) && (at.line, at.col) <= (r.end.line, r.end.col)
        };
        items
            .iter()
            .filter(|i| holds(&i.range))
            .find_map(|i| enclosing_class(&i.children, at).or((i.kind == SymbolKind::Class).then_some(i)))
    }

    pub(super) fn item(class: &ClassInheritance) -> HierarchyItem {
        let start = Pos { line: class.line, col: class.col };
        let end = Pos { line: class.line, col: class.col + class.name.encode_utf16().count() as u32 };
        HierarchyItem {
            name: class.name.clone(),
            kind: SymbolKind::Class,
            detail: None,
            path: class.path.clone(),
            uri: None,
            range: Range { start, end },
            selection_range: Range { start, end },
            from_ranges: Vec::new(),
            from_path: None,
        }
    }

    fn place(c: &ClassInheritance) -> (PathBuf, u32, u32) {
        (c.path.to_path_buf(), c.line, c.col)
    }

    /// What each name of the file's `from` imports is bound to: the module and the name declared there. A base
    /// written through a plain `import a.b` keeps its qualifier, which the inheritance graph does not store.
    pub(super) fn import_bindings(text: &str) -> HashMap<String, (String, String)> {
        let word = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
        let code = |line: &str| line.split('#').next().unwrap_or_default().to_owned();
        let mut out = HashMap::new();
        let mut lines = text.lines();
        while let Some(line) = lines.next() {
            let line = code(line);
            let Some((module, names)) = line.trim_start().strip_prefix("from ").and_then(|r| r.split_once(" import"))
            else {
                continue;
            };
            let mut names = names.trim().to_owned();
            if let Some(first) = names.strip_prefix('(') {
                names = first.to_owned();
                while !names.contains(')') {
                    let Some(next) = lines.next() else { break };
                    names.push(' ');
                    names.push_str(&code(next));
                }
                names.truncate(names.find(')').unwrap_or(names.len()));
            }
            for part in names.split(',') {
                let mut words = part.split_whitespace();
                let Some(declared) = words.next().filter(|n| word(n)) else { continue };
                let local = match (words.next(), words.next()) {
                    (Some("as"), Some(alias)) if word(alias) => alias,
                    (None, _) => declared,
                    _ => continue,
                };
                out.insert(local.to_owned(), (module.trim().to_owned(), declared.to_owned()));
            }
        }
        out
    }

    /// The class `name` stands for in the file `from`: declared there, or imported from the project, an installed
    /// package or the standard library, through at most `HOPS` files that only pass it on.
    async fn declared(host: &Host, w: &str, name: &str, from: &Path) -> Option<ClassInheritance> {
        const HOPS: usize = 6;
        let (mut name, mut from) = (name.to_owned(), from.to_path_buf());
        for _ in 0..=HOPS {
            let here = nav::nav_python_file_classes(host, w, from.clone().into()).await.ok()?;
            if let Some(found) = here.into_iter().find(|c| c.name == name) {
                return Some(found);
            }
            let text = ide_host::ops::fs::fs_read_text(host, w, from.clone()).await.ok()?;
            let (module, declared) = import_bindings(&text).remove(&name)?;
            // `from . import X` names the package itself.
            let own = module.chars().all(|c| c == '.');
            let module = if own { format!("{module}__init__") } else { module };
            let file = nav::nav_python_library_module(host, w, module, from.clone().into()).await.ok()??;
            if *file == *from {
                return None;
            }
            (name, from) = (declared, file.to_path_buf());
        }
        None
    }

    /// Every ancestor of `class`, following the bases the project does not declare into the installed packages and
    /// the standard library.
    async fn ancestors(
        host: &Host,
        w: &str,
        classes: &[ClassInheritance],
        class: &ClassInheritance,
    ) -> Vec<ClassInheritance> {
        const DEPTH: usize = 12;
        let own: HashSet<&str> = classes.iter().map(|c| c.name.as_str()).collect();
        let in_project: HashSet<&Path> = classes.iter().map(|c| &*c.path).collect();
        let mut out = related(classes, class, HierarchyDirection::Incoming);
        let mut seen: HashSet<_> = out.iter().chain([class]).map(place).collect();
        let mut level: Vec<ClassInheritance> = [class.clone()].into_iter().chain(out.iter().cloned()).collect();
        for _ in 0..DEPTH {
            let mut next = Vec::new();
            for c in &level {
                for base in &c.bases {
                    if in_project.contains(&*c.path) && own.contains(base.as_str()) {
                        continue;
                    }
                    let Some(found) = declared(host, w, base, &c.path).await else { continue };
                    if seen.insert(place(&found)) {
                        next.push(found);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            out.extend(next.iter().cloned());
            level = next;
        }
        out
    }

    /// The class at `at` of the library file `path` with its direct subclasses in the project and the installed
    /// packages; none when no class is declared there.
    async fn library_subtypes(
        host: &Host,
        w: &str,
        classes: &[ClassInheritance],
        path: &Path,
        at: Pos,
    ) -> IdeResult<Option<(ClassInheritance, Vec<ClassInheritance>)>> {
        let found = nav::nav_python_library_classes(host, w, path.to_path_buf().into(), at, RequestId::next()).await?;
        let Some(class) = found.iter().find(|c| &*c.path == path && c.line == at.line).cloned() else {
            return Ok(None);
        };
        let mut seen: HashSet<_> = HashSet::from([place(&class)]);
        let mut out = Vec::new();
        for c in classes.iter().chain(&found).filter(|c| c.bases.contains(&class.name)) {
            if seen.insert(place(c))
                && declared(host, w, &class.name, &c.path).await.is_some_and(|base| place(&base) == place(&class))
            {
                out.push(c.clone());
            }
        }
        Ok(Some((class, out)))
    }

    /// The declarations a base name written in `class` stands for: the one in its own file, else every one.
    fn resolve<'a>(
        by_name: &HashMap<&str, Vec<&'a ClassInheritance>>,
        class: &ClassInheritance,
        base: &str,
    ) -> Vec<&'a ClassInheritance> {
        let named = by_name.get(base).map_or(&[][..], Vec::as_slice);
        match named.iter().find(|c| c.path == class.path) {
            Some(local) => vec![*local],
            None => named.to_vec(),
        }
    }

    /// Supertypes are the whole chain, nearest first; subtypes only the direct ones, each node expanding lazily.
    pub(super) fn related(
        classes: &[ClassInheritance],
        class: &ClassInheritance,
        direction: HierarchyDirection,
    ) -> Vec<ClassInheritance> {
        let mut by_name: HashMap<&str, Vec<&ClassInheritance>> = HashMap::new();
        for c in classes {
            by_name.entry(c.name.as_str()).or_default().push(c);
        }
        match direction {
            HierarchyDirection::Incoming => {
                let mut seen = HashSet::from([place(class)]);
                let (mut out, mut level) = (Vec::new(), vec![class]);
                while !level.is_empty() {
                    let mut next = Vec::new();
                    for c in level {
                        for base in &c.bases {
                            for found in resolve(&by_name, c, base) {
                                if seen.insert(place(found)) {
                                    out.push(found.clone());
                                    next.push(found);
                                }
                            }
                        }
                    }
                    level = next;
                }
                out
            }
            HierarchyDirection::Outgoing => classes
                .iter()
                .filter(|c| place(c) != place(class))
                .filter(|c| {
                    c.bases
                        .iter()
                        .any(|b| *b == class.name && resolve(&by_name, c, b).iter().any(|r| place(r) == place(class)))
                })
                .cloned()
                .collect(),
        }
    }

    pub(super) async fn query(
        host: &Host,
        w: &str,
        doc: DocId,
        path: &Path,
        at: Pos,
        direction: HierarchyDirection,
    ) -> IdeResult<(Option<HierarchyItem>, Vec<HierarchyItem>)> {
        let outline = docs::doc_outline(host, w, doc).await?;
        let Some(decl) = enclosing_class(&outline, at) else { return Ok((None, Vec::new())) };
        let at = decl.selection_range.start;
        let classes = nav::nav_inheritance(host, w).await?;
        let own = classes.iter().find(|c| &*c.path == path && c.line == at.line && c.name == decl.name).cloned();
        let (class, graph) = match (own, direction) {
            (Some(class), HierarchyDirection::Outgoing) => {
                let found = related(&classes, &class, direction);
                (class, found)
            }
            (Some(class), HierarchyDirection::Incoming) => {
                let found = ancestors(host, w, &classes, &class).await;
                (class, found)
            }
            // A class of an installed package or the standard library, which the project's graph does not hold.
            (None, HierarchyDirection::Outgoing) => match library_subtypes(host, w, &classes, path, at).await? {
                Some(found) => found,
                None => return Ok((None, Vec::new())),
            },
            (None, HierarchyDirection::Incoming) => {
                let declared = nav::nav_python_file_classes(host, w, path.to_path_buf().into()).await?;
                let Some(class) = declared.into_iter().find(|c| c.line == at.line) else {
                    return Ok((None, Vec::new()));
                };
                let found = ancestors(host, w, &classes, &class).await;
                (class, found)
            }
        };
        let mut items =
            lsp::lsp_type_hierarchy(host, w, ide_core::RequestId::next(), doc, at, direction).await.unwrap_or_default();
        let served: HashSet<_> = items.iter().map(key).collect();
        items.extend(graph.iter().map(item).filter(|i| !served.contains(&key(i))));
        Ok((Some(item(&class)), items))
    }
}

/// The level below `item`, asked through a document of its own file.
async fn level(
    host: Arc<Host>,
    w: Arc<str>,
    item: HierarchyItem,
    mode: Mode,
    direction: HierarchyDirection,
) -> IdeResult<Vec<HierarchyItem>> {
    if item.uri.is_some() {
        return Ok(Vec::new());
    }
    let opened = docs::doc_open(&host, &w, item.path.to_path_buf()).await?;
    let found = query(&host, &w, opened.id, &item.path, item.selection_range.start, mode, direction).await;
    docs::doc_close(&host, &w, opened.id).await.ok();
    Ok(found?.1)
}

impl HierarchyPanel {
    pub fn new(editors: Entity<EditorArea>, backend: Backend) -> Self {
        let options = crate::session::ui_load(&backend.dirs.data, OPTIONS_KEY).unwrap_or_default();
        Self {
            editors,
            backend,
            mode: Mode::Call,
            direction: HierarchyDirection::Incoming,
            nodes: Vec::new(),
            selected: None,
            generation: 0,
            next_id: 0,
            loading: false,
            view: None,
            method: None,
            options,
            scope: String::new(),
            scope_menu: None,
            expanding: None,
        }
    }

    /// The project is open: its scope.
    pub fn project_opened(&mut self, root: &Path, cx: &mut Context<Self>) {
        let all: BTreeMap<String, String> =
            crate::session::ui_load(&self.backend.dirs.data, SCOPE_KEY).unwrap_or_default();
        self.scope = all.get(&root.display().to_string()).cloned().unwrap_or_default();
        cx.notify();
    }

    pub fn scope(&self) -> &str {
        &self.scope
    }

    /// Shows only the symbols in the files of `scope` (its name; empty for all). Kept per project.
    pub fn set_scope(&mut self, scope: String, cx: &mut Context<Self>) {
        self.scope = scope;
        if let Ok(project) = self.backend.host.project(&self.backend.window) {
            let data = &self.backend.dirs.data;
            let mut all: BTreeMap<String, String> = crate::session::ui_load(data, SCOPE_KEY).unwrap_or_default();
            let root = project.root.display().to_string();
            if self.scope.is_empty() {
                all.remove(&root);
            } else {
                all.insert(root, self.scope.clone());
            }
            crate::session::ui_store(data, SCOPE_KEY, &all);
        }
        cx.notify();
    }

    /// The scopes to choose from: the built-in ones, then those of Settings \u{203a} Scopes.
    fn scopes(&self) -> Vec<(String, String, bool)> {
        let mut out: Vec<_> = SCOPES.iter().map(|(name, label)| (name.to_string(), label.to_string(), false)).collect();
        for s in self.backend.effective().scopes {
            if s.name != "Non-Project Files" && !out.iter().any(|(name, ..)| *name == s.name) {
                out.push((s.name.clone(), s.name, true));
            }
        }
        out
    }

    /// The scope in use; one that was removed from the settings shows everything.
    fn active_scope(&self) -> (String, String, bool) {
        let scopes = self.scopes();
        scopes.iter().find(|(name, ..)| *name == self.scope).unwrap_or(&scopes[0]).clone()
    }

    pub fn sorted(&self) -> bool {
        self.options.sort_alphabetically
    }

    /// Orders every level by name instead of the language server's order.
    pub fn set_sorted(&mut self, on: bool, cx: &mut Context<Self>) {
        self.options.sort_alphabetically = on;
        crate::session::ui_store(&self.backend.dirs.data, OPTIONS_KEY, &self.options);
        cx.notify();
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The visible rows: the names.
    pub fn rows(&self, cx: &mut App) -> Vec<String> {
        self.visible(cx).into_iter().map(|i| self.nodes[i].item.name.clone()).collect()
    }

    /// The visible rows of a method hierarchy: the name and what it says about the method.
    pub fn marks(&self, cx: &mut App) -> Vec<(String, Option<String>)> {
        self.visible(cx).into_iter().map(|i| (self.nodes[i].item.name.clone(), self.presence(i))).collect()
    }

    /// The nodes right below `parent`.
    fn children(&self, parent: usize) -> Vec<usize> {
        let depth = self.nodes[parent].depth;
        (parent + 1..self.nodes.len())
            .take_while(|i| self.nodes[*i].depth > depth)
            .filter(|i| self.nodes[*i].depth == depth + 1)
            .collect()
    }

    fn visible(&self, cx: &mut App) -> Vec<usize> {
        if self.nodes.is_empty() {
            return Vec::new();
        }
        let (scope, ..) = self.active_scope();
        let resolver = crate::filecolor::resolver(&self.backend, cx);
        let own = self.nodes[0].item.path.to_path_buf();
        let shown = |path: &Path| match scope.as_str() {
            "" => true,
            CURRENT_FILE => path == own,
            name => resolver.in_scope(name, path),
        };
        let mut out = Vec::new();
        let mut todo = vec![0];
        while let Some(i) = todo.pop() {
            out.push(i);
            if !self.nodes[i].open {
                continue;
            }
            let mut below = self.children(i);
            below.retain(|c| shown(&self.nodes[*c].item.path));
            if self.options.sort_alphabetically {
                let compare = ide_vfs::natural_cmp;
                below.sort_by(|a, b| {
                    let (a, b) = (&self.nodes[*a].item, &self.nodes[*b].item);
                    let detail = |i: &HierarchyItem| i.detail.clone().unwrap_or_default();
                    compare(&a.name, &b.name)
                        .then_with(|| compare(&detail(a), &detail(b)))
                        .then_with(|| a.path.cmp(&b.path))
                });
            }
            todo.extend(below.into_iter().rev());
        }
        out
    }

    /// What a class of a method hierarchy has to do with the method: a subtype without its own inherits it, a supertype
    /// without one lacks it.
    fn presence(&self, i: usize) -> Option<String> {
        let name = self.method.as_ref().filter(|_| self.mode == Mode::Method)?;
        let template = match (self.nodes[i].defines?, self.direction) {
            (true, _) => "defines {method}",
            (false, HierarchyDirection::Outgoing) => "inherits {method}",
            (false, HierarchyDirection::Incoming) => "doesn't declare {method}",
        };
        Some(crate::locale::message(template, "method", name))
    }

    /// Reads which of the classes `ids` declare the method.
    fn mark(&mut self, parent: usize, cx: &mut Context<Self>) {
        let Some(wanted) = self.method.clone().filter(|_| self.mode == Mode::Method) else { return };
        let items = self.children(parent).into_iter().map(|i| &self.nodes[i]);
        let items: Vec<_> = items.filter(|n| !n.recursion).map(|n| (n.id, n.item.clone())).collect();
        if items.is_empty() {
            return;
        }
        let generation = self.generation;
        let task = self.backend.call_trusted(cx, move |host, w| method::mark(host, w, items, wanted));
        cx.spawn(async move |this, cx| {
            let Ok(marks) = task.await else { return };
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                for (id, defines) in marks {
                    if let Some(n) = this.nodes.iter_mut().find(|n| n.id == id) {
                        n.defines = defines;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn node(&mut self, item: HierarchyItem, depth: usize, recursion: bool) -> Node {
        self.next_id += 1;
        Node { id: self.next_id, item, depth, load: Load::Idle, open: false, recursion, defines: None }
    }

    /// Ctrl+H / Ctrl+Alt+H: the hierarchy of the symbol at the caret of `view` replaces the one shown.
    pub fn show(&mut self, mode: Mode, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        self.direction = if self.mode == mode && !self.nodes.is_empty() {
            self.direction
        } else if mode == Mode::Call {
            HierarchyDirection::Incoming
        } else {
            HierarchyDirection::Outgoing
        };
        self.mode = mode;
        self.view = Some(view.downgrade());
        self.reload(view, window, cx);
    }

    fn reload(&mut self, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.expanding = None;
        self.nodes.clear();
        self.selected = None;
        self.loading = true;
        let (mode, direction) = (self.mode, self.direction);
        let panel = cx.entity();
        let path = view.read(cx).path.clone();
        cx.notify();
        view.update(cx, |v, cx| {
            v.ask(
                move |host, w, _, doc, at| async move {
                    if mode != Mode::Method {
                        return Ok((query(&host, &w, doc, &path, at, mode, direction).await?, None));
                    }
                    let outline = docs::doc_outline(&host, &w, doc).await?;
                    let around = method::at(&outline, at);
                    if !around.is_some_and(|(_, found)| method::names(found, at))
                        && let Some(called) = method::called(&host, &w, doc, at, direction).await
                    {
                        return Ok(called);
                    }
                    let Some((owner, found)) = around else { return Ok(((None, Vec::new()), None)) };
                    let at = owner.selection_range.start;
                    Ok((query(&host, &w, doc, &path, at, mode, direction).await?, Some(method::signature(found))))
                },
                move |_, ((root, items), method), _, cx| {
                    panel.update(cx, |p, cx| p.loaded(generation, root, items, method, cx))
                },
                window,
                cx,
            )
        });
    }

    fn loaded(
        &mut self,
        generation: u64,
        root: Option<HierarchyItem>,
        items: Vec<HierarchyItem>,
        method: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.loading = false;
        self.method = method;
        let Some(root) = root else {
            self.nodes.clear();
            cx.notify();
            return;
        };
        let mut root = self.node(root, 0, false);
        root.open = true;
        root.load = Load::Done(items.len());
        root.defines = self.method.is_some().then_some(true);
        self.nodes.push(root);
        self.insert_children(0, items);
        self.mark(0, cx);
        cx.notify();
    }

    fn insert_children(&mut self, parent: usize, items: Vec<HierarchyItem>) {
        let depth = self.nodes[parent].depth + 1;
        let mut ancestors = vec![key(&self.nodes[parent].item)];
        let mut d = self.nodes[parent].depth;
        for n in self.nodes[..parent].iter().rev() {
            if n.depth < d {
                ancestors.push(key(&n.item));
                d = n.depth;
            }
        }
        let children: Vec<Node> = items
            .into_iter()
            .map(|item| {
                let recursion = ancestors.contains(&key(&item));
                self.node(item, depth, recursion)
            })
            .collect();
        self.nodes[parent].load = Load::Done(children.len());
        self.nodes.splice(parent + 1..parent + 1, children);
    }

    fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(n) = self.nodes.get_mut(i) else { return };
        if n.recursion {
            return;
        }
        n.open = !n.open;
        if n.open && n.load == Load::Idle {
            self.load(i, cx).detach();
        }
        cx.notify();
    }

    /// Loads the level below node `i`.
    fn load(&mut self, i: usize, cx: &mut Context<Self>) -> Task<()> {
        let n = &mut self.nodes[i];
        n.load = Load::Loading;
        let (id, item, generation) = (n.id, n.item.clone(), self.generation);
        let task = self.backend_call(item, self.mode, self.direction, cx);
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if let Some(i) = this.nodes.iter().position(|n| n.id == id) {
                    match found {
                        Ok(items) => {
                            this.insert_children(i, items);
                            this.mark(i, cx);
                        }
                        Err(_) => this.nodes[i].load = Load::Failed,
                    }
                }
                cx.notify();
            })
            .ok();
        })
    }

    /// Opens every level, loading the ones not asked for yet, the nearest to the root first.
    pub fn expand_all(&mut self, cx: &mut Context<Self>) {
        if self.expanding.is_some() || self.nodes.is_empty() {
            return;
        }
        for n in &mut self.nodes {
            n.open |= !n.recursion && matches!(n.load, Load::Done(1..));
        }
        self.expanding = Some(cx.spawn(async move |this, cx| {
            for _ in 0..MAX_EXPAND_LOADS / EXPAND_AT_ONCE {
                let Ok(loads) = this.update(cx, |this, cx| {
                    let mut idle = this.visible(cx);
                    idle.retain(|i| !this.nodes[*i].recursion && this.nodes[*i].load == Load::Idle);
                    idle.sort_by_key(|i| this.nodes[*i].depth);
                    idle.truncate(EXPAND_AT_ONCE);
                    let loads: Vec<_> = idle
                        .into_iter()
                        .map(|i| {
                            this.nodes[i].open = true;
                            this.load(i, cx)
                        })
                        .collect();
                    cx.notify();
                    loads
                }) else {
                    return;
                };
                if loads.is_empty() {
                    break;
                }
                for load in loads {
                    load.await;
                }
            }
            this.update(cx, |this, cx| {
                this.expanding = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Closes every level; the root stays.
    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.expanding = None;
        for n in &mut self.nodes {
            n.open = false;
        }
        cx.notify();
    }

    fn backend_call(
        &self,
        item: HierarchyItem,
        mode: Mode,
        direction: HierarchyDirection,
        cx: &App,
    ) -> Task<IdeResult<Vec<HierarchyItem>>> {
        self.backend.call_trusted(cx, move |host, w| level(host, w, item, mode, direction))
    }

    fn set_direction(&mut self, direction: HierarchyDirection, window: &mut Window, cx: &mut Context<Self>) {
        if self.direction == direction {
            return;
        }
        self.direction = direction;
        self.refresh(window, cx);
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.view.as_ref().and_then(|v| v.upgrade()) {
            self.reload(&view, window, cx);
        }
    }

    fn open_node(&self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(n) = self.nodes.get(i) else { return };
        let (path, at) = (n.item.path.to_path_buf(), target(self.mode, self.direction, &n.item));
        self.editors.update(cx, |e, cx| e.open(path, Some(at), window, cx));
    }

    /// `none_left`: the root's level has nodes, but none in the scope.
    fn row(&self, i: usize, none_left: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let n = &self.nodes[i];
        let id = n.id;
        let selected = self.selected == Some(id);
        let calls = n.item.from_ranges.len();
        let file = n
            .item
            .path
            .to_path_buf()
            .file_name()
            .map(|f| format!("{}:{}", f.to_string_lossy(), n.item.selection_range.start.line + 1))
            .unwrap_or_default();
        let expandable = !matches!(n.load, Load::Done(0)) && !n.recursion;
        let name = n.item.name.clone();
        let note = match n.load {
            Load::Done(0) if i == 0 => Some(none_found(self.mode, self.direction).to_owned()),
            Load::Failed => Some("failed to load".to_owned()),
            _ if n.recursion => Some("recursive".to_owned()),
            _ if i == 0 && none_left => {
                let (_, label, custom) = self.active_scope();
                let label = if custom { label } else { crate::locale::text(&label).to_string() };
                Some(crate::locale::message("\u{2014} none in {scope}", "scope", &label))
            }
            _ if calls > 1 => Some(format!("({calls} calls)")),
            _ => None,
        };
        div()
            .id(("hierarchy-row", i))
            .debug_selector(move || format!("hierarchy-row-{name}"))
            .w_full()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * n.depth as f32))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .child(
                div()
                    .id(("hierarchy-fold", i))
                    .debug_selector({
                        let name = n.item.name.clone();
                        move || format!("hierarchy-fold-{name}")
                    })
                    .size(px(14.))
                    .flex_none()
                    .when(expandable, |d| {
                        d.child(icons::icon_tinted(
                            if n.open { "chevron-down" } else { "chevron-right" },
                            px(12.),
                            Some(p.fg_muted),
                            cx,
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle(i, cx);
                            cx.stop_propagation();
                        }))
                    }),
            )
            .child(icons::icon(symbol_icon(n.item.kind), metrics::ICON, cx))
            .child(div().flex_none().child(n.item.name.clone()))
            .children(self.presence(i).map(|t| div().flex_none().text_color(p.fg_muted).child(t)))
            .children(note.map(|t| div().flex_none().text_color(p.fg_muted).child(t)))
            .children(n.item.detail.clone().map(|d| div().truncate().text_color(p.fg_muted).child(d)))
            .child(div().flex_none().text_color(p.fg_muted).text_size(metrics::fs_small()).child(file))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = Some(id);
                this.open_node(i, window, cx);
            }))
            .into_any_element()
    }
}

impl HierarchyPanel {
    fn scope_menu(&self, at: Point<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        use crate::ctxpop::Row;
        let scopes = self.scopes();
        let (current, ..) = self.active_scope();
        let mut rows = Vec::new();
        for (i, (name, label, custom)) in scopes.iter().enumerate() {
            if i == SCOPES.len() {
                rows.push(Row::Sep);
            }
            let row = if *custom { Row::data(i, label.clone()) } else { Row::item(i, label.clone()) };
            rows.push(row.active(*name == current));
        }
        let (pick, close) = (cx.entity(), cx.entity());
        crate::ctxpop::menu(
            "hierarchy-scopes",
            at,
            &rows,
            move |i| {
                let (pick, scope) = (pick.clone(), scopes[i].0.clone());
                Box::new(move |_, _, cx| {
                    pick.update(cx, |this, cx| {
                        this.scope_menu = None;
                        this.set_scope(scope.clone(), cx)
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.scope_menu = None;
                    cx.notify()
                })
            },
            cx,
        )
        .into_any_element()
    }
}

impl Render for HierarchyPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        if self.nodes.is_empty() {
            let text = if self.loading {
                "Loading\u{2026}"
            } else if self.mode == Mode::Method && self.view.is_some() {
                "No method at the caret to show the method hierarchy of"
            } else {
                "Use Call Hierarchy (\u{2303}\u{2325}H), Type Hierarchy (\u{2303}H) or Method Hierarchy (\u{2303}\u{21e7}H) on a symbol to see its hierarchy here"
            };
            let text = crate::locale::text(text);
            return div().id("hierarchy-empty").p(px(12.)).text_color(p.fg_muted).child(text).into_any_element();
        }
        let button = |id: &'static str, icon: &'static str, tip: &'static str, on: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(on, |d| d.bg(p.selected))
                .hover(|d| d.bg(p.hover))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip.to_owned()))
        };
        let (mode, direction) = (self.mode, self.direction);
        let (up, down) = match mode {
            Mode::Call => ("Callers Hierarchy", "Callees Hierarchy"),
            _ => ("Supertypes Hierarchy", "Subtypes Hierarchy"),
        };
        let (_, label, custom) = self.active_scope();
        let root = &self.nodes[0].item.name;
        let name = self.method.as_ref().map_or(root.clone(), |m| format!("{root}.{}", method::base_name(m)));
        let toolbar = div()
            .h(px(28.))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .px(px(8.))
            .child(button("hierarchy-up", "arrow-up", up, direction == HierarchyDirection::Incoming).on_click(
                cx.listener(|this, _, window, cx| this.set_direction(HierarchyDirection::Incoming, window, cx)),
            ))
            .child(button("hierarchy-down", "arrow-down", down, direction == HierarchyDirection::Outgoing).on_click(
                cx.listener(|this, _, window, cx| this.set_direction(HierarchyDirection::Outgoing, window, cx)),
            ))
            .child(
                button(
                    "hierarchy-sort",
                    "sort-alphabetically",
                    "Sort Alphabetically",
                    self.options.sort_alphabetically,
                )
                .on_click(cx.listener(|this, _, _, cx| this.set_sorted(!this.options.sort_alphabetically, cx))),
            )
            .child(
                button("hierarchy-refresh", "refresh", "Refresh", false)
                    .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
            )
            .child(
                button("hierarchy-expand", "expand-all", "Expand All", false)
                    .on_click(cx.listener(|this, _, _, cx| this.expand_all(cx))),
            )
            .child(
                button("hierarchy-collapse", "collapse-all", "Collapse All", false)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .pl(px(8.))
                    .text_color(p.fg_muted)
                    .child(title(mode, direction, &name)),
            )
            .child(
                div()
                    .id("hierarchy-scope")
                    .debug_selector(|| "hierarchy-scope".into())
                    .flex_none()
                    .max_w(px(160.))
                    .h(px(22.))
                    .px(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .text_size(metrics::fs_small())
                    .child(div().truncate().child(if custom {
                        SharedString::from(label)
                    } else {
                        crate::locale::text(&label)
                    }))
                    .child(icons::icon_tinted("chevron-down", px(12.), Some(p.fg_muted), cx))
                    .tooltip(theme::tooltip("Scope"))
                    .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                        this.scope_menu = Some(e.position());
                        cx.notify();
                    })),
            );
        let menu = self.scope_menu.map(|at| self.scope_menu(at, cx));
        let visible = self.visible(cx);
        let none_left = visible.len() == 1 && self.nodes[0].open && self.nodes.len() > 1;
        let rows: Vec<AnyElement> = visible.into_iter().map(|i| self.row(i, none_left, cx)).collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(toolbar)
            .child(div().id("hierarchy-list").flex_1().min_h_0().overflow_y_scroll().px(px(4.)).children(rows))
            .children(menu)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn titles_follow_mode_and_direction() {
        assert_eq!(title(Mode::Call, HierarchyDirection::Incoming, "main"), "Callers of main");
        assert_eq!(title(Mode::Type, HierarchyDirection::Outgoing, "Base"), "Subtypes of Base");
    }

    #[test]
    fn a_class_defines_inherits_or_may_override_a_method() {
        use ide_core::Range;
        let item = |name: &str, detail: Option<&str>, kind, line, children: Vec<OutlineItem>| {
            let end = children.last().map_or(line, |c: &OutlineItem| c.range.end.line + 1);
            OutlineItem {
                name: name.into(),
                detail: detail.map(Into::into),
                kind,
                range: Range::new(Pos::new(line, 0), Pos::new(end, 9)),
                selection_range: Range::new(Pos::new(line, 0), Pos::new(line, 1)),
                children,
                visibility: None,
                implements: None,
                self_type: None,
            }
        };
        let m = |name: &str, detail, line| item(name, detail, SymbolKind::Method, line, vec![]);
        let outline = [
            item("Dog", None, SymbolKind::Class, 0, vec![m("eat(String, int) : void", None, 1), m("run()", None, 2)]),
            item("Cat", None, SymbolKind::Class, 5, vec![m("eat", Some("(final String s, int n): void"), 6)]),
            item("Cow", None, SymbolKind::Class, 9, vec![m("eat(T, int)", None, 10)]),
            item("Owl", None, SymbolKind::Class, 13, vec![m("eat(int)", None, 14)]),
        ];
        let (owner, found) = method::at(&outline, Pos::new(1, 4)).unwrap();
        assert_eq!((owner.name.as_str(), method::signature(found).as_str()), ("Dog", "eat(String, int)"));
        assert!(method::at(&outline, Pos::new(0, 0)).is_none(), "the class line is in no method");
        let defines = |line| method::defines(&outline, Pos::new(line, 0), "eat(String, int)");
        assert_eq!(defines(5), Some(true), "the parameters in the detail, with their names");
        assert_eq!(defines(9), None, "a generic parameter: only the server knows");
        assert_eq!(defines(13), Some(false), "an overload is not an override");
    }

    #[test]
    fn a_python_base_name_prefers_the_class_of_its_own_file() {
        use ide_host::ops::nav::ClassInheritance;
        let class = |path: &str, line, name: &str, bases: &[&str]| ClassInheritance {
            path: PathBuf::from(path).into(),
            line,
            col: 6,
            name: name.to_owned(),
            bases: bases.iter().map(|b| (*b).to_owned()).collect(),
        };
        let classes = [
            class("a.py", 0, "Base", &[]),
            class("b.py", 0, "Base", &[]),
            class("b.py", 3, "Child", &["Base"]),
            class("c.py", 0, "Other", &["Base"]),
        ];
        let names = |items: Vec<ClassInheritance>| {
            items.into_iter().map(|i| format!("{}:{}", i.path.display(), i.name)).collect::<Vec<_>>()
        };
        let up = |c: &ClassInheritance| names(python::related(&classes, c, HierarchyDirection::Incoming));
        assert_eq!(up(&classes[2]), ["b.py:Base"], "the own file's");
        assert_eq!(up(&classes[3]), ["a.py:Base", "b.py:Base"], "every one, unresolved");
        let down = |c: &ClassInheritance| names(python::related(&classes, c, HierarchyDirection::Outgoing));
        assert_eq!(down(&classes[0]), ["c.py:Other"]);
        assert_eq!(down(&classes[1]), ["b.py:Child", "c.py:Other"]);
    }

    #[test]
    fn from_imports_bind_names_to_their_modules() {
        let found = python::import_bindings(
            "import os\nfrom a.b import X as Y, Z  # W\nfrom . import (\n    One,  # first\n    Two as Three,\n)\nfrom c import *\n",
        );
        let of = |name: &str| found.get(name).map(|(m, n)| (m.as_str(), n.as_str()));
        assert_eq!(of("Y"), Some(("a.b", "X")));
        assert_eq!(of("Z"), Some(("a.b", "Z")));
        assert_eq!(of("One"), Some((".", "One")));
        assert_eq!(of("Three"), Some((".", "Two")));
        assert_eq!(found.len(), 4);
    }
}
