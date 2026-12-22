//! The Unit Tests tool window: the tests of the project's .NET test projects, listed without running them and grouped
//! project › namespace › class › test › case. Any node runs, debugs or covers through the project's `dotnet test`
//! configuration, and the last result of every .NET test run stays on its node.

use crate::backend::Backend;
use crate::ctxpop::{self, Row as MenuRow};
use crate::icons;
use crate::links::FileTarget;
use crate::run::{Run, TestsEnded};
use crate::testtree::{Results, Status, format_duration};
use crate::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{Pos, RequestId};
use ide_host::ops;
use ide_run::RunConfig;
use ide_run::dotnet_tests::{DiscoveredTest, DotnetTestDiscovery};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};

actions!(
    unittests,
    [ShowUnitTests, RunUnitTests, DebugUnitTests, RunUnitTestsWithCoverage, RefreshUnitTests, StopTestDiscovery]
);

type NodePath = Vec<String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Run,
    Debug,
    Coverage,
}

pub enum UnitTestsEvent {
    /// One run per project, started one after the other: they share the projects they reference.
    Run(VecDeque<RunConfig>),
    Debug(Box<RunConfig>),
    Coverage(Box<RunConfig>),
    Open(PathBuf, Option<Pos>),
    Tell(String),
}

impl EventEmitter<UnitTestsEvent> for UnitTestsPanel {}

/// A test project as its detected `dotnet test` configuration names it.
#[derive(Clone, Debug)]
pub struct Project {
    pub name: String,
    /// The project file, relative to the project folder.
    pub file: String,
    pub config: RunConfig,
    /// The test assembly; .NET test runs name their results by it.
    target: String,
    /// The build's errors when the project does not build.
    pub error: Option<String>,
    listing: bool,
}

/// `Ns.Outer+Inner` → `Ns`, `Outer`, `Inner`; the global namespace has no level of its own.
fn class_path(class: &str) -> Vec<String> {
    let outer = class.split('+').next().unwrap_or(class);
    let (namespace, classes) = match outer.rfind('.') {
        Some(dot) => (Some(&class[..dot]), &class[dot + 1..]),
        None => (None, class),
    };
    namespace.into_iter().chain(classes.split('+')).map(str::to_owned).collect()
}

fn test_path(project: &str, class: &str, method: &str, case: Option<&str>) -> NodePath {
    let mut path = vec![project.to_owned()];
    path.extend(class_path(class));
    path.push(method.to_owned());
    path.extend(case.filter(|c| *c != method).map(str::to_owned));
    path
}

/// The test projects among the detected configurations, one per project file.
fn projects_of(configs: &[RunConfig]) -> Vec<Project> {
    let mut seen = HashSet::new();
    let mut out: Vec<Project> = configs
        .iter()
        .filter(|c| c.kind == "dotnet-test" && c.detected)
        .filter_map(|c| {
            let file = c.extras.params.get("project")?.clone();
            let path = Path::new(&file);
            let project = path
                .extension()
                .is_some_and(|e| ["csproj", "fsproj", "vbproj"].iter().any(|p| e.eq_ignore_ascii_case(p)));
            let name = path.file_stem()?.to_string_lossy().into_owned();
            (project && seen.insert(file.clone())).then(|| Project {
                name,
                file,
                config: c.clone(),
                target: String::new(),
                error: None,
                listing: false,
            })
        })
        .collect();
    // Two projects of one name are told apart by their folders.
    let names: Vec<String> = out.iter().map(|p| p.name.clone()).collect();
    for p in &mut out {
        if names.iter().filter(|n| **n == p.name).count() > 1 {
            p.name.clone_from(&p.file);
        }
    }
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

/// What the window knows about the tests, apart from how it is drawn.
#[derive(Default)]
pub struct Tests {
    projects: Vec<Project>,
    results: Results,
    /// A test's node → its project file, class and method.
    methods: HashMap<NodePath, (String, String, String)>,
    /// The tests listed last, by project file.
    listed: HashMap<String, Vec<DiscoveredTest>>,
    /// What tests showed before a run marked them running.
    before: HashMap<NodePath, Option<Status>>,
}

/// The tests of a project, as (class, method); `None` for the whole project.
type Selected = Option<Vec<(String, String)>>;

impl Tests {
    fn set_projects(&mut self, mut projects: Vec<Project>) {
        for p in &mut projects {
            if let Some(old) = self.projects.iter().find(|o| o.file == p.file) {
                (p.target, p.error) = (old.target.clone(), old.error.clone());
            }
        }
        self.listed.retain(|file, _| projects.iter().any(|p| p.file == *file));
        self.projects = projects;
        self.rebuild();
    }

    /// `file` was listed: its tests, or why it does not build (its earlier tests stay then).
    fn set_listing(&mut self, file: &str, found: Result<DotnetTestDiscovery, String>) {
        let Some(project) = self.projects.iter_mut().find(|p| p.file == file) else { return };
        project.listing = false;
        match found {
            Ok(found) => {
                project.error = found.error;
                if project.error.is_none() {
                    project.target = found.target_path;
                    self.listed.insert(file.to_owned(), found.tests);
                }
            }
            Err(why) => project.error = Some(why),
        }
        self.rebuild();
    }

    /// Builds the tree from the listed tests and keeps what the previous one knew: results, output and the cases runs
    /// reported.
    fn rebuild(&mut self) {
        let old = std::mem::take(&mut self.results);
        self.methods.clear();
        for p in &self.projects {
            self.results.node(std::slice::from_ref(&p.name));
            let mut tests: Vec<&DiscoveredTest> = self.listed.get(&p.file).into_iter().flatten().collect();
            tests.sort_by(|a, b| (&a.class_name, &a.method, &a.case).cmp(&(&b.class_name, &b.method, &b.case)));
            for t in tests {
                let i = self.results.node(&test_path(&p.name, &t.class_name, &t.method, t.case.as_deref()));
                if let Some(file) = &t.file {
                    let target = FileTarget { path: file.clone(), line: t.line, col: None, by_name: false };
                    self.results.nodes[i].location = Some(target);
                }
                let method = (p.file.clone(), t.class_name.clone(), t.method.clone());
                self.methods.insert(test_path(&p.name, &t.class_name, &t.method, None), method);
            }
        }
        for n in old.nodes {
            // A case a run reported stays under its test; anything else must have been listed again.
            let parent = &n.path[..n.path.len().saturating_sub(1)];
            if self.results.find(&n.path).is_none() && !self.methods.contains_key(parent) {
                continue;
            }
            let i = self.results.node(&n.path);
            let next = &mut self.results.nodes[i];
            (next.own, next.ms, next.output) = (n.own, n.ms, n.output);
            if next.location.is_none() {
                next.location = n.location;
            }
        }
    }

    /// The tests below `paths` by project, as (class, method); `None` for a whole project.
    fn selection(&self, paths: &[NodePath]) -> Vec<(&Project, Selected)> {
        let mut out: Vec<(&Project, Selected)> = Vec::new();
        for path in paths {
            let Some(project) = path.first().and_then(|n| self.projects.iter().find(|p| p.name == *n)) else {
                continue;
            };
            let at = out.iter().position(|(p, _)| p.file == project.file).unwrap_or_else(|| {
                out.push((project, Some(Vec::new())));
                out.len() - 1
            });
            if path.len() == 1 {
                out[at].1 = None;
            }
            let Some(names) = &mut out[at].1 else { continue };
            // A case reruns its test, as in the Run window.
            let mut below: Vec<(&NodePath, (String, String))> = self
                .methods
                .iter()
                .filter(|(m, _)| m.starts_with(path) || path.starts_with(m))
                .map(|(m, (_, class, method))| (m, (class.clone(), method.clone())))
                .collect();
            below.sort();
            for (_, name) in below {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        out.retain(|(_, names)| names.as_ref().is_none_or(|n| !n.is_empty()));
        out
    }

    /// The runs of the tests below `paths`, or of every test without any.
    fn runs(&self, paths: &[NodePath]) -> Vec<RunConfig> {
        let all: Vec<NodePath> = self.projects.iter().map(|p| vec![p.name.clone()]).collect();
        let chosen = self.selection(if paths.is_empty() { &all } else { paths });
        let config = |(project, names): (&Project, Option<Vec<(String, String)>>)| {
            let Some(names) = names else { return Some(project.config.clone()) };
            let failed: Vec<NodePath> =
                names.iter().map(|(class, method)| vec![String::new(), class.clone(), method.clone()]).collect();
            let args = crate::dotnettests::rerun_args(&project.config.args, &failed.iter().collect::<Vec<_>>())?;
            let title = match names.as_slice() {
                [(_, method)] => method.clone(),
                _ => crate::locale::message("{n} tests", "n", &names.len().to_string()),
            };
            let keys: Vec<String> = names.iter().map(|(class, method)| format!("{class}.{method}")).collect();
            Some(RunConfig {
                id: format!("unitTests:{}:{}", project.file, keys.join("|")),
                name: format!("{}: {title}", project.name),
                args,
                detected: false,
                ..project.config.clone()
            })
        };
        chosen.into_iter().filter_map(config).collect()
    }

    /// Marks the tests below `paths` (all without any) running until their run ends.
    fn mark_running(&mut self, paths: &[NodePath]) {
        let methods: Vec<NodePath> = self
            .methods
            .keys()
            .filter(|m| paths.is_empty() || paths.iter().any(|p| m.starts_with(p) || p.starts_with(m)))
            .cloned()
            .collect();
        for method in methods {
            let Some(i) = self.results.find(&method) else { continue };
            let children = self.results.nodes[i].children.clone();
            for leaf in if children.is_empty() { vec![i] } else { children } {
                let node = &mut self.results.nodes[leaf];
                self.before.entry(node.path.clone()).or_insert(node.own);
                node.own = Some(Status::Running);
            }
        }
    }

    /// Puts the results of a finished .NET test run on the nodes of its tests. A run without a report changes nothing
    /// but takes back the running marks of its project.
    pub fn apply_run(&mut self, config: &RunConfig, ended: &Results) {
        let of_run = config.extras.params.get("project").and_then(|f| self.projects.iter().find(|p| p.file == *f));
        let of_run = of_run.map(|p| (p.name.clone(), p.file.clone()));
        for leaf in ended.nodes.iter().filter(|n| n.children.is_empty() && n.path.len() >= 3) {
            let Some(own) = leaf.own.filter(|s| *s != Status::Running) else { continue };
            let assembly = leaf.path[0].as_str();
            let short = |name: &str| name.split(" (").next().unwrap_or(name).to_owned();
            let named = |same: &dyn Fn(&str) -> bool| {
                let known = self.projects.iter().filter(|p| !p.target.is_empty());
                known.clone().find(|p| same(&crate::dotnettests::assembly_name(&p.target)))
            };
            let project = named(&|n| n == assembly).or_else(|| named(&|n| short(n) == short(assembly)));
            let Some((name, file)) = project.map(|p| (p.name.clone(), p.file.clone())).or_else(|| of_run.clone())
            else {
                continue;
            };
            let (class, method, case) = (&leaf.path[1], &leaf.path[2], leaf.path.get(3));
            let at = test_path(&name, class, method, None);
            self.methods.entry(at.clone()).or_insert_with(|| (file, class.clone(), method.clone()));
            let i = self.results.node(&test_path(&name, class, method, case.map(String::as_str)));
            let node = &mut self.results.nodes[i];
            (node.own, node.ms, node.output) = (Some(own), leaf.ms, leaf.output.clone());
            if leaf.location.is_some() {
                node.location.clone_from(&leaf.location);
            }
            self.before.remove(&node.path);
            // A test that now reports cases was a single node before.
            if case.is_some()
                && let Some(m) = self.results.find(&at)
                && self.results.nodes[m].own == Some(Status::Running)
            {
                self.results.nodes[m].own = self.before.remove(&at).flatten();
            }
        }
        // Tests the run left out (it failed to build, or was stopped) show their earlier result again.
        let left: Vec<NodePath> = self
            .before
            .keys()
            .filter(|p| of_run.as_ref().is_none_or(|(name, _)| p.first() == Some(name)))
            .cloned()
            .collect();
        for path in left {
            let status = self.before.remove(&path).flatten();
            if let Some(i) = self.results.find(&path)
                && self.results.nodes[i].own == Some(Status::Running)
            {
                self.results.nodes[i].own = status;
            }
        }
    }

    /// The class of a class node, or of the test or case at `path`, and the test's method.
    fn declaration(&self, path: &[String]) -> Option<(String, Option<String>)> {
        if let Some((_, class, method)) = self.methods.iter().find(|(m, _)| path.starts_with(m)).map(|(_, t)| t) {
            return Some((class.clone(), Some(method.clone())));
        }
        // The class of a test below it, cut at this node's depth.
        let (_, inner, _) = self.methods.iter().find(|(m, _)| m.starts_with(path)).map(|(_, t)| t)?;
        let parts = class_path(inner);
        let cut = parts.len().checked_sub(path.len() - 1)?;
        let classes = inner.split('+').count();
        // A namespace node declares nothing.
        (cut < classes)
            .then(|| (inner.splitn(classes - cut + 1, '+').take(classes - cut).collect::<Vec<_>>().join("+"), None))
    }
}

/// The file below `dir` that declares `class` (and its `method`), and the line.
fn declared_in(dir: &Path, class: &str, method: Option<&str>) -> Option<(PathBuf, u32)> {
    let mut dirs = VecDeque::from([dir.to_owned()]);
    let wanted: Vec<&str> = std::iter::once(class).chain(method).collect();
    while let Some(dir) = dirs.pop_front() {
        let mut entries: Vec<_> = std::fs::read_dir(dir).ok()?.flatten().collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            // Links are not followed: they may lead back up.
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                if !name.starts_with('.') && name != "bin" && name != "obj" {
                    dirs.push_back(path);
                }
            } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("cs"))
                && let Ok(text) = std::fs::read_to_string(&path)
                && let Some(t) = crate::targets::find(&name, &text).into_iter().find(|t| t.path == wanted)
            {
                return Some((path, t.row));
            }
        }
    }
    None
}

/// Below this width the output stands under the tree.
const STACKED: Pixels = px(560.);

pub struct UnitTestsPanel {
    backend: Backend,
    run: Entity<Run>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    tests: Tests,
    /// Listed once since the project opened: test runs refresh the window from then on.
    loaded: bool,
    /// Stop was pressed before anything was listed.
    stopped: bool,
    /// A listing waits for the run configurations; whether it builds.
    waiting: Option<bool>,
    root: Option<PathBuf>,
    listing: Option<(Option<RequestId>, Task<()>)>,
    /// The nodes whose fold differs from the default one.
    folds: HashMap<NodePath, bool>,
    /// Expand All or Collapse All, until the next one.
    all: Option<bool>,
    selected: Vec<NodePath>,
    lead: Option<NodePath>,
    menu: Option<Point<Pixels>>,
    stacked: bool,
    _events: [Subscription; 2],
}

impl UnitTestsPanel {
    pub fn new(backend: Backend, run: Entity<Run>, cx: &mut Context<Self>) -> Self {
        let events = [
            cx.subscribe(&run, |this, _, _: &(), cx| this.configs_changed(cx)),
            cx.subscribe(&run, |this, _, ended: &TestsEnded, cx| this.run_ended(ended, cx)),
        ];
        Self {
            backend,
            run,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            tests: Tests::default(),
            loaded: false,
            stopped: false,
            waiting: None,
            root: None,
            listing: None,
            folds: HashMap::new(),
            all: None,
            selected: Vec::new(),
            lead: None,
            menu: None,
            stacked: false,
            _events: events,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn projects(&self) -> &[Project] {
        &self.tests.projects
    }

    pub fn discovering(&self) -> bool {
        self.listing.is_some() || self.waiting.is_some()
    }

    /// The visible rows: their names, depths and results.
    pub fn row_names(&self) -> Vec<(String, usize, Option<Status>)> {
        let r = &self.tests.results;
        self.rows().into_iter().map(|(i, d)| (r.nodes[i].name.clone(), d, r.status(i))).collect()
    }

    fn configs_changed(&mut self, cx: &mut Context<Self>) {
        let root = self.run.read(cx).root().map(Path::to_path_buf);
        if root != self.root {
            self.stop(cx);
            self.root = root;
            (self.tests, self.loaded, self.stopped) = (Tests::default(), false, false);
            (self.selected, self.lead, self.all) = (Vec::new(), None, None);
            self.folds.clear();
            cx.notify();
        }
        if self.run.read(cx).loaded()
            && let Some(refresh) = self.waiting.take()
        {
            self.discover(refresh, cx);
        }
    }

    /// The window shows for the first time in this project: it lists the tests, once the project is trusted.
    fn list_once(&self, cx: &mut Context<Self>) {
        let trusted = || self.backend.host.project(&self.backend.window).is_ok_and(|p| p.is_trusted());
        if !self.loaded && !self.stopped && !self.discovering() && trusted() {
            let panel = cx.weak_entity();
            cx.defer(move |cx| drop(panel.update(cx, |this, cx| this.discover(false, cx))));
        }
    }

    /// Lists the tests of every test project. A project whose test assembly is unchanged shows its last listing (kept
    /// across restarts) and one that was built since is listed again without building; `refresh` builds each first.
    pub fn discover(&mut self, refresh: bool, cx: &mut Context<Self>) {
        self.stop(cx);
        let run = self.run.read(cx);
        self.root = run.root().map(Path::to_path_buf);
        if !run.loaded() {
            self.waiting = Some(refresh);
            return cx.notify();
        }
        let mut projects = projects_of(run.configs());
        for p in &mut projects {
            p.listing = true;
        }
        self.loaded = true;
        self.tests.set_projects(projects);
        let files: Vec<(String, String)> = self
            .tests
            .projects
            .iter()
            .map(|p| (p.file.clone(), p.config.extras.params.get("framework").cloned().unwrap_or_default()))
            .collect();
        cx.notify();
        if files.is_empty() {
            return;
        }
        // One at a time: they build the projects they share.
        let task = cx.spawn(async move |this, cx| {
            for (file, framework) in files {
                let request = RequestId::next();
                let project = file.clone();
                let Ok(found) = this.update(cx, |this, cx| {
                    if let Some(listing) = &mut this.listing {
                        listing.0 = Some(request);
                    }
                    this.backend.call_trusted(cx, move |host, w| async move {
                        ops::run::run_dotnet_discover_tests(&host, &w, project, framework, refresh, request).await
                    })
                }) else {
                    return;
                };
                let found = found.await.map_err(|e| e.message);
                let listed = this.update(cx, |this, cx| {
                    this.tests.set_listing(&file, found);
                    cx.notify();
                });
                if listed.is_err() {
                    return;
                }
            }
            this.update(cx, |this, cx| {
                this.listing = None;
                cx.notify();
            })
            .ok();
        });
        self.listing = Some((None, task));
    }

    /// Stop Test Discovery.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.stopped = true;
        self.waiting = None;
        if let Some((Some(request), _)) = self.listing.take() {
            self.backend.host.cancel_request(request);
        }
        for p in &mut self.tests.projects {
            p.listing = false;
        }
        cx.notify();
    }

    fn run_ended(&mut self, ended: &TestsEnded, cx: &mut Context<Self>) {
        if !self.loaded {
            return;
        }
        self.tests.apply_run(&ended.config, &ended.feed.lock().unwrap().results);
        cx.notify();
        // The run built its project: tests added since are listed from the new assembly.
        if self.listing.is_none() {
            self.discover(false, cx);
        }
    }

    /// Runs, debugs or covers the selected tests, or all of them.
    pub fn start(&mut self, mode: Mode, cx: &mut Context<Self>) {
        let runs = self.tests.runs(&self.selected);
        if runs.is_empty() {
            return;
        }
        if mode != Mode::Run && runs.len() > 1 {
            let text = "Select the tests of one project to debug them or run them with coverage.";
            return cx.emit(UnitTestsEvent::Tell(text.into()));
        }
        if mode != Mode::Debug {
            self.tests.mark_running(&self.selected);
        }
        cx.emit(match mode {
            Mode::Run => UnitTestsEvent::Run(runs.into()),
            Mode::Debug => UnitTestsEvent::Debug(Box::new(runs.into_iter().next().unwrap())),
            Mode::Coverage => UnitTestsEvent::Coverage(Box::new(runs.into_iter().next().unwrap())),
        });
        cx.notify();
    }

    fn open(&self, i: usize, depth: usize) -> bool {
        let r = &self.tests.results;
        let by_default = || self.all.unwrap_or_else(|| depth < 3 || r.status(i) == Some(Status::Failed));
        self.folds.get(&r.nodes[i].path).copied().unwrap_or_else(by_default)
    }

    fn rows(&self) -> Vec<(usize, usize)> {
        let r = &self.tests.results;
        let mut out = Vec::new();
        let mut left: Vec<(usize, usize)> = r.roots.iter().rev().map(|&i| (i, 0)).collect();
        while let Some((i, depth)) = left.pop() {
            out.push((i, depth));
            if !r.nodes[i].children.is_empty() && self.open(i, depth) {
                left.extend(r.nodes[i].children.iter().rev().map(|&c| (c, depth + 1)));
            }
        }
        out
    }

    fn fold(&mut self, path: &NodePath, open: bool, cx: &mut Context<Self>) {
        self.folds.insert(path.clone(), open);
        cx.notify();
    }

    fn fold_all(&mut self, open: bool, cx: &mut Context<Self>) {
        self.folds.clear();
        self.all = Some(open);
        cx.notify();
    }

    /// Selects `path`: alone, with a toggled one kept (`toggle`), or everything from the last one to it (`range`).
    fn select(&mut self, path: NodePath, toggle: bool, range: bool, cx: &mut Context<Self>) {
        if toggle {
            match self.selected.iter().position(|s| *s == path) {
                Some(at) => drop(self.selected.remove(at)),
                None => self.selected.push(path.clone()),
            }
        } else if let Some(lead) = self.lead.clone().filter(|_| range) {
            let rows: Vec<NodePath> =
                self.rows().into_iter().map(|(i, _)| self.tests.results.nodes[i].path.clone()).collect();
            let at = |p: &NodePath| rows.iter().position(|r| r == p);
            if let (Some(a), Some(b)) = (at(&lead), at(&path)) {
                self.selected = rows[a.min(b)..=a.max(b)].to_vec();
            }
            cx.notify();
            return;
        } else {
            self.selected = vec![path.clone()];
        }
        self.lead = Some(path);
        cx.notify();
    }

    /// Selects the first visible row named `name`.
    pub fn select_name(&mut self, name: &str, cx: &mut Context<Self>) {
        let r = &self.tests.results;
        let found = self.rows().into_iter().map(|(i, _)| &r.nodes[i]).find(|n| n.name == name).map(|n| n.path.clone());
        if let Some(path) = found {
            self.select(path, false, false, cx);
        }
    }

    /// Opens the source of the test or class at `path`. VSTest names no files: the project's sources are searched.
    fn jump(&mut self, path: &NodePath, cx: &mut Context<Self>) {
        let Some(node) = self.tests.results.find(path).map(|i| &self.tests.results.nodes[i]) else { return };
        if let Some(at) = &node.location {
            let pos = Pos::new(at.line.unwrap_or(1).saturating_sub(1), 0);
            return cx.emit(UnitTestsEvent::Open(at.path.clone().into(), Some(pos)));
        }
        let project = self.tests.projects.iter().find(|p| Some(&p.name) == path.first());
        let (Some(root), Some(project)) = (&self.root, project) else { return };
        let file = root.join(&project.file);
        if path.len() == 1 {
            return cx.emit(UnitTestsEvent::Open(file, None));
        }
        let Some((class, method)) = self.tests.declaration(path) else { return };
        let name = path.last().cloned().unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let find = async move { declared_in(file.parent()?, &class, method.as_deref()) };
            let found = cx.background_executor().spawn(find).await;
            this.update(cx, |_, cx| {
                cx.emit(match found {
                    Some((path, row)) => UnitTestsEvent::Open(path, Some(Pos::new(row, 0))),
                    None => {
                        let text = "The source of '{name}' was not found.";
                        UnitTestsEvent::Tell(crate::locale::message(text, "name", &name))
                    }
                })
            })
            .ok();
        })
        .detach();
    }

    fn jump_to_lead(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.lead.clone() {
            self.jump(&path, cx);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows();
        let r = &self.tests.results;
        let at = rows.iter().position(|&(i, _)| Some(&r.nodes[i].path) == self.lead.as_ref());
        let path_at = |k: usize| rows.get(k).map(|&(i, _)| r.nodes[i].path.clone());
        let node = at.map(|k| (rows[k].0, self.open(rows[k].0, rows[k].1), !r.nodes[rows[k].0].children.is_empty()));
        let last = rows.len().saturating_sub(1);
        let next = match event.keystroke.key.as_str() {
            "up" => path_at(at.map_or(0, |k| k.saturating_sub(1))),
            "down" => path_at(at.map_or(0, |k| (k + 1).min(last))),
            "home" => path_at(0),
            "end" => path_at(last),
            "left" => match node {
                Some((i, true, true)) => {
                    let path = r.nodes[i].path.clone();
                    self.fold(&path, false, cx);
                    None
                }
                Some((i, ..)) if r.nodes[i].path.len() > 1 => {
                    Some(r.nodes[i].path[..r.nodes[i].path.len() - 1].to_vec())
                }
                _ => None,
            },
            "right" => match node {
                Some((i, false, true)) => {
                    let path = r.nodes[i].path.clone();
                    self.fold(&path, true, cx);
                    None
                }
                Some((_, true, true)) => path_at(at.map_or(0, |k| k + 1)),
                _ => None,
            },
            "enter" | "f4" => {
                self.jump_to_lead(cx);
                None
            }
            _ => return,
        };
        if let Some(path) = next {
            self.select(path.clone(), false, false, cx);
            let r = &self.tests.results;
            if let Some(k) = self.rows().iter().position(|&(i, _)| r.nodes[i].path == path) {
                self.scroll.scroll_to_item(k, ScrollStrategy::Nearest);
            }
        }
        cx.stop_propagation();
    }

    /// What the output pane shows for the selected node.
    pub fn output(&self) -> Vec<String> {
        let Some(path) = &self.lead else { return Vec::new() };
        if let [name] = path.as_slice()
            && let Some(error) = self.tests.projects.iter().find(|p| p.name == *name).and_then(|p| p.error.as_ref())
        {
            return error.lines().map(str::to_owned).collect();
        }
        self.tests.results.find(path).map(|i| self.tests.results.output(i)).unwrap_or_default()
    }

    fn row(&self, k: usize, i: usize, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let r = &self.tests.results;
        let node = &r.nodes[i];
        let project = self.tests.projects.iter().find(|t| depth == 0 && t.name == node.name);
        let failed = project.is_some_and(|t| t.error.is_some());
        let status = if project.is_some_and(|t| t.listing) {
            Some(Status::Running)
        } else if failed {
            Some(Status::Failed)
        } else {
            r.status(i)
        };
        let open = (!node.children.is_empty()).then(|| self.open(i, depth));
        let selected = self.selected.contains(&node.path);
        let (name, click, menu, fold) = (node.name.clone(), node.path.clone(), node.path.clone(), node.path.clone());
        div()
            .id(("unit-test", k))
            .debug_selector(move || format!("unit-test-{name}"))
            .w_full()
            .h(metrics::row())
            .pl(px(6. + 14. * depth as f32))
            .pr_2()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().id(("unit-test-fold", k)).size(px(14.)).flex_none().when_some(open, |d, open| {
                let icon = if open { "chevron-down" } else { "chevron-right" };
                d.child(icons::icon_tinted(icon, px(12.), Some(p.fg_muted), cx)).on_click(cx.listener(
                    move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.fold(&fold, !open, cx);
                    },
                ))
            }))
            .child(icons::icon(crate::testtree::TestPanel::status_icon(status), px(14.), cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(status == Some(Status::Skipped), |d| d.text_color(p.fg_muted))
                    .child(node.name.clone()),
            )
            .when(failed, |d| {
                d.child(div().flex_none().text_color(p.danger).child(crate::locale::text("build failed")))
            })
            .children(r.duration(i).map(|ms| div().flex_none().text_color(p.fg_muted).child(format_duration(ms))))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                if e.click_count() >= 2 {
                    return this.jump(&click, cx);
                }
                this.select(click.clone(), e.modifiers().secondary(cx), e.modifiers().shift, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if !this.selected.contains(&menu) {
                        this.select(menu.clone(), false, false, cx);
                    }
                    this.menu = Some(e.position);
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let button = |id: &'static str, icon: &'static str, tip: &'static str, enabled: bool, cx: &App| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
                .when(!enabled, |d| d.opacity(0.4))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip.to_owned()))
        };
        let any = !self.tests.projects.is_empty();
        let start = |id, icon, tip, mode, cx: &mut Context<Self>| {
            button(id, icon, tip, any, cx)
                .when(any, |d| d.on_click(cx.listener(move |this, _, _, cx| this.start(mode, cx))))
        };
        let discovering = self.discovering();
        div()
            .h(px(28.))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .px(px(8.))
            .border_b_1()
            .border_color(p.border)
            .child(start("unit-tests-run", "run", "Run Unit Tests", Mode::Run, cx))
            .child(start("unit-tests-debug", "debug", "Debug Unit Tests", Mode::Debug, cx))
            .child(start("unit-tests-coverage", "run-coverage", "Run Unit Tests with Coverage", Mode::Coverage, cx))
            .child(if discovering {
                button("unit-tests-stop", "stop", "Stop Test Discovery", true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
            } else {
                button("unit-tests-refresh", "refresh", "Refresh Unit Tests", true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.discover(true, cx)))
            })
            .child(
                button("unit-tests-expand", "expand-all", "Expand All", any, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.fold_all(true, cx))),
            )
            .child(
                button("unit-tests-collapse", "collapse-all", "Collapse All", any, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.fold_all(false, cx))),
            )
            .when(discovering, |d| {
                d.child(div().pl_2().text_color(p.fg_muted).child(crate::locale::text("Discovering tests\u{2026}")))
            })
    }

    fn menu(&self, at: Point<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        let rows = [
            MenuRow::item(0, "Run"),
            MenuRow::item(1, "Debug"),
            MenuRow::item(2, "Run with Coverage"),
            MenuRow::Sep,
            MenuRow::item(3, "Jump to Source").hint("F4"),
        ];
        let (pick, close) = (cx.entity(), cx.entity());
        ctxpop::menu(
            "unit-tests-menu",
            at,
            &rows,
            move |which| {
                let panel = pick.clone();
                Box::new(move |_, _, cx| {
                    panel.update(cx, |this, cx| {
                        this.menu = None;
                        match which {
                            0 => this.start(Mode::Run, cx),
                            1 => this.start(Mode::Debug, cx),
                            2 => this.start(Mode::Coverage, cx),
                            _ => this.jump_to_lead(cx),
                        }
                        cx.notify();
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify()
                })
            },
            cx,
        )
        .into_any_element()
    }
}

impl Render for UnitTestsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.list_once(cx);
        let p = *theme::palette(cx);
        let rows = self.rows();
        let tree = if rows.is_empty() {
            let text = if self.discovering() {
                "Discovering tests\u{2026}"
            } else if self.loaded {
                "No .NET test projects"
            } else {
                "No tests"
            };
            div()
                .debug_selector(|| "unit-tests-empty".into())
                .p(px(12.))
                .text_color(p.fg_muted)
                .child(crate::locale::text(text))
                .into_any_element()
        } else {
            uniform_list(
                "unit-tests-rows",
                rows.len(),
                cx.processor(move |this, range: Range<usize>, _, cx| {
                    let shown = range.filter_map(|k| rows.get(k).map(|&(i, depth)| (k, i, depth)));
                    shown.map(|(k, i, depth)| this.row(k, i, depth, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.scroll)
            .size_full()
            .into_any_element()
        };
        let lines = self.output();
        let output = if lines.is_empty() {
            let text = if self.lead.is_some() { "No output" } else { "Select a test to see its output" };
            div().p(px(12.)).text_color(p.fg_muted).child(crate::locale::text(text)).into_any_element()
        } else {
            div()
                .id("unit-tests-output")
                .debug_selector(|| "unit-tests-output".into())
                .size_full()
                .overflow_scroll()
                .p_2()
                .font_family(theme::CODE_FONT)
                .children(lines.into_iter().map(|l| div().whitespace_nowrap().child(l)))
                .into_any_element()
        };
        let (panel, stacked) = (cx.entity(), self.stacked);
        let measure = canvas(
            move |bounds, _, cx| {
                if (bounds.size.width < STACKED) != stacked {
                    panel.update(cx, |this, cx| {
                        this.stacked = !stacked;
                        cx.notify();
                    });
                }
            },
            |_, _, _, _| (),
        )
        .absolute()
        .size_full();
        div()
            .key_context("UnitTests")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(self.toolbar(cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .map(|d| if stacked { d.flex_col() } else { d.flex_row() })
                    .child(measure)
                    .child(div().flex_1().min_w_0().min_h_0().px(px(4.)).child(tree))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .border_color(p.border)
                            .map(|d| if stacked { d.border_t_1() } else { d.border_l_1() })
                            .child(output),
                    ),
            )
            .children(self.menu.map(|at| self.menu(at, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testtree::Event;
    use core::prelude::v1::test;

    fn config(project: &str) -> RunConfig {
        serde_json::from_value(serde_json::json!({
            "id": project, "name": project, "kind": "dotnet-test", "command": "dotnet", "args": ["test", project],
            "cwd": null, "env": {}, "detected": true, "isTest": true, "debugAdapter": "netcoredbg",
            "allowParallel": false, "params": { "project": project }
        }))
        .unwrap()
    }

    fn test(class: &str, method: &str, case: Option<&str>) -> DiscoveredTest {
        let case = case.map(str::to_owned);
        DiscoveredTest { class_name: class.into(), method: method.into(), case, ..Default::default() }
    }

    const CART: &str = "Cart.Tests/Cart.Tests.csproj";

    fn listed() -> Tests {
        let mut tests = Tests::default();
        tests.set_projects(projects_of(&[config("Zoo.Tests/Zoo.Tests.csproj"), config(CART), config(CART)]));
        let found = DotnetTestDiscovery {
            target_path: "/p/Cart.Tests/bin/Debug/net10.0/Cart.Tests.dll".into(),
            error: None,
            tests: vec![
                test("Shop.CartTests+Discounts", "Halves", None),
                test("Shop.CartTests", "Sums", None),
                test("Shop.CartTests", "Keeps", Some("Keeps(1)")),
            ],
        };
        tests.set_listing(CART, Ok(found));
        tests
    }

    fn path(names: &[&str]) -> NodePath {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn status(tests: &Tests, names: &[&str]) -> Option<Status> {
        tests.results.status(tests.results.find(&path(names)).expect("a node"))
    }

    fn ended(events: &[(&[&str], Status)]) -> Results {
        let mut r = Results::default();
        r.apply(events.iter().map(|(p, status)| Event::Result { path: path(p), status: *status, ms: None }).collect());
        r
    }

    #[test]
    fn listed_tests_become_a_tree_of_projects_namespaces_and_classes() {
        let tests = listed();
        let names: Vec<&str> = tests.projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Cart.Tests", "Zoo.Tests"]);
        for node in [
            &["Cart.Tests", "Shop", "CartTests", "Discounts", "Halves"][..],
            &["Cart.Tests", "Shop", "CartTests", "Keeps", "Keeps(1)"],
        ] {
            assert!(tests.results.find(&path(node)).is_some(), "{node:?}");
        }
        assert_eq!(class_path("Global"), ["Global"]);
        assert_eq!(class_path("A.B.C+D"), ["A.B", "C", "D"]);
    }

    #[test]
    fn a_node_runs_its_own_tests_and_a_project_all_of_them() {
        let tests = listed();
        let runs = tests.runs(&[path(&["Cart.Tests", "Shop", "CartTests", "Discounts"])]);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].args, ["test", CART, "--filter", "FullyQualifiedName=Shop.CartTests+Discounts.Halves"]);
        // A case runs its test.
        let case = tests.runs(&[path(&["Cart.Tests", "Shop", "CartTests", "Keeps", "Keeps(1)"])]);
        assert_eq!(case[0].args[3], "FullyQualifiedName=Shop.CartTests.Keeps");
        assert_eq!(tests.runs(&[path(&["Cart.Tests", "Shop"]), path(&["Cart.Tests"])])[0].args, ["test", CART]);
        assert_eq!(tests.runs(&[]).len(), 2);
    }

    #[test]
    fn a_run_leaves_its_results_and_a_run_that_did_not_report_takes_its_marks_back() {
        let mut tests = listed();
        let sums = ["Cart.Tests", "Shop", "CartTests", "Sums"];
        tests.mark_running(&[]);
        assert_eq!(status(&tests, &sums), Some(Status::Running));
        let assembly = "Cart.Tests (net10.0)";
        tests.apply_run(
            &config(CART),
            &ended(&[
                (&[assembly, "Shop.CartTests", "Sums"], Status::Passed),
                (&[assembly, "Shop.CartTests", "Keeps", "Keeps(2)"], Status::Failed),
            ]),
        );
        assert_eq!(status(&tests, &sums), Some(Status::Passed));
        assert_eq!(status(&tests, &["Cart.Tests", "Shop", "CartTests", "Keeps"]), Some(Status::Failed));
        assert_eq!(status(&tests, &["Cart.Tests", "Shop", "CartTests", "Discounts", "Halves"]), None);

        tests.mark_running(&[path(&sums)]);
        tests.apply_run(&config(CART), &Results::default());
        assert_eq!(status(&tests, &sums), Some(Status::Passed));

        // Listed again: results and the case only the run knew stay, tests that are gone do not.
        let found = DotnetTestDiscovery { tests: vec![test("Shop.CartTests", "Keeps", None)], ..Default::default() };
        tests.set_listing(CART, Ok(found));
        assert_eq!(status(&tests, &["Cart.Tests", "Shop", "CartTests", "Keeps", "Keeps(2)"]), Some(Status::Failed));
        assert!(tests.results.find(&path(&sums)).is_none());
    }

    #[test]
    fn the_source_of_a_test_and_of_a_nested_class_is_found() {
        let tests = listed();
        let at = |names: &[&str]| tests.declaration(&path(names));
        assert_eq!(at(&["Cart.Tests", "Shop"]), None);
        assert_eq!(at(&["Cart.Tests", "Shop", "CartTests"]), Some(("Shop.CartTests".into(), None)));
        assert_eq!(
            at(&["Cart.Tests", "Shop", "CartTests", "Discounts"]),
            Some(("Shop.CartTests+Discounts".into(), None))
        );
        assert_eq!(
            at(&["Cart.Tests", "Shop", "CartTests", "Keeps", "Keeps(1)"]),
            Some(("Shop.CartTests".into(), Some("Keeps".into())))
        );

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("obj")).unwrap();
        std::fs::create_dir_all(dir.path().join("Unit")).unwrap();
        let source = "namespace Shop;\npublic class CartTests\n{\n    [Fact]\n    public void Sums() { }\n}\n";
        std::fs::write(dir.path().join("obj/Copy.cs"), source).unwrap();
        std::fs::write(dir.path().join("Unit/CartTests.cs"), source).unwrap();
        let found = declared_in(dir.path(), "Shop.CartTests", Some("Sums"));
        assert_eq!(found, Some((dir.path().join("Unit/CartTests.cs"), 4)));
    }
}
