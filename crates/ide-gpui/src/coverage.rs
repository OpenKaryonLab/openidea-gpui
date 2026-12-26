//! Run with Coverage (`features/coverage`): the third executor beside Run and Debug. The host rewrites a configuration
//! for its runtime's coverage tool (`coverage_prepare`), the run goes to the Run tool window, and once it ends the
//! report (`coverage_collect`) becomes a suite in the Coverage tool window: directories and files with their line and
//! branch percentages. Editors show the shown suite as green / yellow / red stripes in the change gutter; Hide
//! Coverage takes them away. A report collected elsewhere (CI) is imported from disk (`coverage_import`).

use crate::backend::Backend;
use crate::editor::{DocView, EditorArea};
use crate::prompt::Level;
use crate::theme::{self, metrics};
use crate::workspace::{ToolId, Workspace};
use gpui_kit::component::input::RopeExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_coverage::{CoveragePrepared, CoverageSuite, FileCoverage, LineCoverage};
use ide_host::ops;
use ide_run::RunConfig;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

actions!(
    coverage,
    [RunWithCoverage, ImportCoverageReport, HideCoverage, ShowCoverage, ShowCoveringTests, GenerateCoverageReport]
);

const REPORT_DIR: &str = "htmlReport";

/// Keep space for the disclosure arrow, icon and filename in the default side dock.
fn compact_metrics(width: Pixels, branches: bool) -> bool {
    width < px(if branches { 384. } else { 268. })
}

fn metric_width(compact: bool) -> Pixels {
    px(if compact { 64. } else { 116. })
}

fn metric_text(covered: u32, total: u32, compact: bool) -> String {
    let mut text = format_percent(covered, total);
    if compact && let Some(counts) = text.find(" (") {
        text.truncate(counts);
    }
    text
}

/// Suites kept; the oldest goes first.
const MAX_SUITES: usize = 10;

/// File name of a command without a Windows executable extension.
fn program_name(command: &str) -> String {
    let name = command.rsplit(['/', '\\']).next().unwrap_or(command);
    let lower = name.to_ascii_lowercase();
    for ext in [".exe", ".cmd", ".bat"] {
        if lower.ends_with(ext) {
            return name[..name.len() - ext.len()].to_owned();
        }
    }
    name.to_owned()
}

/// Whether a coverage runner is known for `config` (cheap; the host decides for real): cargo test / run / nextest,
/// go test, dotnet test, Maven / Gradle tests, package.json test scripts, Node.js programs, Python and Ruby.
pub fn supports(config: &RunConfig) -> bool {
    if config.kind == "xcode-test" {
        return true;
    }
    if ide_coverage::is_php_test(config) || ide_coverage::is_java_application(config) {
        return true;
    }
    let args = &config.args;
    let jvm_tests = || {
        args.iter().any(|a| {
            let task = a.rsplit(':').next().unwrap_or(a);
            matches!(task, "test" | "verify" | "check" | "integrationTest")
                || a.starts_with("-Dtest=")
                || a == "--tests"
        })
    };
    if ide_coverage::is_php_test(config) {
        return true;
    }
    match program_name(&config.command).as_str() {
        "cargo" => {
            args.iter().find(|a| !a.starts_with('+')).is_some_and(|s| matches!(s.as_str(), "test" | "run" | "nextest"))
        }
        "go" => args.first().is_some_and(|a| a == "test") || ide_coverage::is_go_program(config),
        "dotnet" => config.kind == "dotnet-test" || args.first().is_some_and(|a| a == "test"),
        "mvn" | "mvnw" | "gradle" | "gradlew" => jvm_tests(),
        "npm" | "pnpm" | "yarn" | "bun" | "bundle" | "rake" | "rails" => config.is_test,
        "deno" => args.first().is_some_and(|a| matches!(a.as_str(), "test" | "run" | "task")),
        "node" | "npx" | "tsx" | "ts-node" | "ruby" | "rspec" | "jest" | "vitest" | "bunx" => true,
        "uv" | "poetry" => args.first().is_some_and(|a| a == "run"),
        program => {
            matches!(config.kind.as_str(), "python" | "pytest")
                || matches!(program, "py" | "pytest" | "py.test")
                || program.strip_prefix("python").is_some_and(|v| v.chars().all(|c| c.is_ascii_digit() || c == '.'))
        }
    }
}

/// Percentage (0–100), or none when there is nothing to cover.
pub fn percent(covered: u32, total: u32) -> Option<f64> {
    (total > 0).then(|| f64::from(covered) * 100. / f64::from(total))
}

/// IDEA style: `85% (17/20)`, whole percent unless below 1.
pub fn format_percent(covered: u32, total: u32) -> String {
    match percent(covered, total) {
        None => "n/a".to_owned(),
        Some(p) if p > 0. && p < 1. => format!("<1% ({covered}/{total})"),
        Some(p) => format!("{}% ({covered}/{total})", p.floor()),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LineState {
    Covered,
    Partial,
    Uncovered,
}

pub fn line_state(l: &LineCoverage) -> LineState {
    if l.hits == 0 {
        LineState::Uncovered
    } else if l.partial() {
        LineState::Partial
    } else {
        LineState::Covered
    }
}

/// A directory or file of a suite, with the sums of the files below it.
#[derive(Clone, Debug, PartialEq)]
pub struct CovNode {
    pub path: PathBuf,
    pub name: String,
    pub dir: bool,
    pub children: Vec<CovNode>,
    pub lines: (u32, u32),
    pub branches: (u32, u32),
}

impl CovNode {
    fn dir(path: PathBuf, name: String) -> Self {
        Self { path, name, dir: true, children: Vec::new(), lines: (0, 0), branches: (0, 0) }
    }

    fn sum(&mut self) {
        if !self.dir {
            return;
        }
        self.children.iter_mut().for_each(CovNode::sum);
        let add =
            |f: fn(&CovNode) -> (u32, u32)| self.children.iter().map(f).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
        (self.lines, self.branches) = (add(|c| c.lines), add(|c| c.branches));
    }

    /// `src` › `main` › `java` with one child folder each becomes `src/main/java`.
    fn compact(mut self) -> Self {
        while self.dir && self.children.len() == 1 && self.children[0].dir {
            let only = self.children.pop().unwrap();
            self = CovNode { name: format!("{}/{}", self.name, only.name), ..only };
        }
        self.children = self.children.into_iter().map(CovNode::compact).collect();
        self
    }
}

/// The files with local changes that still exist; `None` in a project without version control.
pub fn changed_files(git: &crate::git::Git) -> Option<HashSet<PathBuf>> {
    let deleted = |c: &&ide_vcs::FileStatus| c.unstaged.or(c.staged) == Some(ide_vcs::ChangeKind::Deleted);
    (git.repo == crate::git::RepoState::Repo)
        .then(|| git.changes.iter().filter(|c| !deleted(c)).map(|c| c.path.0.clone()).collect())
}

/// The files of a suite as a directory tree relative to `root` (files elsewhere under their absolute folders);
/// single-child folder chains are compacted and every folder sums its files.
pub fn tree(files: &[FileCoverage], root: &Path, filter: Filter) -> Vec<CovNode> {
    let mut top = CovNode::dir(root.to_path_buf(), String::new());
    for f in files {
        let path = &f.path.0;
        let (base, rel) = match path.strip_prefix(root) {
            Ok(rel) => (root.to_path_buf(), rel.to_path_buf()),
            Err(_) => (PathBuf::from("/"), path.strip_prefix("/").unwrap_or(path).to_path_buf()),
        };
        let parts: Vec<String> = rel.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let Some((name, folders)) = parts.split_last() else { continue };
        let mut node = &mut top;
        let mut at = base;
        for part in folders {
            at = at.join(part);
            let i = match node.children.iter().position(|c| c.dir && c.name == *part) {
                Some(i) => i,
                None => {
                    node.children.push(CovNode::dir(at.clone(), part.clone()));
                    node.children.len() - 1
                }
            };
            node = &mut node.children[i];
        }
        node.children.push(CovNode {
            path: path.clone(),
            name: name.clone(),
            dir: false,
            children: Vec::new(),
            lines: (f.lines_covered, f.lines_total),
            branches: (f.branches_covered, f.branches_total),
        });
    }
    top.sum();
    let mut nodes = top.children;
    if filter.hide_covered || filter.modified.is_some() {
        filter.apply(&mut nodes);
    }
    nodes.into_iter().map(CovNode::compact).collect()
}

/// What the tool window leaves out of a suite. Folders keep the sums of all their files.
#[derive(Clone, Copy, Default)]
pub struct Filter<'a> {
    pub hide_covered: bool,
    /// The files with local changes, when only they are shown.
    pub modified: Option<&'a HashSet<PathBuf>>,
}

impl Filter<'_> {
    fn keeps(&self, file: &CovNode) -> bool {
        (!self.hide_covered || file.lines.0 < file.lines.1 || file.branches.0 < file.branches.1)
            && self.modified.is_none_or(|m| m.contains(&file.path))
    }

    /// Drops the files left out, and the folders left empty.
    fn apply(&self, nodes: &mut Vec<CovNode>) {
        nodes.retain_mut(|n| {
            if !n.dir {
                return self.keeps(n);
            }
            self.apply(&mut n.children);
            !n.children.is_empty()
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Lines,
    Branches,
}

/// By name (folders first) or by a percentage (rows without data last), at every level.
pub fn sort(nodes: &mut [CovNode], key: SortKey, ascending: bool) {
    let value = |n: &CovNode| match key {
        SortKey::Lines => percent(n.lines.0, n.lines.1),
        _ => percent(n.branches.0, n.branches.1),
    };
    nodes.sort_by(|a, b| {
        let by_name = || a.name.to_lowercase().cmp(&b.name.to_lowercase());
        let flip = |o: std::cmp::Ordering| if ascending { o } else { o.reverse() };
        match key {
            SortKey::Name => b.dir.cmp(&a.dir).then_with(|| flip(by_name())),
            _ => match (value(a), value(b)) {
                (Some(x), Some(y)) => flip(x.total_cmp(&y)).then_with(by_name),
                (None, None) => by_name(),
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
            },
        }
    });
    for n in nodes.iter_mut() {
        sort(&mut n.children, key, ascending);
    }
}

/// A visible row of the tree.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub depth: usize,
    pub path: PathBuf,
    pub name: String,
    pub dir: bool,
    pub open: bool,
    pub lines: (u32, u32),
    pub branches: (u32, u32),
}

/// The rows of `nodes` with the folders of `expanded` open.
pub fn rows(nodes: &[CovNode], expanded: &HashSet<PathBuf>) -> Vec<Row> {
    fn walk(nodes: &[CovNode], depth: usize, expanded: &HashSet<PathBuf>, out: &mut Vec<Row>) {
        for n in nodes {
            let open = n.dir && expanded.contains(&n.path);
            out.push(Row {
                depth,
                path: n.path.clone(),
                name: n.name.clone(),
                dir: n.dir,
                open,
                lines: n.lines,
                branches: n.branches,
            });
            if open {
                walk(&n.children, depth + 1, expanded, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(nodes, 0, expanded, &mut out);
    out
}

/// The folders above the file `path`, outermost first; none when the tree doesn't show the file.
fn parents_of(nodes: &[CovNode], path: &Path) -> Option<Vec<PathBuf>> {
    nodes.iter().find_map(|n| {
        if !n.dir {
            return (n.path == path).then(Vec::new);
        }
        let mut below = parents_of(&n.children, path)?;
        below.insert(0, n.path.clone());
        Some(below)
    })
}

const SELECT_OPENED: &str = "coverage-select-opened";
const SINGLE_CLICK: &str = "coverage-single-click";

/// One run's or import's report.
pub struct Suite {
    pub id: u64,
    pub name: String,
    pub data: CoverageSuite,
}

/// The Coverage tool window, and what editors show of it.
pub struct CoveragePanel {
    backend: Backend,
    editors: Entity<EditorArea>,
    focus: FocusHandle,
    suites: Vec<Suite>,
    active: Option<u64>,
    serial: u64,
    compact: bool,
    visible: bool,
    sort: (SortKey, bool),
    /// The open folders of the shown suite; none yet means its top folders.
    expanded: Option<HashSet<PathBuf>>,
    selected: Option<PathBuf>,
    error: Option<String>,
    covering: Option<(u64, PathBuf, u32)>,
    hide_covered: bool,
    only_modified: bool,
    /// The files with local changes; `None` in a project without version control.
    changes: Option<HashSet<PathBuf>>,
    /// Always Select Opened File: the tree selects the file of the active editor tab.
    select_opened: bool,
    /// Navigate with Single Click: selecting a file opens it.
    single_click: bool,
    /// The file the tree followed the editor to last.
    followed: Option<PathBuf>,
    scroll: gpui_kit::ScrollHandle,
    _editors: Subscription,
}

impl CoveragePanel {
    pub fn new(backend: Backend, editors: Entity<EditorArea>, cx: &mut Context<Self>) -> Self {
        let sub = cx.subscribe(&editors, |this, _, _: &crate::editor::AreaEvent, cx| {
            this.sync_editors(cx);
            this.follow_editor(cx);
        });
        let option = |key| crate::session::ui_load(&backend.dirs.data, key).unwrap_or(false);
        let (select_opened, single_click) = (option(SELECT_OPENED), option(SINGLE_CLICK));
        Self {
            backend,
            editors,
            focus: cx.focus_handle(),
            suites: Vec::new(),
            active: None,
            serial: 0,
            compact: true,
            visible: true,
            sort: (SortKey::Name, true),
            expanded: None,
            selected: None,
            error: None,
            covering: None,
            hide_covered: false,
            only_modified: false,
            changes: None,
            select_opened,
            single_click,
            followed: None,
            scroll: Default::default(),
            _editors: sub,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn suites(&self) -> &[Suite] {
        &self.suites
    }

    pub fn active(&self) -> Option<&Suite> {
        self.suites.iter().find(|s| Some(s.id) == self.active)
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    fn root(&self) -> PathBuf {
        self.backend.host.project_root(&self.backend.window).unwrap_or_default()
    }

    /// The shown suite's tree, sorted.
    pub fn nodes(&self) -> Vec<CovNode> {
        let Some(suite) = self.active() else { return Vec::new() };
        let modified = self.changes.as_ref().filter(|_| self.only_modified);
        let mut nodes = tree(&suite.data.files, &self.root(), Filter { hide_covered: self.hide_covered, modified });
        sort(&mut nodes, self.sort.0, self.sort.1);
        nodes
    }

    pub fn visible_rows(&self) -> Vec<Row> {
        let nodes = self.nodes();
        let top: HashSet<PathBuf>;
        let expanded = match &self.expanded {
            Some(e) => e,
            None => {
                top = nodes.iter().filter(|n| n.dir).map(|n| n.path.clone()).collect();
                &top
            }
        };
        rows(&nodes, expanded)
    }

    pub fn toggle_hide_covered(&mut self, cx: &mut Context<Self>) {
        self.hide_covered = !self.hide_covered;
        cx.notify();
    }

    pub fn toggle_only_modified(&mut self, cx: &mut Context<Self>) {
        self.only_modified = !self.only_modified;
        cx.notify();
    }

    /// Show Only Modified Files follows these ([`changed_files`]).
    pub fn set_changes(&mut self, changes: Option<HashSet<PathBuf>>, cx: &mut Context<Self>) {
        if changes != self.changes {
            self.changes = changes;
            cx.notify();
        }
    }

    /// Why no file of the suite is shown.
    fn empty_text(&self) -> &'static str {
        let files = self.active().map_or(&[][..], |s| &s.data.files);
        match self.changes.as_ref().filter(|_| self.only_modified) {
            _ if files.is_empty() => "The report covers no files",
            Some(m) if self.hide_covered && files.iter().any(|f| m.contains(&f.path.0)) => {
                "All modified files are fully covered"
            }
            Some(_) => "No modified files in the report",
            None => "All files are fully covered",
        }
    }

    /// A new suite, shown at once; its files' stripes go to the open editors.
    pub fn add_suite(&mut self, name: String, data: CoverageSuite, cx: &mut Context<Self>) {
        self.serial += 1;
        self.suites.push(Suite { id: self.serial, name, data });
        if self.suites.len() > MAX_SUITES {
            self.suites.remove(0);
        }
        self.active = Some(self.serial);
        self.covering = None;
        self.visible = true;
        self.expanded = None;
        self.selected = None;
        self.error = None;
        self.sync_editors(cx);
        cx.notify();
    }

    pub fn select_suite(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.active != Some(id) && self.suites.iter().any(|s| s.id == id) {
            self.active = Some(id);
            self.covering = None;
            self.expanded = None;
            self.selected = None;
            self.sync_editors(cx);
            cx.notify();
        }
    }

    pub fn close_suite(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(at) = self.suites.iter().position(|s| s.id == id) else { return };
        self.suites.remove(at);
        if self.active == Some(id) {
            self.covering = None;
            self.active = self.suites.get(at.min(self.suites.len().saturating_sub(1))).map(|s| s.id);
            self.expanded = None;
            self.selected = None;
        }
        self.sync_editors(cx);
        cx.notify();
    }

    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.visible = visible;
        self.sync_editors(cx);
        cx.notify();
    }

    pub fn sort_by(&mut self, key: SortKey, cx: &mut Context<Self>) {
        self.sort = if self.sort.0 == key { (key, !self.sort.1) } else { (key, key == SortKey::Name) };
        cx.notify();
    }

    /// What `path` shows in its editor: the lines of the shown suite, while coverage is visible.
    pub fn file_coverage(&self, path: &Path) -> Option<(u64, &FileCoverage)> {
        let suite = self.active().filter(|_| self.visible)?;
        let real = std::fs::canonicalize(path).ok();
        let file = suite.data.files.iter().find(|f| f.path.0 == path || real.as_deref() == Some(f.path.0.as_path()))?;
        Some((suite.id, file))
    }

    pub fn show_covering_tests(&mut self, path: &Path, stripe: usize, cx: &mut Context<Self>) {
        // The decoration moves with edits, its index still names the original source line.
        let Some((suite, file)) = self.file_coverage(path) else { return };
        let Some(line) = file.lines.get(stripe).filter(|l| l.hits > 0) else { return };
        self.covering = Some((suite, file.path.0.clone(), line.line));
        cx.notify();
    }

    fn covering_view(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (id, path, line) = self.covering.as_ref()?;
        let suite = &self.active().filter(|s| s.id == *id)?.data;
        let palette = *theme::palette(cx);
        let tests = suite.covering_tests(path, *line).collect::<Vec<_>>();
        let name = path.file_name()?.to_string_lossy();
        let empty = if suite.tests.is_empty() {
            "Per-test coverage is unavailable for this report. Run pytest with coverage to record test IDs."
        } else {
            "No test context was recorded for this line."
        };
        let header = div()
            .flex()
            .items_center()
            .px_2()
            .bg(palette.hover)
            .child(div().flex_1().child(format!("Covering Tests · {name}:{} ({})", line + 1, tests.len())))
            .child(div().id("cov-tests-close").cursor_pointer().child("Close").on_click(cx.listener(
                |this, _, _, cx| {
                    this.covering = None;
                    cx.notify();
                },
            )));
        let rows = tests.iter().enumerate().map(|(index, test)| {
            let (path, pos) = (test.source.0.clone(), ide_core::Pos::new(test.line, 0));
            let editors = self.editors.clone();
            div()
                .id(("cov-test", index))
                .debug_selector(move || format!("cov-test-{index}"))
                .px_2()
                .cursor_pointer()
                .hover(|d| d.bg(palette.hover))
                .child(test.id.clone())
                .on_click(move |_, window, cx| {
                    editors.update(cx, |area, cx| area.open(path.clone(), Some(pos), window, cx));
                })
        });
        Some(
            div()
                .child(header)
                .child(
                    div()
                        .id("cov-tests")
                        .max_h(px(150.))
                        .overflow_y_scroll()
                        .when(tests.is_empty(), |d| {
                            d.child(div().debug_selector(|| "cov-tests-unavailable".into()).px_2().child(empty))
                        })
                        .children(rows),
                )
                .into_any_element(),
        )
    }

    /// Every open editor shows what the shown suite has for its file.
    fn sync_editors(&mut self, cx: &mut Context<Self>) {
        let views: Vec<Entity<DocView>> = self.editors.read(cx).views();
        for view in views {
            let path = view.read(cx).path.clone();
            let shown = self.file_coverage(&path).map(|(id, f)| (id, f.lines.clone()));
            view.update(cx, |v, cx| crate::decor::set_coverage(v, shown, cx));
        }
    }

    pub fn toggle_select_opened(&mut self, cx: &mut Context<Self>) {
        self.select_opened = !self.select_opened;
        crate::session::ui_store(&self.backend.dirs.data, SELECT_OPENED, &self.select_opened);
        self.followed = None;
        self.follow_editor(cx);
        cx.notify();
    }

    pub fn toggle_single_click(&mut self, cx: &mut Context<Self>) {
        self.single_click = !self.single_click;
        crate::session::ui_store(&self.backend.dirs.data, SINGLE_CLICK, &self.single_click);
        cx.notify();
    }

    /// Always Select Opened File: selects the active editor's file when the tree shows it, opening its folders.
    fn follow_editor(&mut self, cx: &mut Context<Self>) {
        if !self.select_opened || self.active.is_none() {
            return;
        }
        let active = self.editors.read(cx).active_tab().map(|v| v.read(cx).path.clone());
        if active == self.followed {
            return;
        }
        self.followed = active.clone();
        let Some((path, parents)) = active.and_then(|p| parents_of(&self.nodes(), &p).map(|dirs| (p, dirs))) else {
            return;
        };
        if self.selected.as_ref() != Some(&path) {
            let mut open: HashSet<PathBuf> =
                self.visible_rows().into_iter().filter(|r| r.open).map(|r| r.path).collect();
            open.extend(parents);
            self.expanded = Some(open);
            if let Some(row) = self.visible_rows().iter().position(|r| r.path == path) {
                self.scroll.scroll_to_item(row);
            }
            self.selected = Some(path);
        }
        cx.notify();
    }

    /// Selects a row as the user does: Navigate with Single Click opens its file, the keyboard focus stays here.
    fn pick(&mut self, path: PathBuf, dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.select(path.clone(), cx);
        if self.single_click && !dir {
            // Its tab becoming active must not move the selection.
            self.followed = Some(path.clone());
            self.editors.update(cx, |e, cx| e.open_shown(path, false, true, false, window, cx));
        }
    }

    /// Reads the report a coverage run of `name` left behind.
    pub fn collect(
        &mut self,
        name: String,
        report: ide_coverage::CoverageReportSpec,
        ws: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) {
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::coverage::coverage_collect(&host, &w, report).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(data) => {
                    let (covered, total) =
                        data.files.iter().fold((0, 0), |a, f| (a.0 + f.lines_covered, a.1 + f.lines_total));
                    let text = format!("Coverage of '{name}': {} lines", format_percent(covered, total));
                    this.add_suite(name, data, cx);
                    ws.update(cx, |w, cx| {
                        w.show_tool(ToolId::Coverage, cx);
                        w.notify(Level::Info, text, cx);
                    })
                    .ok();
                }
                Err(e) => {
                    let text = format!("No coverage data for '{name}': {}", e.message);
                    ws.update(cx, |w, cx| w.notify(Level::Error, text, cx)).ok();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Shows a report collected elsewhere: lcov, JaCoCo XML, a Go cover profile, Cobertura, SimpleCov.
    pub fn import(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let task = self
            .backend
            .call(cx, move |host, w| async move { ops::coverage::coverage_import(&host, &w, path.into()).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(data) => this.add_suite(name, data, cx),
                Err(e) => {
                    this.error = Some(format!("Cannot import {name}: {}", e.message));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn pick_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.import(path, cx)).ok();
            }
        })
        .detach();
    }

    /// Generate Coverage Report: asks for a folder and saves the shown suite there as an HTML report.
    pub fn pick_report(&mut self, ws: WeakEntity<Workspace>, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(crate::locale::text("Save Report")),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(dir) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.write_report(dir, ws, cx)).ok();
            }
        })
        .detach();
    }

    /// Writes the shown suite into the `htmlReport` folder of `dir`, replacing an earlier report only.
    pub fn write_report(&mut self, dir: PathBuf, ws: WeakEntity<Workspace>, cx: &mut Context<Self>) {
        let Some(suite) = self.active() else { return };
        let (data, name) = (suite.data.clone(), suite.name.clone());
        let dir = if dir.ends_with(REPORT_DIR) { dir } else { dir.join(REPORT_DIR) };
        let task = self.backend.call(cx, move |host, w| async move {
            ops::coverage::coverage_write_report(&host, &w, data, name, dir.into()).await
        });
        cx.spawn(async move |_, cx| {
            let result = task.await;
            ws.update(cx, |w, cx| match result {
                Err(e) => {
                    let text =
                        crate::locale::message("Cannot generate the coverage report: {reason}", "reason", &e.message);
                    w.notify(Level::Error, text, cx)
                }
                Ok(index) => {
                    let path = index.0;
                    let shown = path.display().to_string();
                    let text = crate::locale::message("Coverage report generated: {path}", "path", &shown);
                    let open = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                        if let Err(e) = crate::tree::open_with_system(&path, cx) {
                            tracing::warn!("cannot open {}: {e}", path.display());
                        }
                    });
                    w.overlay()
                        .update(cx, |o, cx| o.notify_with(Level::Info, text, vec![("Open in Browser", open)], cx));
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn select(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.selected = Some(path);
        cx.notify();
    }

    pub fn toggle(&mut self, path: &Path, cx: &mut Context<Self>) {
        let mut open: HashSet<PathBuf> = self.visible_rows().into_iter().filter(|r| r.open).map(|r| r.path).collect();
        if !open.remove(path) {
            open.insert(path.to_path_buf());
        }
        self.expanded = Some(open);
        cx.notify();
    }

    /// Enter / double-click: a file opens, a folder opens or closes.
    pub fn activate(&mut self, path: PathBuf, dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        if dir {
            self.toggle(&path, cx);
        } else {
            self.editors.update(cx, |e, cx| e.open(path, None, window, cx));
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if m.control || m.platform || m.alt || m.shift {
            return;
        }
        let rows = self.visible_rows();
        let at = self.selected.as_ref().and_then(|s| rows.iter().position(|r| &r.path == s));
        let row = at.map(|i| rows[i].clone());
        match event.keystroke.key.as_str() {
            "down" | "up" if !rows.is_empty() => {
                let next = match (at, event.keystroke.key.as_str()) {
                    (None, _) => 0,
                    (Some(i), "down") => (i + 1).min(rows.len() - 1),
                    (Some(i), _) => i.saturating_sub(1),
                };
                self.scroll.scroll_to_item(next);
                self.pick(rows[next].path.clone(), rows[next].dir, window, cx);
            }
            "enter" => {
                if let Some(r) = row {
                    self.activate(r.path, r.dir, window, cx);
                }
            }
            "right" if row.as_ref().is_some_and(|r| r.dir && !r.open) => self.toggle(&row.unwrap().path, cx),
            "left" if row.as_ref().is_some_and(|r| r.dir && r.open) => self.toggle(&row.unwrap().path, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn metric(&self, (covered, total): (u32, u32), p: &theme::Palette) -> Div {
        div().w(metric_width(self.compact)).flex_none().truncate().text_color(p.fg_secondary).child(metric_text(
            covered,
            total,
            self.compact,
        ))
    }

    fn header(&self, branches: bool, p: &theme::Palette, cx: &mut Context<Self>) -> Div {
        let cell = |key: SortKey, label: &'static str, id: &'static str, cx: &mut Context<Self>| {
            let arrow = (self.sort.0 == key).then_some(if self.sort.1 { "chevron-up" } else { "chevron-down" });
            div()
                .id(id)
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .child(label)
                .children(arrow.map(|a| crate::icons::icon(a, px(12.), cx)))
                .on_click(cx.listener(move |this, _, _, cx| this.sort_by(key, cx)))
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(24.))
            .px_2()
            .border_b_1()
            .border_color(p.border)
            .text_color(p.fg_muted)
            .child(div().flex_1().min_w_0().child(cell(SortKey::Name, "Element", "coverage-sort-name", cx)))
            .child(div().w(metric_width(self.compact)).flex_none().child(cell(
                SortKey::Lines,
                if self.compact { "Line" } else { "Line, %" },
                "coverage-sort-lines",
                cx,
            )))
            .when(branches, |d| {
                d.child(div().w(metric_width(self.compact)).flex_none().child(cell(
                    SortKey::Branches,
                    if self.compact { "Branch" } else { "Branch, %" },
                    "coverage-sort-branches",
                    cx,
                )))
            })
    }

    fn row(&self, n: usize, row: &Row, branches: bool, p: &theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        let selected = self.selected.as_deref() == Some(row.path.as_path());
        let icon = if row.dir {
            crate::icons::icon("folder", metrics::ICON, cx)
        } else {
            crate::icons::file_icon(&row.name, metrics::ICON, cx)
        };
        let arrow = if !row.dir {
            div().w(px(12.))
        } else {
            let path = row.path.clone();
            div()
                .w(px(12.))
                .child(crate::icons::icon(if row.open { "chevron-down" } else { "chevron-right" }, px(12.), cx))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle(&path, cx)
                    }),
                )
        };
        let (pick, open) = ((row.path.clone(), row.dir), (row.path.clone(), row.dir));
        div()
            .id(("coverage-row", n))
            .debug_selector(move || format!("coverage-row-{n}"))
            .when(self.compact, |d| {
                let mut tip = format!("{} · Line {}", row.name, format_percent(row.lines.0, row.lines.1));
                if branches {
                    tip.push_str(&format!(" · Branch {}", format_percent(row.branches.0, row.branches.1)));
                }
                d.tooltip(theme::tooltip(tip))
            })
            .flex()
            .flex_row()
            .items_center()
            .h(px(22.))
            .pr_2()
            .pl(px(8. + 12. * row.depth as f32))
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(arrow)
                    .child(icon)
                    .child(div().min_w_0().truncate().child(row.name.clone())),
            )
            .child(self.metric(row.lines, p))
            .when(branches, |d| d.child(self.metric(row.branches, p)))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.pick(pick.0.clone(), pick.1, window, cx);
                if e.click_count() == 2 {
                    this.activate(open.0.clone(), open.1, window, cx);
                }
            }))
            .into_any_element()
    }

    fn empty(&self, p: &theme::Palette, cx: &mut Context<Self>) -> Div {
        let link = |id: &'static str, text: &'static str| {
            div().id(id).text_color(p.link).cursor_pointer().hover(|d| d.underline()).child(text)
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .px_4()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("No coverage data"))
            .child(
                div()
                    .text_color(p.fg_muted)
                    .text_center()
                    .child("Run a configuration with coverage to see which lines its tests execute."),
            )
            .child(
                link("coverage-run-link", "Run with Coverage")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(RunWithCoverage), cx)),
            )
            .child(
                link("coverage-import-link", "Import a report collected in CI from disk")
                    .on_click(cx.listener(|this, _, window, cx| this.pick_import(window, cx))),
            )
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

impl Render for CoveragePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let active = self.active;
        let tabs: Vec<AnyElement> = self
            .suites
            .iter()
            .map(|s| {
                let (id, selected) = (s.id, Some(s.id) == active);
                div()
                    .id(("coverage-suite", id as usize))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .pl_2()
                    .pr_1()
                    .h(px(22.))
                    .rounded(metrics::TAB_RADIUS)
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.tab_selected))
                    .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                    .tooltip(theme::tooltip_raw(s.data.runner.clone()))
                    .child(div().max_w(px(180.)).truncate().child(s.name.clone()))
                    .child(
                        div()
                            .id(("coverage-suite-close", id as usize))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::control_radius())
                            .hover(|d| d.bg(p.hover))
                            .child(crate::icons::icon("close", px(12.), cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_suite(id, cx)
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select_suite(id, cx)))
                    .into_any_element()
            })
            .collect();
        let (has_suite, has_vcs) = (self.active.is_some(), self.changes.is_some());
        let (eye, eye_tip) = if self.visible { ("hide", "Hide Coverage") } else { ("eye", "Show Coverage") };
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(30.))
            .child(
                div()
                    .id("coverage-tabs")
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .overflow_x_scroll()
                    .children(tabs),
            )
            .child(
                tool_button("coverage-import", "folder-open", "Import a Coverage Report\u{2026}", &p, cx)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_import(window, cx))),
            )
            .child(
                tool_button("coverage-export", "export", "Generate Coverage Report\u{2026}", &p, cx)
                    .debug_selector(|| "coverage-export".into())
                    .when(!has_suite, |d| d.opacity(0.4).cursor_default())
                    .when(has_suite, |d| {
                        d.on_click(|_, window, cx| window.dispatch_action(Box::new(GenerateCoverageReport), cx))
                    }),
            )
            .child(
                tool_button("coverage-visible", eye, eye_tip, &p, cx)
                    .when(!has_suite, |d| d.opacity(0.4).cursor_default())
                    .when(has_suite, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            let visible = this.visible;
                            this.set_visible(!visible, cx)
                        }))
                    }),
            )
            .child(
                tool_button("coverage-hide-covered", "filter", "Hide Fully Covered Files", &p, cx)
                    .debug_selector(|| "coverage-hide-covered".into())
                    .when(self.hide_covered, |d| d.bg(p.tab_selected))
                    .when(!has_suite, |d| d.opacity(0.4).cursor_default())
                    .when(has_suite, |d| d.on_click(cx.listener(|this, _, _, cx| this.toggle_hide_covered(cx)))),
            )
            .child(
                tool_button("coverage-only-modified", "changelist", "Show Only Modified Files", &p, cx)
                    .debug_selector(|| "coverage-only-modified".into())
                    .when(self.only_modified && has_vcs, |d| d.bg(p.tab_selected))
                    .when(!has_suite || !has_vcs, |d| d.opacity(0.4).cursor_default())
                    .when(has_suite && has_vcs, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| this.toggle_only_modified(cx)))
                    }),
            )
            .child(
                tool_button("coverage-select-opened", "locate", "Always Select Opened File", &p, cx)
                    .debug_selector(|| "coverage-select-opened".into())
                    .when(self.select_opened, |d| d.bg(p.tab_selected))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_select_opened(cx))),
            )
            .child(
                tool_button("coverage-single-click", "autoscroll-to-source", "Navigate with Single Click", &p, cx)
                    .debug_selector(|| "coverage-single-click".into())
                    .when(self.single_click, |d| d.bg(p.tab_selected))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_single_click(cx))),
            );
        let body = match self.active() {
            None => self.empty(&p, cx).into_any_element(),
            Some(suite) => {
                let branches = suite.data.has_branches;
                let panel = cx.entity();
                let compact = self.compact;
                let measure = canvas(
                    move |bounds, _, cx| {
                        let next = compact_metrics(bounds.size.width, branches);
                        if compact != next {
                            panel.update(cx, |panel, cx| {
                                panel.compact = next;
                                cx.notify();
                            });
                        }
                    },
                    |_, _, _, _| (),
                )
                .absolute()
                .size_full();
                let rows = self.visible_rows();
                let drawn: Vec<AnyElement> =
                    rows.iter().enumerate().map(|(n, r)| self.row(n, r, branches, &p, cx)).collect();
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when(!self.visible, |d| {
                        d.child(div().px_2().py_1().bg(p.hover).child("Coverage is hidden in editors."))
                    })
                    .relative()
                    .child(measure)
                    .child(self.header(branches, &p, cx))
                    .when(rows.is_empty(), |d| {
                        d.child(div().p_2().text_color(p.fg_muted).child(crate::locale::text(self.empty_text())))
                    })
                    .child(
                        div()
                            .id("coverage-rows")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .children(drawn),
                    )
                    .into_any_element()
            }
        };
        div()
            .id("coverage")
            .key_context("Coverage")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(toolbar)
            .children(self.covering_view(cx))
            .children(self.error.clone().map(|e| div().px_2().text_color(p.danger).child(e)))
            .child(body)
    }
}

/// The covered stripe at the current editor row. Decorations move as the document changes.
pub fn covered_stripe(view: &DocView, row: usize, cx: &App) -> Option<usize> {
    let text = view.state.read(cx).text();
    view.decor
        .coverage_stripes(cx)
        .iter()
        .position(|(range, state)| *state != LineState::Uncovered && text.offset_to_point(range.start).row == row)
}

pub fn show_covering_tests(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(editor) = ws.active_editor(cx) else { return };
    let view = editor.read(cx);
    let Some(stripe) = covered_stripe(view, view.cursor(cx).line as usize, cx) else { return };
    let path = view.path.clone();
    ws.show_tool(ToolId::Coverage, cx);
    ws.coverage().update(cx, |c, cx| c.show_covering_tests(&path, stripe, cx));
}

/// The balloon text for a coverage tool `config` needs: what is missing and the command Install runs.
pub fn missing_text(tool: &str, message: &str, install: Option<&ide_coverage::InstallCommand>) -> String {
    match install {
        Some(i) => {
            let line = std::iter::once(i.command.as_str()).chain(i.args.iter().map(String::as_str)).collect::<Vec<_>>();
            format!("{tool} is not installed. {message} Install runs: {}", line.join(" "))
        }
        None => format!("{tool} is not installed. {message}"),
    }
}

/// Run with Coverage on `config`: the host's plan runs in the Run tool window; once it ends, its report becomes a suite.
pub fn run(ws: &mut Workspace, config: RunConfig, cx: &mut Context<Workspace>) {
    if ide_coverage::is_java_application(&config) {
        return run_java(ws, config, cx);
    }
    let backend = ws.backend().clone();
    let prepare = config.clone();
    let plan = backend.call_trusted(cx, move |host, w| async move {
        let config = crate::python::with_project_interpreter(&host, &w, prepare).await;
        ops::coverage::coverage_prepare(&host, &w, config).await
    });
    cx.spawn(async move |ws, cx| {
        let plan = plan.await;
        ws.update(cx, |w, cx| match plan {
            Err(e) => w.notify(Level::Error, format!("Cannot run '{}' with coverage: {}", config.name, e.message), cx),
            Ok(CoveragePrepared::Unsupported { reason }) => {
                w.notify(Level::Info, format!("Cannot run '{}' with coverage. {reason}", config.name), cx)
            }
            Ok(CoveragePrepared::MissingTool { tool, message, install }) => {
                let text = missing_text(&tool, &message, install.as_ref());
                let install = install.map(|i| crate::toolprompt::install_config(&tool, i.command, i.args, i.cwd));
                let again =
                    std::rc::Rc::new(move |w: &mut Workspace, cx: &mut Context<Workspace>| run(w, config.clone(), cx));
                crate::toolprompt::offer_install_then(w, text, install, None, again, cx)
            }
            Ok(CoveragePrepared::Ready { launch, report, .. }) => {
                let (panel, weak) = (w.coverage(), cx.entity().downgrade());
                let name = config.name.clone();
                w.show_tool(ToolId::Run, cx);
                let run = w.run_bar().read(cx).run().clone();
                cx.defer(move |cx| {
                    run.update(cx, |r, cx| {
                        r.start_then(
                            *launch,
                            move |_, exit, cx| {
                                if exit.is_some_and(|e| !e.stopped) {
                                    panel.update(cx, |p, cx| p.collect(name, report, weak, cx));
                                }
                            },
                            cx,
                        )
                    })
                });
            }
        })
        .ok();
    })
    .detach();
}

/// [`run`] for a Java application, whose plan needs the resolved classpath. It usually runs until it is stopped: the
/// agent writes its data then too.
fn run_java(ws: &mut Workspace, config: RunConfig, cx: &mut Context<Workspace>) {
    let (panel, weak, name) = (ws.coverage(), cx.entity().downgrade(), config.name.clone());
    ws.show_tool(ToolId::Run, cx);
    let run = ws.run_bar().read(cx).run().clone();
    cx.defer(move |cx| {
        run.update(cx, |r, cx| {
            r.start_covered(
                config,
                move |report, cx| {
                    if let Some(report) = report {
                        panel.update(cx, |p, cx| p.collect(name, report, weak, cx));
                    }
                },
                cx,
            )
        })
    });
}

/// Run with Coverage on the selected configuration.
pub fn run_selected(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let selected = ws.run_bar().read(cx).run().read(cx).selected_config().cloned();
    match selected {
        Some(config) => run(ws, config, cx),
        None => ws.notify(Level::Info, "No run configuration selected.", cx),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn config(command: &str, args: &[&str]) -> RunConfig {
        RunConfig {
            id: "c".into(),
            name: "c".into(),
            kind: "shell".into(),
            command: command.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    fn file(path: &str, covered: u32, total: u32) -> FileCoverage {
        FileCoverage {
            path: PathBuf::from(path).into(),
            lines: Vec::new(),
            lines_total: total,
            lines_covered: covered,
            branches_total: 0,
            branches_covered: 0,
        }
    }

    #[test]
    fn coverage_runs_tests_of_known_runners() {
        assert!(supports(&config("/p/gradlew", &["test"])));
        let php = |kind: &str, command: &str, args: &[&str]| RunConfig { kind: kind.into(), ..config(command, args) };
        assert!(supports(&php("phpunit", "/p/vendor/bin/phpunit", &["tests"])));
        assert!(supports(&php("phpunit", "php", &["/p/vendor/bin/pest"])));
        assert!(!supports(&php("php", "php", &["index.php"])));
        assert!(supports(&config("gradle", &[":app:test", "--tests", "x"])));
        assert!(!supports(&config("gradle", &["build"])));
        assert!(supports(&config("cargo", &["+nightly", "test"])));
        assert!(!supports(&config("cargo", &["build"])));
        assert!(supports(&config("go", &["test", "./..."])));
        assert!(supports(&config("go", &["run", "."])));
        assert!(supports(&config("deno", &["task", "test"])));
        assert!(!supports(&config("deno", &["fmt"])));
        assert!(!supports(&config("go", &["build", "."])));
        assert!(supports(&config("python3.12", &["main.py"])));
        assert!(supports(&config("mvnw.cmd", &["verify"])));
        assert!(!supports(&config("make", &["all"])));
        assert!(supports(&config("dotnet", &["test", "a.csproj"])));
        assert!(!supports(&config("dotnet", &["run"])));
        let phpunit = |command: &str, args: &[&str]| RunConfig { kind: "phpunit".into(), ..config(command, args) };
        assert!(supports(&phpunit("vendor/bin/pest", &[])));
        assert!(supports(&phpunit("php", &["vendor/bin/phpunit", "tests/ATest.php"])));
        assert!(!supports(&phpunit("composer", &["test"])));
    }

    #[test]
    fn narrow_coverage_keeps_file_names_and_both_rates() {
        let compact = compact_metrics(px(276.), true);
        assert!(compact);
        assert!(px(276.) - metric_width(compact) * 2. >= px(144.));
        assert_eq!(metric_text(32, 34, compact), "94%");
        assert_eq!(metric_text(1, 300, compact), "<1%");
        assert_eq!(metric_text(0, 0, compact), "n/a");
        assert_eq!(metric_text(32, 34, compact_metrics(px(276.), false)), "94% (32/34)");
        assert_eq!(metric_text(7, 8, compact_metrics(px(480.), true)), "87% (7/8)");
    }

    #[test]
    fn percentages_floor_and_show_their_counts() {
        assert_eq!(format_percent(17, 20), "85% (17/20)");
        assert_eq!(format_percent(29, 100), "29% (29/100)");
        assert_eq!(format_percent(1, 300), "<1% (1/300)");
        assert_eq!(format_percent(0, 0), "n/a");
    }

    #[test]
    fn the_tree_compacts_single_folders_and_sums_its_files() {
        let files = [
            file("/p/src/main/java/shop/A.java", 3, 4),
            file("/p/src/main/java/shop/b/B.java", 1, 4),
            file("/elsewhere/C.java", 0, 2),
        ];
        let nodes = tree(&files, Path::new("/p"), Filter::default());
        assert_eq!(nodes.len(), 2);
        let shop = &nodes[0];
        assert_eq!((shop.name.as_str(), shop.lines), ("src/main/java/shop", (4, 8)));
        assert_eq!(shop.path, PathBuf::from("/p/src/main/java/shop"));
        let names: Vec<_> = shop.children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["A.java", "b"]);
        assert_eq!(nodes[1].name, "elsewhere");

        let mut sorted = nodes.clone();
        sort(&mut sorted, SortKey::Lines, true);
        assert_eq!(sorted[0].name, "elsewhere", "0% first");
        sort(&mut sorted[0..1], SortKey::Name, false);
        let open: HashSet<PathBuf> = [PathBuf::from("/p/src/main/java/shop")].into();
        let shown = rows(&nodes, &open);
        assert_eq!(
            shown.iter().map(|r| (r.depth, r.name.as_str())).collect::<Vec<_>>(),
            [(0, "src/main/java/shop"), (1, "A.java"), (1, "b"), (0, "elsewhere")]
        );
    }

    #[test]
    fn filters_drop_files_and_empty_folders_but_keep_the_sums() {
        let files = [file("/p/src/a/x.rs", 1, 2), file("/p/src/b.rs", 3, 3), file("/p/done/d.rs", 4, 4)];
        let names = |nodes: &[CovNode]| nodes.iter().map(|n| n.name.clone()).collect::<Vec<_>>();
        let hidden = tree(&files, Path::new("/p"), Filter { hide_covered: true, modified: None });
        assert_eq!(names(&hidden), ["src/a"]);
        let modified = HashSet::from([PathBuf::from("/p/src/b.rs"), PathBuf::from("/p/gone.rs")]);
        let only = tree(&files, Path::new("/p"), Filter { hide_covered: false, modified: Some(&modified) });
        assert_eq!(names(&only), ["src"]);
        assert_eq!((names(&only[0].children), only[0].lines), (vec!["b.rs".to_owned()], (4, 5)));
        assert!(tree(&files, Path::new("/p"), Filter { hide_covered: true, modified: Some(&modified) }).is_empty());
    }

    #[test]
    fn a_line_is_partial_when_a_branch_is_missed() {
        let line =
            |hits, total, covered| LineCoverage { line: 0, hits, branches_total: total, branches_covered: covered };
        assert_eq!(line_state(&line(0, 0, 0)), LineState::Uncovered);
        assert_eq!(line_state(&line(3, 2, 1)), LineState::Partial);
        assert_eq!(line_state(&line(3, 2, 2)), LineState::Covered);
    }
}
