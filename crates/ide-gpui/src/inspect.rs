//! Code › Inspect Code (`features/analysis/inspect.ts`, `InspectionView.tsx`): the language servers' diagnostics over a
//! scope in the Inspection Results tool window, grouped by severity, inspection and file. A double-click or Enter opens a
//! problem, ⌥⏎ shows its quick fixes in the editor, and Apply Fix uses the quick fix of every problem under the selected
//! row (one problem, a file or a whole inspection). Run Inspection by Name keeps one inspection; Code Cleanup
//! (`cleanup.ts`) applies the fix-all and organize imports of the file in front as one edit.

use crate::backend::Backend;
use crate::editor::EditorArea;
use crate::lsp::Intel;
use crate::prompt::Level;
use crate::quick::{Item, ItemRun};
use crate::theme::{self, metrics};
use crate::workspace::{ToolId, Workspace};
use futures::StreamExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{Diagnostic, IdeError, IdeResult, Pos, Range, RequestId, Severity, TextEdit};
use ide_host::Host;
use ide_host::ops::{self, Channel, analysis::InspectEvent, analysis::InspectSummary};
use ide_lsp::types::CodeAction;
use ide_search::SearchScope;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

actions!(
    inspect,
    [InspectCode, InspectCurrentFile, RunInspectionByName, CodeCleanup, InspectionQuickFixes, ConfigureCurrentFile]
);

/// Results arriving from a run show in one batch per this long.
const FLUSH_AFTER: Duration = Duration::from_millis(150);
/// Rows drawn; the rest is counted in the status line.
const MAX_ROWS: usize = 1000;
/// Build files that make their folder a module for the Module scope.
const MODULE_MARKERS: [&str; 6] =
    ["build.gradle.kts", "build.gradle", "pom.xml", "Cargo.toml", "package.json", "go.mod"];

/// What Inspect Code runs over.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Project,
    /// The folder of a module (its build file's folder).
    Module(PathBuf),
    File(PathBuf),
    /// The files Git lists as changed, without the deleted ones.
    Uncommitted,
}

fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

impl Scope {
    pub fn label(&self, root: Option<&Path>) -> String {
        match self {
            Scope::Project => format!("Project '{}'", root.map(name_of).unwrap_or_default()),
            Scope::Module(dir) => format!("Module '{}'", name_of(dir)),
            Scope::File(file) => format!("File '{}'", name_of(file)),
            Scope::Uncommitted => "Uncommitted Files".to_owned(),
        }
    }
}

/// The folder of the build file nearest to `path` inside `root` (a Gradle or Maven module, a crate, a package), or
/// `root` when there is none below it.
pub fn module_of(path: &Path, root: &Path) -> PathBuf {
    let mut dir = if path.is_dir() { Some(path) } else { path.parent() };
    while let Some(d) = dir.filter(|d| d.starts_with(root) && *d != root) {
        if MODULE_MARKERS.iter().any(|m| d.join(m).is_file()) {
            return d.to_path_buf();
        }
        dir = d.parent();
    }
    root.to_path_buf()
}

/// The scopes the Inspect Code chooser offers for the file in front: project, its module, the file, uncommitted files.
pub fn scope_choices(root: &Path, active: Option<&Path>, in_repo: bool) -> Vec<Scope> {
    let mut out = vec![Scope::Project];
    if let Some(file) = active.filter(|f| f.starts_with(root)) {
        let module = module_of(file, root);
        if module != root {
            out.push(Scope::Module(module));
        }
        out.push(Scope::File(file.to_path_buf()));
    }
    if in_repo {
        out.push(Scope::Uncommitted);
    }
    out
}

/// Hints count as weak warnings, as the web groups them.
fn level(severity: Severity) -> Severity {
    if severity == Severity::Hint { Severity::Info } else { severity }
}

pub fn severity_label(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "Error",
        Severity::Warning => "Warning",
        Severity::Info | Severity::Hint => "Weak Warning",
    }
}

/// The inspection a problem belongs to: `source(code)` (`kotlin(UNUSED_VARIABLE)`), or the source alone.
pub fn kind_of(d: &Diagnostic) -> String {
    let source = d.source.as_deref().or(d.server.as_deref()).unwrap_or("Language server");
    match &d.code {
        Some(code) => format!("{source}({code})"),
        None => source.to_owned(),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub path: PathBuf,
    pub rel: String,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileGroup {
    pub path: PathBuf,
    pub rel: String,
    pub problems: Vec<Diagnostic>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct KindGroup {
    pub kind: String,
    pub count: usize,
    pub files: Vec<FileGroup>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SeverityGroup {
    pub severity: Severity,
    pub count: usize,
    pub kinds: Vec<KindGroup>,
}

/// Groups the problems by severity (errors first), then inspection (the most problems first), then file (by path),
/// each file's problems in line order. `only` keeps one inspection.
pub fn group<'a>(files: impl IntoIterator<Item = &'a Found>, only: Option<&str>) -> Vec<SeverityGroup> {
    let mut tree: BTreeMap<u8, BTreeMap<String, BTreeMap<String, FileGroup>>> = BTreeMap::new();
    for f in files {
        for d in &f.diagnostics {
            let kind = kind_of(d);
            if only.is_some_and(|o| o != kind) {
                continue;
            }
            let rank = level(d.severity) as u8;
            let group = tree
                .entry(rank)
                .or_default()
                .entry(kind)
                .or_default()
                .entry(f.rel.clone())
                .or_insert_with(|| FileGroup { path: f.path.clone(), rel: f.rel.clone(), problems: Vec::new() });
            group.problems.push(d.clone());
        }
    }
    tree.into_iter()
        .map(|(rank, kinds)| {
            let mut kinds: Vec<KindGroup> = kinds
                .into_iter()
                .map(|(kind, files)| {
                    let mut files: Vec<FileGroup> = files.into_values().collect();
                    for f in &mut files {
                        f.problems.sort_by_key(|d| (d.range.start, d.range.end));
                    }
                    let count = files.iter().map(|f| f.problems.len()).sum();
                    KindGroup { kind, count, files }
                })
                .collect();
            kinds.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.kind.cmp(&b.kind)));
            let severity = [Severity::Error, Severity::Warning, Severity::Info][rank.min(2) as usize];
            SeverityGroup { severity, count: kinds.iter().map(|k| k.count).sum(), kinds }
        })
        .collect()
}

/// A row of the results tree.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Node {
    Severity(Severity),
    Kind(Severity, String),
    File(Severity, String, PathBuf),
    Problem(Severity, String, PathBuf, Pos, String),
}

impl Node {
    fn depth(&self) -> usize {
        match self {
            Node::Severity(_) => 0,
            Node::Kind(..) => 1,
            Node::File(..) => 2,
            Node::Problem(..) => 3,
        }
    }
}

/// The rows the tree shows: everything under a collapsed row is left out.
pub fn rows(groups: &[SeverityGroup], collapsed: &HashSet<Node>) -> Vec<Node> {
    let mut out = Vec::new();
    for s in groups {
        let node = Node::Severity(s.severity);
        let open = !collapsed.contains(&node);
        out.push(node);
        if !open {
            continue;
        }
        for k in &s.kinds {
            let node = Node::Kind(s.severity, k.kind.clone());
            let open = !collapsed.contains(&node);
            out.push(node);
            if !open {
                continue;
            }
            for f in &k.files {
                let node = Node::File(s.severity, k.kind.clone(), f.path.clone());
                let open = !collapsed.contains(&node);
                out.push(node);
                if open {
                    out.extend(f.problems.iter().map(|d| {
                        Node::Problem(s.severity, k.kind.clone(), f.path.clone(), d.range.start, d.message.clone())
                    }));
                }
            }
        }
    }
    out
}

/// The problems under `node`, by file.
pub fn problems_under(groups: &[SeverityGroup], node: &Node) -> Vec<(PathBuf, Vec<Diagnostic>)> {
    let mut out: BTreeMap<PathBuf, Vec<Diagnostic>> = BTreeMap::new();
    for s in groups {
        for k in &s.kinds {
            for f in &k.files {
                for d in &f.problems {
                    let take = match node {
                        Node::Severity(sev) => *sev == s.severity,
                        Node::Kind(sev, kind) => *sev == s.severity && *kind == k.kind,
                        Node::File(sev, kind, path) => *sev == s.severity && *kind == k.kind && *path == f.path,
                        Node::Problem(sev, kind, path, at, message) => {
                            *sev == s.severity
                                && *kind == k.kind
                                && *path == f.path
                                && d.range.start == *at
                                && d.message == *message
                        }
                    };
                    if take {
                        out.entry(f.path.clone()).or_default().push(d.clone());
                    }
                }
            }
        }
    }
    out.into_iter().collect()
}

/// Whether a quick fix only hides the problem ("Ignore compiler problem(s)", "Add @SuppressWarnings", "Disable … for
/// this line"): Apply Fix never chooses one.
fn suppresses(title: &str) -> bool {
    let t = title.to_lowercase();
    t.starts_with("ignore ")
        || t.starts_with("suppress")
        || t.starts_with("disable ")
        || t.contains("@suppresswarnings")
}

/// The quick fix Apply Fix uses for `d`: one that names the problem and does not just suppress it, the server's
/// preferred one first, then one for this problem alone ("Remove unused import" before "Remove all unused imports"),
/// then in the server's order.
pub fn fix_for<'a>(actions: &'a [CodeAction], d: &Diagnostic) -> Option<&'a CodeAction> {
    let batch = |a: &CodeAction| a.title.to_lowercase().split_whitespace().any(|w| w == "all");
    let mut usable: Vec<&CodeAction> = actions
        .iter()
        .filter(|a| a.disabled_reason.is_none() && !suppresses(&a.title))
        .filter(|a| a.kind.as_deref().is_none_or(|k| k == "quickfix" || k.starts_with("quickfix.")))
        .filter(|a| a.diagnostics.iter().any(|x| x.range == d.range && x.message == d.message))
        .collect();
    usable.sort_by_key(|a| (!a.is_preferred, batch(a)));
    usable.first().copied()
}

/// The problem to fix next: the last current one still wanted. A single selected problem is only the one at its
/// range, never another with the same message; a fix that moved the others falls back to kind and message.
fn next_target<'a>(
    current: &'a [Diagnostic],
    left: &[(String, String, Range)],
    no_fix: &[(String, String, Pos)],
    single: bool,
) -> Option<&'a Diagnostic> {
    let named = |d: &&Diagnostic| {
        left.iter().any(|k| k.0 == kind_of(d) && k.1 == d.message)
            && !no_fix.contains(&(kind_of(d), d.message.clone(), d.range.start))
    };
    let exact: Vec<&Diagnostic> =
        current.iter().filter(named).filter(|d| left.iter().any(|k| k.2 == d.range)).collect();
    let pool: Vec<&Diagnostic> = if !exact.is_empty() {
        exact
    } else {
        let named: Vec<_> = current.iter().filter(named).collect();
        if single && named.len() > 1 { Vec::new() } else { named }
    };
    pool.into_iter().max_by_key(|d| (d.range.start, d.range.end))
}

/// Applies the quick fix of every problem in `files`. A fix can move the problems after it, so each step takes the
/// file's current problems and fixes the last one still wanted. A file no editor had open is saved and closed again.
/// Returns how many problems got a fix.
async fn fix_files(host: &Host, w: &str, files: Vec<(PathBuf, Vec<Diagnostic>)>) -> IdeResult<usize> {
    let project = host.project(w)?;
    let mut fixed = 0;
    for (path, wanted) in files {
        let was_open = project.documents.by_path(&path).is_some();
        let opened = std::time::Instant::now();
        let doc = ops::doc::doc_open(host, w, path.clone()).await?.id;
        let mut left: Vec<(String, String, Range)> =
            wanted.iter().map(|d| (kind_of(d), d.message.clone(), d.range)).collect();
        let single = wanted.len() == 1;
        let mut no_fix: Vec<(String, String, Pos)> = Vec::new();
        let mut since = (!was_open).then_some(opened);
        let mut result = Ok(());
        while !left.is_empty() {
            let options = ide_lsp::InspectOptions::default();
            let current = match project
                .lsp
                .document_diagnostics(doc, since, options, &ide_core::CancellationToken::new())
                .await
            {
                Ok(Some(current)) => current,
                Ok(None) => break,
                Err(e) => {
                    result = Err(e);
                    break;
                }
            };
            let Some(d) = next_target(&current, &left, &no_fix, single).cloned() else { break };
            let at = left
                .iter()
                .position(|k| k.0 == kind_of(&d) && k.1 == d.message && k.2 == d.range)
                .or_else(|| left.iter().position(|k| k.0 == kind_of(&d) && k.1 == d.message))
                .expect("wanted");
            left.remove(at);
            let actions = match ops::lsp::lsp_code_actions(host, w, doc, d.range, vec!["quickfix".to_owned()]).await {
                Ok(actions) => actions,
                Err(e) => {
                    result = Err(e);
                    break;
                }
            };
            let Some(action) = fix_for(&actions, &d).cloned() else {
                no_fix.push((kind_of(&d), d.message.clone(), d.range.start));
                continue;
            };
            let before = std::time::Instant::now();
            if let Err(e) = ops::lsp::lsp_apply_code_action(host, w, doc, action).await {
                result = Err(e);
                break;
            }
            fixed += 1;
            since = Some(before);
        }
        if !was_open && result.is_ok() {
            result = ops::doc::doc_save(host, w, doc).await;
        }
        ops::doc::doc_close(host, w, doc).await.ok();
        result?;
    }
    Ok(fixed)
}

/// `edits` (UTF-16 positions in `text`) applied to `text`.
fn apply_edits(text: &str, edits: &[TextEdit]) -> IdeResult<String> {
    let mut doc = ide_text::Document::new(text);
    doc.apply_edits(edits)?;
    Ok(doc.text())
}

/// One edit that turns `before` into `after`: the changed middle between their common start and end.
pub fn single_edit(before: &str, after: &str) -> TextEdit {
    let prefix = before.char_indices().zip(after.chars()).take_while(|((_, a), b)| a == b).last();
    let start = prefix.map_or(0, |((i, c), _)| i + c.len_utf8());
    let (b_rest, a_rest) = (&before[start..], &after[start..]);
    let suffix: usize =
        b_rest.chars().rev().zip(a_rest.chars().rev()).take_while(|(a, b)| a == b).map(|(c, _)| c.len_utf8()).sum();
    let doc = ide_text::Document::new(before);
    let pos = |byte: usize| doc.offset_to_pos(before[..byte].encode_utf16().count() as u32);
    TextEdit {
        range: Range { start: pos(start), end: pos(before.len() - suffix) },
        new_text: a_rest[..a_rest.len() - suffix].to_owned(),
    }
}

/// Code Cleanup of an open file: the servers' fix-all, then organize imports, applied as one edit (one undo step).
/// `false` when there was nothing to clean up.
pub async fn cleanup(host: &Host, w: &str, doc: ide_core::DocId, path: PathBuf) -> IdeResult<bool> {
    let snapshot = ops::doc::doc_snapshot(host, w, doc).await?;
    let before = snapshot.text.clone();
    let mut text = before.clone();
    for kind in ["source.fixAll", "source.organizeImports"] {
        let edits =
            ops::lsp::lsp_source_action_text(host, w, path.clone(), text.clone(), kind.to_owned(), RequestId::next())
                .await
                .unwrap_or_default();
        if !edits.is_empty() {
            text = apply_edits(&text, &edits)?;
        }
    }
    if text == before {
        return Ok(false);
    }
    crate::editor::apply_format(host, w, path, vec![single_edit(&before, &text)], snapshot.version).await?;
    Ok(true)
}

/// Code › Inspect Code…: a chooser of the scopes for the file in front; the choice runs in the Inspection window.
pub fn choose_scope(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let active = ws.active_editor(cx).map(|v| v.read(cx).path.clone());
    let weak = cx.entity().downgrade();
    let items = scope_choices(&root, active.as_deref(), ws.in_repo(cx))
        .into_iter()
        .map(|scope| {
            let detail = match &scope {
                Scope::Module(path) | Scope::File(path) => crate::problems::shown(path, Some(&root)),
                _ => String::new(),
            };
            let (weak, chosen) = (weak.clone(), scope.clone());
            let run = ItemRun::new(move |window, cx| {
                weak.update(cx, |ws, cx| start(ws, chosen.clone(), None, window, cx)).ok();
            });
            Item {
                label: scope.label(Some(&root)),
                detail,
                path: root.clone(),
                pos: None,
                find: None,
                run: Some(run),
                pinned: false,
            }
        })
        .collect();
    ws.quick().update(cx, |q, cx| q.pick("Inspect Code: Specify Scope".to_owned(), items, window, cx));
}

/// Runs Inspect Code over `scope` in the Inspection window, which opens.
pub fn start(ws: &mut Workspace, scope: Scope, only: Option<String>, window: &mut Window, cx: &mut Context<Workspace>) {
    ws.inspection().update(cx, |p, cx| p.run(scope, only, cx));
    ws.open_tool(ToolId::Inspection, window, cx);
}

/// Inspect Current File: the file in front, without the scope chooser.
pub fn inspect_current_file(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    if let Some(path) = ws.active_editor(cx).map(|v| v.read(cx).path.clone()) {
        start(ws, Scope::File(path), None, window, cx);
    }
}

/// Run Inspection by Name (⌥⇧⌘I): the inspections the last run and the open files reported; the one chosen runs
/// alone over the project.
pub fn choose_by_name(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let mut kinds = ws.inspection().read(cx).kinds();
    kinds.extend(ws.intel().read(cx).files().iter().flat_map(|(_, ds)| ds.iter().map(kind_of)));
    kinds.sort();
    kinds.dedup();
    if kinds.is_empty() {
        return ws.notify(Level::Info, "No inspections known yet: run Inspect Code first", cx);
    }
    let weak = cx.entity().downgrade();
    let items = kinds
        .into_iter()
        .map(|kind| {
            let (weak, chosen) = (weak.clone(), kind.clone());
            let run = ItemRun::new(move |window, cx| {
                weak.update(cx, |ws, cx| start(ws, Scope::Project, Some(chosen.clone()), window, cx)).ok();
            });
            Item {
                label: kind,
                detail: String::new(),
                path: root.clone(),
                pos: None,
                find: None,
                run: Some(run),
                pinned: false,
            }
        })
        .collect();
    ws.quick().update(cx, |q, cx| q.pick("Run Inspection by Name".to_owned(), items, window, cx));
}

/// Code › Code Cleanup: the file in front gets its servers' safe fixes as one undo step.
/// Code › Configure Current File Analysis…: the highlighting level of the active editor.
pub fn configure_current_file(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    use crate::chooser::{Item, Picked};
    use crate::editor::Highlighting;
    let Some(view) = ws.active_editor(cx) else { return };
    let now = view.read(cx).highlighting();
    let items = Highlighting::ALL
        .into_iter()
        .map(|level| {
            let item = Item::new(crate::locale::text_in_context("highlighting", level.label()));
            if level == now { item.icon("check") } else { item }
        })
        .collect();
    ws.chooser().clone().update(cx, |c, cx| {
        c.show(
            "Highlighting Level",
            "Highlight in this file",
            items,
            false,
            move |picked, window, cx| {
                if let Picked::Item(i) = picked {
                    view.update(cx, |v, cx| v.set_highlighting(Highlighting::ALL[i], window, cx));
                }
            },
            window,
            cx,
        )
    });
}

pub fn cleanup_current(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(view) = ws.active_editor(cx) else { return };
    view.update(cx, |v, cx| {
        let path = v.path.clone();
        v.ask(
            move |host, w, _, doc, _| async move { cleanup(&host, &w, doc, path).await },
            |v, changed, _, cx| {
                let text = if changed { "Code cleanup applied" } else { "Nothing to clean up" };
                v.say(Level::Info, text.to_owned(), cx);
            },
            window,
            cx,
        )
    });
}

/// A single interpretation of the scope picker for all explicit analyses.
pub(crate) async fn search_scope(host: &Host, w: &str, scope: Scope) -> IdeResult<SearchScope> {
    Ok(match scope {
        Scope::Project => SearchScope::Project,
        Scope::Module(dir) => SearchScope::Directory { path: dir.into() },
        Scope::File(file) => SearchScope::Files { paths: vec![file.into()] },
        Scope::Uncommitted => {
            let changed = ops::vcs::vcs_status(host, w).await?;
            let deleted = Some(ide_vcs::ChangeKind::Deleted);
            let paths: Vec<_> = changed
                .into_iter()
                .filter(|f| f.unstaged != deleted && (f.unstaged.is_some() || f.staged != deleted))
                .map(|f| f.path)
                .collect();
            if paths.is_empty() {
                return Err(IdeError::invalid("There are no uncommitted files"));
            }
            SearchScope::Files { paths }
        }
    })
}

pub struct InspectPanel {
    workspace: WeakEntity<Workspace>,
    pub analysis: Option<Entity<crate::structural::Panel>>,
    backend: Backend,
    editors: Entity<EditorArea>,
    intel: Entity<Intel>,
    focus: FocusHandle,
    files: BTreeMap<PathBuf, Found>,
    incoming: Vec<Found>,
    flush: Option<Task<()>>,
    scope: Option<Scope>,
    only: Option<String>,
    label: String,
    running: bool,
    total: u32,
    done: u32,
    summary: Option<InspectSummary>,
    error: Option<String>,
    note: Option<String>,
    collapsed: HashSet<Node>,
    selected: Option<Node>,
    request: Option<RequestId>,
    task: Option<Task<()>>,
    fixing: Option<Task<()>>,
}

impl InspectPanel {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        backend: Backend,
        editors: Entity<EditorArea>,
        intel: Entity<Intel>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            workspace,
            analysis: None,
            backend,
            editors,
            intel,
            focus: cx.focus_handle(),
            files: BTreeMap::new(),
            incoming: Vec::new(),
            flush: None,
            scope: None,
            only: None,
            label: String::new(),
            running: false,
            total: 0,
            done: 0,
            summary: None,
            error: None,
            note: None,
            collapsed: HashSet::new(),
            selected: None,
            request: None,
            task: None,
            fixing: None,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    fn root(&self) -> Option<PathBuf> {
        self.backend.host.project(&self.backend.window).ok().map(|p| p.root.clone())
    }

    pub fn running(&self) -> bool {
        self.running
    }

    pub fn fixing(&self) -> bool {
        self.fixing.is_some()
    }

    pub fn summary(&self) -> Option<&InspectSummary> {
        self.summary.as_ref()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    pub fn title(&self) -> &str {
        &self.label
    }

    pub fn groups(&self) -> Vec<SeverityGroup> {
        group(self.files.values(), self.only.as_deref())
    }

    /// The inspections of the last run, for Run Inspection by Name.
    pub fn kinds(&self) -> Vec<String> {
        let mut kinds: Vec<String> = self.files.values().flat_map(|f| f.diagnostics.iter().map(kind_of)).collect();
        kinds.sort();
        kinds.dedup();
        kinds
    }

    pub fn visible_rows(&self) -> Vec<Node> {
        rows(&self.groups(), &self.collapsed)
    }

    pub fn selected(&self) -> Option<&Node> {
        self.selected.as_ref()
    }

    /// Inspect Code over `scope`; `only` keeps one inspection (Run Inspection by Name).
    pub fn run(&mut self, scope: Scope, only: Option<String>, cx: &mut Context<Self>) {
        self.analysis = None;
        if let Some(id) = self.request.take() {
            self.backend.host.cancel_request(id);
        }
        let root = self.root();
        self.label = match &only {
            Some(kind) => format!("{kind} in {}", scope.label(root.as_deref())),
            None => scope.label(root.as_deref()),
        };
        self.scope = Some(scope.clone());
        self.only = only;
        self.files.clear();
        self.incoming.clear();
        self.flush = None;
        self.collapsed.clear();
        self.selected = None;
        self.summary = None;
        self.error = None;
        self.note = None;
        self.total = 0;
        self.done = 0;
        self.running = true;
        let id = RequestId::next();
        self.request = Some(id);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            let search = search_scope(&host, &w, scope).await?;
            let sink = Channel::new(move |event| {
                tx.unbounded_send(event).ok();
            });
            ops::analysis::inspect_code(&host, &w, id, search, sink).await
        });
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
            let result = call.await;
            this.update(cx, |this, cx| {
                if this.request != Some(id) {
                    return;
                }
                this.request = None;
                this.flush_incoming();
                this.running = false;
                if let Err(e) = result {
                    this.error = Some(e.message);
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn rerun(&mut self, cx: &mut Context<Self>) {
        if let Some(scope) = self.scope.clone() {
            let only = self.only.clone();
            self.run(scope, only, cx);
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.request {
            self.backend.host.cancel_request(id);
        }
        cx.notify();
    }

    fn on_event(&mut self, event: InspectEvent, cx: &mut Context<Self>) {
        match event {
            InspectEvent::Started { total } => self.total = total,
            InspectEvent::File { file, done } => {
                self.done = done;
                if !file.diagnostics.is_empty() {
                    let path = file.path.to_path_buf();
                    self.incoming.push(Found { path, rel: file.rel_path, diagnostics: file.diagnostics });
                }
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
            InspectEvent::Done { summary } => {
                self.flush_incoming();
                self.summary = Some(summary);
            }
        }
        cx.notify();
    }

    fn flush_incoming(&mut self) {
        self.flush = None;
        for found in self.incoming.drain(..) {
            self.files.insert(found.path.clone(), found);
        }
    }

    /// Inspects `paths` again and puts their problems in place of the old ones (after a fix moved them).
    fn refresh_files(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let scope = SearchScope::Files { paths: paths.iter().cloned().map(Into::into).collect() };
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            let sink = Channel::new(move |event| {
                tx.unbounded_send(event).ok();
            });
            ops::analysis::inspect_code(&host, &w, RequestId::next(), scope, sink).await
        });
        cx.spawn(async move |this, cx| {
            let mut found = Vec::new();
            while let Some(event) = rx.next().await {
                if let InspectEvent::File { file, .. } = event {
                    found.push(Found {
                        path: file.path.to_path_buf(),
                        rel: file.rel_path,
                        diagnostics: file.diagnostics,
                    });
                }
            }
            call.await.ok();
            this.update(cx, |this, cx| {
                for path in &paths {
                    this.files.remove(path);
                }
                for f in found.into_iter().filter(|f| !f.diagnostics.is_empty()) {
                    this.files.insert(f.path.clone(), f);
                }
                if this.selected.as_ref().is_some_and(|s| !this.visible_rows().contains(s)) {
                    this.selected = None;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn select(&mut self, node: Node, cx: &mut Context<Self>) {
        self.selected = Some(node);
        cx.notify();
    }

    pub fn toggle(&mut self, node: &Node, cx: &mut Context<Self>) {
        if !self.collapsed.remove(node) {
            self.collapsed.insert(node.clone());
        }
        cx.notify();
    }

    pub fn collapse_all(&mut self, collapse: bool, cx: &mut Context<Self>) {
        self.collapsed.clear();
        if collapse {
            self.collapsed.extend(self.groups().iter().map(|s| Node::Severity(s.severity)));
        }
        cx.notify();
    }

    /// Opens the selected problem (or a file row's file) in the editor.
    pub fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = match &self.selected {
            Some(Node::Problem(_, _, path, at, _)) => Some((path.clone(), *at)),
            Some(Node::File(..)) => {
                let under = problems_under(&self.groups(), self.selected.as_ref().unwrap());
                under.into_iter().next().and_then(|(path, ds)| ds.first().map(|d| (path, d.range.start)))
            }
            Some(node) => {
                let node = node.clone();
                return self.toggle(&node, cx);
            }
            None => None,
        };
        if let Some((path, at)) = target {
            self.editors.update(cx, |e, cx| e.open(path, Some(at), window, cx));
        }
    }

    /// ⌥⏎ on a problem: the editor opens there with its quick fixes.
    pub fn show_quick_fixes(&mut self, cx: &mut Context<Self>) {
        if let Some(Node::Problem(_, _, path, at, _)) = self.selected.clone() {
            self.intel.update(cx, |i, cx| i.quick_fixes(path, at, cx));
        }
    }

    /// Structural fixes go through the same selectable replacement preview as a manual search.
    pub fn apply_or_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running || self.fixing.is_some() {
            return;
        }
        let Some(node) = &self.selected else { return };
        let selected = problems_under(&self.groups(), node);
        let mut diagnostics = selected.iter().flat_map(|(_, ds)| ds);
        let Some(d) = diagnostics.clone().find(|d| d.server.as_deref() == Some("structural")) else {
            return self.fix_selected(cx);
        };
        if !diagnostics.all(|other| other.server == d.server && other.code == d.code) {
            self.note = Some("Select one structural inspection to preview its replacements.".into());
            return cx.notify();
        }
        let settings = self.backend.effective();
        let id = format!("structural:{}", d.message);
        let Some(spec) = settings
            .inspections
            .active()
            .get(&id)
            .filter(|o| o.enabled != Some(false))
            .and_then(|o| o.structural.as_ref())
            .filter(|s| s.replacement.is_some())
        else {
            self.note = Some("No replacement configured for this inspection".into());
            return cx.notify();
        };
        let query = ops::analysis::inspection_query(spec);
        let targets = selected
            .into_iter()
            .flat_map(|(path, items)| items.into_iter().map(move |item| (path.clone(), item.range)))
            .collect();
        let panel = cx.new(|cx| {
            crate::structural::Panel::new(
                self.workspace.clone(),
                self.backend.clone(),
                crate::structural::Mode::Replace,
                vec![Scope::Project],
                None,
                query.language.clone(),
                window,
                cx,
            )
        });
        panel.update(cx, |p, cx| p.fix(query, targets, window, cx));
        self.analysis = Some(panel);
        cx.notify();
    }

    /// Apply Fix: the quick fix of every problem under the selected row.
    pub fn fix_selected(&mut self, cx: &mut Context<Self>) {
        let Some(node) = self.selected.clone() else { return };
        if self.fixing.is_some() {
            return;
        }
        let files = problems_under(&self.groups(), &node);
        let total: usize = files.iter().map(|f| f.1.len()).sum();
        if total == 0 {
            return;
        }
        let paths: Vec<PathBuf> = files.iter().map(|f| f.0.clone()).collect();
        let task = self.backend.call_trusted(cx, move |host, w| async move { fix_files(&host, &w, files).await });
        self.note = Some(format!("Applying fixes to {total} problem{}\u{2026}", if total == 1 { "" } else { "s" }));
        self.fixing = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.fixing = None;
                this.note = Some(match result {
                    Ok(0) => "No quick fix available".to_owned(),
                    Ok(n) if n == total => format!("Fixed {n} problem{}", if n == 1 { "" } else { "s" }),
                    Ok(n) => format!("Fixed {n} of {total} problems; the others have no quick fix"),
                    Err(e) => format!("Cannot apply the fix: {}", e.message),
                });
                this.refresh_files(paths, cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.visible_rows();
        if rows.is_empty() {
            return;
        }
        let at = self.selected.as_ref().and_then(|s| rows.iter().position(|r| r == s));
        let next = match at {
            Some(i) => (i as isize + delta).clamp(0, rows.len() as isize - 1) as usize,
            None => 0,
        };
        self.select(rows[next].clone(), cx);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        if k.modifiers.control || k.modifiers.platform || k.modifiers.alt || k.modifiers.shift {
            return;
        }
        match k.key.as_str() {
            "down" => self.step(1, cx),
            "up" => self.step(-1, cx),
            "enter" => self.open_selected(window, cx),
            "left" | "right" => {
                let Some(node) = self.selected.clone().filter(|n| !matches!(n, Node::Problem(..))) else { return };
                let fold = k.key == "left";
                if fold != self.collapsed.contains(&node) {
                    self.toggle(&node, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn row(
        &self,
        n: usize,
        node: &Node,
        groups: &[SeverityGroup],
        p: &theme::Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let folded = self.collapsed.contains(node);
        let arrow = |d: Div| d.child(div().w(px(10.)).child(if folded { "\u{25b8}" } else { "\u{25be}" }));
        let count =
            |n: usize| div().text_color(p.fg_muted).child(format!("{n} problem{}", if n == 1 { "" } else { "s" }));
        let base = div().flex().flex_row().items_center().gap_1().pr_2().pl(px(8. + 16. * node.depth() as f32));
        let content = match node {
            Node::Severity(sev) => {
                let total = groups.iter().find(|s| s.severity == *sev).map_or(0, |s| s.count);
                let icon = match sev {
                    Severity::Error => "error",
                    Severity::Warning => "warning",
                    _ => "info",
                };
                arrow(base)
                    .child(crate::icons::icon(icon, metrics::ICON, cx))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(severity_label(*sev)))
                    .child(count(total))
            }
            Node::Kind(sev, kind) => {
                let total = groups
                    .iter()
                    .filter(|s| s.severity == *sev)
                    .flat_map(|s| &s.kinds)
                    .find(|k| k.kind == *kind)
                    .map_or(0, |k| k.count);
                arrow(base).child(div().min_w_0().truncate().child(kind.clone())).child(count(total))
            }
            Node::File(sev, kind, path) => {
                let group = groups
                    .iter()
                    .filter(|s| s.severity == *sev)
                    .flat_map(|s| &s.kinds)
                    .filter(|k| k.kind == *kind)
                    .flat_map(|k| &k.files)
                    .find(|f| f.path == *path);
                let rel = group.map(|g| g.rel.clone()).unwrap_or_default();
                arrow(base)
                    .child(crate::icons::file_icon(&name_of(path), metrics::ICON, cx))
                    .child(div().min_w_0().truncate().child(rel))
                    .child(count(group.map_or(0, |g| g.problems.len())))
            }
            Node::Problem(_, _, _, at, message) => base
                .child(div().flex_1().min_w_0().truncate().child(message.lines().next().unwrap_or_default().to_owned()))
                .child(div().flex_none().text_color(p.fg_muted).child(format!("{}:{}", at.line + 1, at.col + 1))),
        };
        let selected = self.selected.as_ref() == Some(node);
        let (pick, open) = (node.clone(), node.clone());
        content
            .id(("inspection-row", n))
            .debug_selector(move || format!("inspection-row-{n}"))
            .h(px(22.))
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.select(pick.clone(), cx);
                if e.click_count() >= 2 {
                    this.open_selected(window, cx);
                } else if !matches!(pick, Node::Problem(..))
                    && e.click_count() == 1
                    && e.position().x < px(8. + 16. * (pick.depth() as f32 + 1.))
                {
                    this.toggle(&open, cx);
                }
            }))
            .into_any_element()
    }
}

fn tool_button(id: &'static str, icon: &'static str, tip: &'static str, p: &theme::Palette, cx: &App) -> Stateful<Div> {
    div()
        .id(id)
        .size(px(22.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(metrics::control_radius())
        .cursor_pointer()
        .hover(|d| d.bg(p.hover))
        .tooltip(theme::tooltip(tip.to_owned()))
        .child(crate::icons::icon(icon, metrics::ICON, cx))
}

impl Render for InspectPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(panel) = &self.analysis {
            return div().id("analysis-panel").size_full().track_focus(&self.focus).child(panel.clone());
        }
        let p = *theme::palette(cx);
        let groups = self.groups();
        let all = rows(&groups, &self.collapsed);
        let problems: usize = groups.iter().map(|s| s.count).sum();
        let fix_label = match &self.selected {
            Some(Node::Kind(_, id) | Node::File(_, id, _) | Node::Problem(_, id, ..))
                if id.starts_with("Structural(") =>
            {
                "Preview Fixes"
            }
            Some(Node::Problem(..)) => "Apply Fix",
            _ => "Fix All",
        };
        let can_fix = self.selected.is_some() && self.fixing.is_none() && !self.running;
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(28.))
            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(self.label.clone()))
            .child(div().flex_1())
            .when(self.running, |d| {
                d.child(
                    tool_button("inspection-stop", "stop", "Stop", &p, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                )
            })
            .when(!self.running && self.scope.is_some(), |d| {
                d.child(
                    tool_button("inspection-rerun", "rerun", "Rerun Inspection", &p, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.rerun(cx))),
                )
            })
            .child(
                tool_button("inspection-expand", "expand-all", "Expand All", &p, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(false, cx))),
            )
            .child(
                tool_button("inspection-collapse", "collapse-all", "Collapse All", &p, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(true, cx))),
            )
            .child(
                div()
                    .id("inspection-fix")
                    .px_2()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(metrics::control_radius())
                    .border_1()
                    .border_color(p.border)
                    .when(can_fix, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                    .when(!can_fix, |d| d.text_color(p.fg_muted))
                    .child(fix_label)
                    .on_click(cx.listener(|this, _, window, cx| this.apply_or_preview(window, cx))),
            );
        let status = if let Some(e) = &self.error {
            e.clone()
        } else if self.running {
            format!("Inspecting\u{2026} {} of {} files", self.done, self.total)
        } else if let Some(s) = &self.summary {
            let mut text = match problems {
                0 => "No problems found".to_owned(),
                1 => "1 problem".to_owned(),
                n => format!("{n} problems"),
            };
            text.push_str(&format!(" in {} file{} inspected", s.files, if s.files == 1 { "" } else { "s" }));
            if s.skipped > 0 {
                text.push_str(&format!(", {} without a language server", s.skipped));
            }
            if s.failed > 0 {
                text.push_str(&format!(", {} not inspected (server not ready)", s.failed));
            }
            if s.cancelled {
                text.push_str(" (stopped)");
            }
            text
        } else {
            "Run Code \u{203a} Inspect Code\u{2026} to see the problems of a scope".to_owned()
        };
        let mut drawn = Vec::new();
        for (n, node) in all.iter().enumerate().take(MAX_ROWS) {
            drawn.push(self.row(n, node, &groups, &p, cx));
        }
        div()
            .id("inspection")
            .key_context("InspectionResults")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &InspectionQuickFixes, _, cx| this.show_quick_fixes(cx)))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(toolbar)
            .child(
                div()
                    .px_2()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(status)
                    .children(self.note.clone().map(|n| div().text_color(p.fg_secondary).child(n))),
            )
            .child(div().id("inspection-rows").flex_1().min_h_0().overflow_y_scroll().children(drawn))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn diag(line: u32, severity: Severity, code: &str, message: &str) -> Diagnostic {
        Diagnostic {
            range: Range { start: Pos::new(line, 4), end: Pos::new(line, 9) },
            severity,
            message: message.to_owned(),
            source: Some("kotlin".to_owned()),
            code: Some(code.to_owned()),
            unnecessary: false,
            deprecated: false,
            server: None,
        }
    }

    fn found(rel: &str, diagnostics: Vec<Diagnostic>) -> Found {
        Found { path: PathBuf::from("/p").join(rel), rel: rel.to_owned(), diagnostics }
    }

    #[test]
    fn a_single_fix_keeps_to_the_selected_range() {
        let (first, second) =
            (diag(2, Severity::Warning, "UNUSED_VARIABLE", "x"), diag(9, Severity::Warning, "UNUSED_VARIABLE", "x"));
        let left = vec![(kind_of(&first), first.message.clone(), first.range)];
        let current = [first.clone(), second];
        assert_eq!(next_target(&current, &left, &[], true), Some(&first));
        assert_eq!(next_target(&current, &left, &[], false), Some(&first));
        let moved = [diag(5, Severity::Warning, "UNUSED_VARIABLE", "x")];
        assert_eq!(next_target(&moved, &left, &[], true), moved.first());
        assert!(next_target(&moved, &left, &[], false).is_some());
        let two =
            [diag(5, Severity::Warning, "UNUSED_VARIABLE", "x"), diag(7, Severity::Warning, "UNUSED_VARIABLE", "x")];
        assert_eq!(next_target(&two, &left, &[], true), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fixing_an_open_file_keeps_its_reference_count() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join("A.java");
        std::fs::write(&file, "class A {}\n").unwrap();
        let host = std::sync::Arc::new(Host::new(ide_host::HostConfig {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
            local_data_dir: dir.path().join("data"),
            languages: std::sync::Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Default::default(),
            sink_for: Box::new(|_| std::sync::Arc::new(|_| {})),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        }));
        ops::project::open_project(&host, "main", project.clone()).await.unwrap();
        let doc = ops::doc::doc_open(&host, "main", file.clone()).await.unwrap().id;
        fix_files(&host, "main", vec![(file.clone(), vec![diag(0, Severity::Warning, "X", "x")])]).await.unwrap();
        ops::doc::doc_close(&host, "main", doc).await.unwrap();
        assert!(host.project("main").unwrap().documents.by_path(&file).is_none());
    }

    #[test]
    fn problems_group_by_severity_then_inspection_then_file() {
        let files = [
            found(
                "b.kt",
                vec![diag(7, Severity::Warning, "UNUSED_VARIABLE", "x"), diag(2, Severity::Hint, "UNUSED_IMPORT", "i")],
            ),
            found(
                "a.kt",
                vec![
                    diag(9, Severity::Warning, "UNUSED_VARIABLE", "z"),
                    diag(3, Severity::Warning, "UNUSED_VARIABLE", "y"),
                    diag(1, Severity::Error, "UNRESOLVED", "e"),
                    diag(5, Severity::Warning, "DEPRECATION", "d"),
                ],
            ),
        ];
        let groups = group(&files, None);
        type Shape<'a> = Vec<(Severity, Vec<(String, usize, Vec<&'a str>)>)>;
        let shape: Shape = groups
            .iter()
            .map(|s| {
                let kinds = s
                    .kinds
                    .iter()
                    .map(|k| (k.kind.clone(), k.count, k.files.iter().map(|f| f.rel.as_str()).collect()))
                    .collect();
                (s.severity, kinds)
            })
            .collect();
        assert_eq!(
            shape,
            vec![
                (Severity::Error, vec![("kotlin(UNRESOLVED)".to_owned(), 1, vec!["a.kt"])]),
                (
                    Severity::Warning,
                    vec![
                        ("kotlin(UNUSED_VARIABLE)".to_owned(), 3, vec!["a.kt", "b.kt"]),
                        ("kotlin(DEPRECATION)".to_owned(), 1, vec!["a.kt"]),
                    ]
                ),
                (Severity::Info, vec![("kotlin(UNUSED_IMPORT)".to_owned(), 1, vec!["b.kt"])]),
            ]
        );
        let lines: Vec<u32> = groups[1].kinds[0].files[0].problems.iter().map(|d| d.range.start.line).collect();
        assert_eq!(lines, [3, 9], "a file's problems in line order");
        assert_eq!(group(&files, Some("kotlin(DEPRECATION)")).len(), 1, "Run Inspection by Name keeps one");
    }

    #[test]
    fn rows_leave_out_what_is_collapsed_and_a_row_holds_its_problems() {
        let files = [found("a.kt", vec![diag(3, Severity::Warning, "U", "y"), diag(1, Severity::Warning, "U", "x")])];
        let groups = group(&files, None);
        let all = rows(&groups, &HashSet::new());
        assert_eq!(all.len(), 5);
        let kind = Node::Kind(Severity::Warning, "kotlin(U)".to_owned());
        assert_eq!(rows(&groups, &HashSet::from([kind.clone()])).len(), 2);
        let under = problems_under(&groups, &kind);
        assert_eq!(under.len(), 1);
        assert_eq!(under[0].1.len(), 2);
        assert_eq!(problems_under(&groups, &all[4])[0].1[0].message, "y");
    }

    #[test]
    fn the_fix_names_the_problem_and_is_not_a_suppression() {
        let d = diag(3, Severity::Warning, "U", "unused");
        let action = |title: &str, names: bool, preferred: bool| CodeAction {
            title: title.to_owned(),
            diagnostics: if names { vec![d.clone()] } else { Vec::new() },
            original_diagnostics: None,
            kind: Some("quickfix".to_owned()),
            is_preferred: preferred,
            disabled_reason: None,
            edit: None,
            command: None,
            data: None,
            server: ide_core::ServerId(1),
        };
        // jdtls on an unused import, in its order.
        let jdtls = [
            action("Remove all unused imports", true, false),
            action("Remove unused import", true, false),
            action("Ignore compiler problem(s)", true, false),
            action("Add @SuppressWarnings 'unused' to 'Prices'", true, false),
        ];
        assert_eq!(fix_for(&jdtls, &d).unwrap().title, "Remove unused import");
        let list = [action("other", false, true), action("remove", true, false), action("best", true, true)];
        assert_eq!(fix_for(&list, &d).unwrap().title, "best");
        assert!(fix_for(&[action("Prefix with underscore", false, true)], &d).is_none(), "it must name the problem");
        assert!(fix_for(&[action("Ignore compiler problem(s)", true, true)], &d).is_none());
    }

    #[test]
    fn a_cleanup_is_one_edit_of_the_changed_middle() {
        let before = "import a\nimport b\n\nval x = 1\n";
        let after = "import a\n\nval x = 1\n";
        let edit = single_edit(before, after);
        assert_eq!(apply_edits(before, std::slice::from_ref(&edit)).unwrap(), after);
        assert_eq!(edit.range.start, Pos::new(1, 0));
        let wide = single_edit("é = 1", "é = 2");
        assert_eq!(wide.range, Range { start: Pos::new(0, 4), end: Pos::new(0, 5) });
    }

    #[test]
    fn a_module_is_the_folder_of_the_nearest_build_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("app/src/main/kotlin")).unwrap();
        std::fs::write(root.join("app/build.gradle.kts"), "").unwrap();
        std::fs::write(root.join("build.gradle.kts"), "").unwrap();
        let file = root.join("app/src/main/kotlin/Main.kt");
        assert_eq!(module_of(&file, root), root.join("app"));
        assert_eq!(module_of(&root.join("Other.kt"), root), root);
        let choices = scope_choices(root, Some(&file), true);
        assert_eq!(
            choices,
            vec![Scope::Project, Scope::Module(root.join("app")), Scope::File(file.clone()), Scope::Uncommitted]
        );
        assert_eq!(Scope::Module(root.join("app")).label(Some(root)), "Module 'app'");
    }
}
