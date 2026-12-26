//! The Gradle tool window, as the web's `BuildToolView` (`GradleView`) and `build-tools/model.ts`: each linked build with
//! its projects (included builds nested under the project that includes them), their tasks by group, the dependencies the
//! build script declares and the Gradle run configurations of the build. A task runs in the Run window; the toolbar reloads
//! the build, links and unlinks builds, and keeps the Offline and Skip Tests toggles of the project.

use crate::backend::Backend;
use crate::icons;
use crate::plugins::buildtools::{self, BuildNode};
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_build::{BuildModel, BuildTool, GradleModel, GradleProject, GradleTask, SyncProgress};
use ide_core::{IdeEvent, RequestId};
use ide_host::ops::{self, Channel};
use ide_run::RunConfig;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

actions!(gradle, [ReloadGradle, ToggleGradleOffline, ToggleGradleSkipTests]);

/// The toggles of the Gradle tool window, kept per project like the web's `settings.gradle`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Options {
    pub offline: bool,
    pub skip_tests: bool,
}

const OPTIONS_KEY: &str = "gradle-options";

pub fn load_options(data: &Path, root: &Path) -> Options {
    let all: BTreeMap<String, Options> = crate::session::ui_load(data, OPTIONS_KEY).unwrap_or_default();
    all.get(&root.display().to_string()).copied().unwrap_or_default()
}

pub fn store_options(data: &Path, root: &Path, options: Options) {
    let mut all: BTreeMap<String, Options> = crate::session::ui_load(data, OPTIONS_KEY).unwrap_or_default();
    all.insert(root.display().to_string(), options);
    crate::session::ui_store(data, OPTIONS_KEY, &all);
}

/// What a row of the tree stands for; `build` and `project` index the models and their projects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Project { build: usize, project: usize },
    Tasks { build: usize, project: usize },
    Group { build: usize, project: usize, group: String },
    Task { build: usize, project: usize, task: String },
    Dependencies { build: usize, project: usize },
    Dependency { build: usize, project: usize, label: String },
    Runs { build: usize },
    Run { id: String },
}

#[derive(Clone, Debug)]
pub struct Row {
    pub key: String,
    pub depth: usize,
    pub node: Node,
    pub label: String,
    pub detail: Option<String>,
    pub icon: &'static str,
    pub expandable: bool,
}

/// Identity of a project within one independently linked build (`gradleProjectKey`).
pub fn project_key(build: &GradleModel, project: &GradleProject) -> String {
    format!("gradle:{}|{}", build.dir, project.path)
}

/// The open Dependencies nodes of `models` and the build scripts they list.
fn open_dependencies(models: &[GradleModel], open: &HashSet<String>, root: &Path) -> Vec<(String, PathBuf)> {
    models
        .iter()
        .flat_map(|m| m.projects.iter().map(move |p| (m, p)))
        .filter_map(|(m, p)| {
            let key = format!("{}:deps", project_key(m, p));
            Some((key, root.join(p.build_file.as_ref()?))).filter(|(key, _)| open.contains(key))
        })
        .collect()
}

fn parent_path(path: &str) -> &str {
    match path.rfind(':') {
        Some(0) | None => ":",
        Some(i) => &path[..i],
    }
}

/// Direct subprojects of `path` (`:a` and `:b` under `:`, `:a:x` under `:a`); an `include(":a:b")` without `:a` stands
/// under the root (`gradleSubprojects`). The root of an included build (`:lib`) stands under the root of the build that
/// includes it.
pub fn subprojects<'a>(model: &'a GradleModel, path: &str) -> Vec<(usize, &'a GradleProject)> {
    model
        .projects
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            if p.path == path || p.path == ":" {
                return false;
            }
            let parent = parent_path(&p.path);
            parent == path || (path == ":" && !model.projects.iter().any(|q| q.path == parent))
        })
        .collect()
}

/// The other projects of the build a bare task name typed at `project` reaches: those of the main build, from its root.
/// The projects of an included build run by their path only.
fn reached<'a>(model: &'a GradleModel, project: &GradleProject) -> impl Iterator<Item = &'a GradleProject> {
    let root = project.path == ":";
    model.projects.iter().filter(move |p| root && p.path != ":" && p.build.is_none())
}

/// Groups in alphabetical order with "other" last, tasks alphabetical (`gradleTaskGroups`). The root project lists
/// each task of the whole build once.
pub fn task_groups<'a>(model: &'a GradleModel, project: &'a GradleProject) -> Vec<(String, Vec<&'a GradleTask>)> {
    let mut groups: BTreeMap<String, Vec<&GradleTask>> = BTreeMap::new();
    let mut seen = HashSet::new();
    for t in project.tasks.iter().chain(reached(model, project).flat_map(|p| &p.tasks)) {
        if !seen.insert(t.name.as_str()) {
            continue;
        }
        let g = if t.group.is_empty() { "other".to_owned() } else { t.group.clone() };
        groups.entry(g).or_default().push(t);
    }
    let mut out: Vec<(String, Vec<&GradleTask>)> = groups.into_iter().collect();
    out.sort_by(|(a, _), (b, _)| match (a == "other", b == "other") {
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        _ => a.cmp(b),
    });
    for (_, tasks) in &mut out {
        tasks.sort_by(|a, b| a.name.cmp(&b.name));
    }
    out
}

/// Whether a change of `path` can leave the synced builds behind.
fn is_build_file(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let parent = |dir: &str| path.parent().is_some_and(|p| p.ends_with(dir));
    name.ends_with(".gradle")
        || name.ends_with(".gradle.kts")
        || name == "gradle.properties"
        || (parent("gradle") && name.ends_with(".versions.toml"))
}

/// The build and settings scripts of a build, relative to the project's root.
fn build_scripts(model: &GradleModel) -> impl Iterator<Item = PathBuf> {
    let settings = ["settings.gradle", "settings.gradle.kts"].map(|name| Path::new(&model.dir).join(name));
    settings.into_iter().chain(model.projects.iter().filter_map(|p| p.build_file.as_ref()).map(PathBuf::from))
}

fn root_project(model: &GradleModel) -> Option<usize> {
    model.projects.iter().position(|p| p.path == ":").or((!model.projects.is_empty()).then_some(0))
}

/// The Gradle configurations of `build`: those whose folder is inside it and not inside a nested linked build
/// (`gradleRunConfigs`).
pub fn run_configs<'a>(
    build: usize,
    models: &[GradleModel],
    configs: &'a [RunConfig],
    root: &Path,
) -> Vec<&'a RunConfig> {
    let absolute = |dir: &str| ide_core::host_path::join(root, dir);
    configs
        .iter()
        .filter(|c| c.kind == "gradle")
        .filter(|c| {
            let cwd = absolute(c.cwd.as_ref().map(|p| p.0.to_string_lossy().into_owned()).as_deref().unwrap_or(""));
            let owner = models
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    std::iter::once(m.dir.as_str())
                        .chain(m.projects.iter().map(|p| p.dir.as_str()))
                        .any(|dir| cwd.starts_with(absolute(dir)))
                })
                .max_by_key(|(_, m)| absolute(&m.dir).components().count());
            owner.is_some_and(|(i, _)| i == build)
        })
        .collect()
}

/// The rows on screen: the projects of each build, with what is under each open row.
pub fn rows(
    models: &[GradleModel],
    configs: &[RunConfig],
    root: &Path,
    open: &HashSet<String>,
    dependencies: &HashMap<String, Vec<String>>,
) -> Vec<Row> {
    let mut out = Vec::new();
    for (b, model) in models.iter().enumerate() {
        if let Some(p) = root_project(model) {
            project_rows(&mut out, models, configs, root, open, dependencies, b, p, 0);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn project_rows(
    out: &mut Vec<Row>,
    models: &[GradleModel],
    configs: &[RunConfig],
    root: &Path,
    open: &HashSet<String>,
    dependencies: &HashMap<String, Vec<String>>,
    b: usize,
    p: usize,
    depth: usize,
) {
    let model = &models[b];
    let project = &model.projects[p];
    let key = project_key(model, project);
    let included = project.build.as_ref().is_some_and(|build| *build == project.path);
    let detail = if included {
        Some("included build".to_owned())
    } else if project.path == ":" && !model.dir.is_empty() {
        Some(model.dir.clone())
    } else {
        None
    };
    out.push(Row {
        key: key.clone(),
        depth,
        node: Node::Project { build: b, project: p },
        label: project.name.clone(),
        detail,
        icon: if included { "toolwindow-gradle" } else { "file-gradle" },
        expandable: true,
    });
    if !open.contains(&key) {
        return;
    }
    let depth = depth + 1;
    let tasks_key = format!("{key}:tasks");
    out.push(Row {
        key: tasks_key.clone(),
        depth,
        node: Node::Tasks { build: b, project: p },
        label: "Tasks".into(),
        detail: None,
        icon: "folder",
        expandable: !project.tasks.is_empty() || reached(model, project).any(|p| !p.tasks.is_empty()),
    });
    if open.contains(&tasks_key) {
        for (group, tasks) in task_groups(model, project) {
            let group_key = format!("{tasks_key}:{group}");
            out.push(Row {
                key: group_key.clone(),
                depth: depth + 1,
                node: Node::Group { build: b, project: p, group: group.clone() },
                label: group.clone(),
                detail: None,
                icon: "folder",
                expandable: true,
            });
            if open.contains(&group_key) {
                for t in tasks {
                    out.push(Row {
                        key: format!("{group_key}:{}", t.name),
                        depth: depth + 2,
                        node: Node::Task { build: b, project: p, task: t.name.clone() },
                        label: t.name.clone(),
                        detail: t.description.clone(),
                        icon: "build-task",
                        expandable: false,
                    });
                }
            }
        }
    }
    if project.build_file.is_some() {
        let deps_key = format!("{key}:deps");
        let deps = dependencies.get(&deps_key);
        out.push(Row {
            key: deps_key.clone(),
            depth,
            node: Node::Dependencies { build: b, project: p },
            label: "Dependencies".into(),
            detail: None,
            icon: "folder-library",
            expandable: deps.is_none_or(|d| !d.is_empty()),
        });
        if open.contains(&deps_key) {
            for (i, label) in deps.into_iter().flatten().enumerate() {
                out.push(Row {
                    key: format!("{deps_key}:{i}"),
                    depth: depth + 1,
                    node: Node::Dependency { build: b, project: p, label: label.clone() },
                    label: label.clone(),
                    detail: None,
                    icon: "folder-library",
                    expandable: false,
                });
            }
        }
    }
    if project.path == ":" {
        let runs = run_configs(b, models, configs, root);
        if !runs.is_empty() {
            let runs_key = format!("{key}:runs");
            out.push(Row {
                key: runs_key.clone(),
                depth,
                node: Node::Runs { build: b },
                label: "Run Configurations".into(),
                detail: None,
                icon: "folder",
                expandable: true,
            });
            if open.contains(&runs_key) {
                for c in runs {
                    out.push(Row {
                        key: format!("{runs_key}:{}", c.id),
                        depth: depth + 1,
                        node: Node::Run { id: c.id.clone() },
                        label: c.name.clone(),
                        detail: None,
                        icon: "build-task",
                        expandable: false,
                    });
                }
            }
        }
    }
    for (s, _) in subprojects(model, &project.path) {
        project_rows(out, models, configs, root, open, dependencies, b, s, depth);
    }
}

/// Every key that can be opened, for Expand All.
pub fn all_keys(models: &[GradleModel], configs: &[RunConfig], root: &Path) -> HashSet<String> {
    let mut open = HashSet::new();
    loop {
        let before = open.len();
        for row in rows(models, configs, root, &open, &HashMap::new()) {
            if row.expandable && !matches!(row.node, Node::Dependencies { .. }) {
                open.insert(row.key);
            }
        }
        if open.len() == before {
            return open;
        }
    }
}

/// `:app:test` for a task of `:app`, `:test` for one of the root project: a bare `test` would also run the
/// subprojects' tasks of that name (`gradleTaskPath`).
pub fn task_path(project: &GradleProject, task: &str) -> String {
    if project.path == ":" { format!(":{task}") } else { format!("{}:{task}", project.path) }
}

/// Whether one of the builds has a task named `test`: `-x test` fails a build without one (`gradleHasTestTask`).
pub fn has_test_task(models: &[GradleModel]) -> bool {
    models.iter().any(|m| m.projects.iter().any(|p| p.tasks.iter().any(|t| t.name == "test")))
}

/// Whether the command line already excludes the `test` task (`-x test`, `-xtest`, `--exclude-task test`).
fn excludes_test(args: &[String]) -> bool {
    args.iter().enumerate().any(|(i, a)| {
        let value = if a == "-x" || a == "--exclude-task" {
            args.get(i + 1).map(String::as_str)
        } else if let Some(v) = a.strip_prefix("--exclude-task=") {
            Some(v)
        } else {
            a.strip_prefix("-x")
        };
        value == Some("test")
    })
}

/// The configuration that runs `tasks` of `project` (`gradleTaskConfig`): task names are made project paths, Offline adds
/// `--offline` and Skip Tests `-x test`.
pub fn task_config(
    root: &Path,
    model: &GradleModel,
    project: &GradleProject,
    tasks: &[String],
    options: Options,
    has_test: bool,
) -> RunConfig {
    let mut args: Vec<String> = tasks
        .iter()
        .map(|t| if t.starts_with('-') || t.starts_with(':') { t.clone() } else { task_path(project, t) })
        .collect();
    if options.offline && !args.iter().any(|a| a == "--offline") {
        args.push("--offline".into());
    }
    if options.skip_tests && has_test && !excludes_test(tasks) {
        args.extend(["-x".into(), "test".into()]);
    }
    let names: Vec<&str> = tasks.iter().filter(|t| !t.starts_with('-')).map(String::as_str).collect();
    let is_test = !options.skip_tests
        && names.iter().any(|t| {
            let last = t.rsplit(':').next().unwrap_or(t);
            matches!(last, "test" | "check" | "build" | "integrationTest")
        });
    let id = serde_json::to_string(&[&model.dir, &project.path]).unwrap_or_default();
    RunConfig {
        id: format!("gradle:task:{id}:{}", tasks.join(" ")),
        name: format!("{} [{}]", project.name, names.join(",")),
        kind: "gradle".into(),
        command: if model.command.is_empty() { "gradle".into() } else { model.command.clone() },
        args,
        cwd: Some(root.join(&model.dir).into()),
        env: BTreeMap::new(),
        detected: false,
        is_test,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// The configuration of a task row: a task of the root project that other projects of the build have too runs in all of
/// them, by its bare name.
fn row_config(
    root: &Path,
    model: &GradleModel,
    project: &GradleProject,
    task: String,
    options: Options,
    has_test: bool,
) -> RunConfig {
    let shared = reached(model, project).any(|p| p.tasks.iter().any(|t| t.name == task));
    let mut config = task_config(root, model, project, std::slice::from_ref(&task), options, has_test);
    if shared && let Some(first) = config.args.first_mut() {
        *first = task;
    }
    config
}

/// A saved configuration started from the tree, with the toggles applied (`withGradleOptions`).
pub fn with_options(mut config: RunConfig, options: Options, has_test: bool) -> RunConfig {
    if options.offline && !config.args.iter().any(|a| a == "--offline") {
        config.args.push("--offline".into());
    }
    if options.skip_tests && has_test && !excludes_test(&config.args) {
        config.args.extend(["-x".into(), "test".into()]);
    }
    config
}

/// What the Dependencies node of a project lists: the coordinates its build script declares and its catalog aliases.
pub fn declared_dependencies(build_file: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(build_file) else { return Vec::new() };
    let properties = ide_build::gradle::script_properties(&text);
    let mut out: Vec<String> = ide_build::gradle::script_dependencies(&text, &properties)
        .into_iter()
        .map(|(g, a, v)| format!("{g}:{a}:{v}"))
        .collect();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("//") {
            continue;
        }
        let Some(open) = line.find('(') else { continue };
        let config = &line[..open];
        if config.is_empty()
            || !config.chars().all(|c| c.is_ascii_alphanumeric())
            || !config.ends_with(char::is_alphabetic)
        {
            continue;
        }
        let inner = line[open + 1..].trim_start();
        let inner = inner.strip_prefix("platform(").unwrap_or(inner);
        if let Some(alias) = inner.strip_prefix("libs.") {
            let alias: String =
                alias.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_')).collect();
            if !alias.is_empty() {
                out.push(format!("libs.{alias}"));
            }
        } else if let Some(rest) = inner.strip_prefix("project(") {
            let path: String = rest
                .trim_start_matches(['"', '\'', ':'])
                .chars()
                .take_while(|c| !matches!(c, '"' | '\'' | ')'))
                .collect();
            out.push(format!("project :{path}"));
        }
    }
    let mut seen = HashSet::new();
    out.retain(|d| seen.insert(d.clone()));
    out
}

enum Sync {
    Idle,
    Running { request: RequestId, message: String },
}

pub struct GradlePanel {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    root: Option<PathBuf>,
    models: Vec<GradleModel>,
    loaded: bool,
    open: HashSet<String>,
    selected: Option<String>,
    dependencies: HashMap<String, Vec<String>>,
    options: Options,
    sync: Sync,
    error: Option<String>,
    output: Entity<crate::syncoutput::SyncOutput>,
    load_changes: Entity<crate::loadchanges::LoadChanges>,
    menu: Option<(String, Point<Pixels>)>,
    focus: FocusHandle,
    _events: Subscription,
}

const MENU_RUN: usize = 0;
const MENU_EDIT: usize = 1;
const MENU_OPEN: usize = 2;
const MENU_RELOAD: usize = 3;
const MENU_UNLINK: usize = 4;
const MENU_ANALYZE: usize = 5;

impl GradlePanel {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        backend: Backend,
        load_changes: Entity<crate::loadchanges::LoadChanges>,
        cx: &mut Context<Self>,
    ) -> Self {
        let events =
            cx.subscribe(&backend.events.clone(), |this, _, event: &crate::backend::BackendEvent, cx| match event {
                crate::backend::BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. }) => this.load(cx),
                crate::backend::BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. })
                    if created.iter().chain(modified).chain(removed).any(|p| is_build_file(p)) =>
                {
                    this.load(cx)
                }
                crate::backend::BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) => cx.notify(),
                _ => {}
            });
        let output = cx.new(|_| crate::syncoutput::SyncOutput::new());
        // Its close button changes the toolbar.
        cx.observe(&output, |_, _, cx| cx.notify()).detach();
        Self {
            workspace,
            backend,
            root: None,
            models: Vec::new(),
            loaded: false,
            open: HashSet::new(),
            selected: None,
            dependencies: HashMap::new(),
            options: Options::default(),
            sync: Sync::Idle,
            error: None,
            output,
            load_changes,
            menu: None,
            focus: cx.focus_handle(),
            _events: events,
        }
    }

    /// The project is open: reads its builds and its toggles.
    pub fn project_opened(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.options = load_options(&self.backend.dirs.data, &root);
        self.root = Some(root);
        self.models.clear();
        self.open.clear();
        self.dependencies.clear();
        self.loaded = false;
        self.load(cx);
    }

    /// The project became trusted: its builds can be read now.
    pub fn trusted(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.load(cx);
    }

    pub fn options(&self) -> Options {
        Options { offline: self.options.offline || self.offline_setting(), ..self.options }
    }

    pub fn models(&self) -> &[GradleModel] {
        &self.models
    }

    /// What the build tool printed during the last reload.
    pub fn output(&self) -> &Entity<crate::syncoutput::SyncOutput> {
        &self.output
    }

    pub fn is_syncing(&self) -> bool {
        matches!(self.sync, Sync::Running { .. })
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The labels of the rows on screen, indented by two spaces a level.
    pub fn visible_rows(&self, cx: &App) -> Vec<String> {
        self.rows(cx).iter().map(|r| format!("{}{}", "  ".repeat(r.depth), r.label)).collect()
    }

    /// The key of the row of `task` of the project at `gradle_path`, once it is on screen.
    pub fn task_key(&self, gradle_path: &str, task: &str, cx: &App) -> Option<String> {
        self.rows(cx).into_iter().find_map(|r| match &r.node {
            Node::Task { build, project, task: t }
                if t == task && self.models[*build].projects[*project].path == gradle_path =>
            {
                Some(r.key)
            }
            _ => None,
        })
    }

    fn configs(&self, cx: &App) -> Vec<RunConfig> {
        self.workspace
            .upgrade()
            .map(|w| w.read(cx).run_bar().read(cx).run().read(cx).configs().to_vec())
            .unwrap_or_default()
    }

    pub fn rows(&self, cx: &App) -> Vec<Row> {
        let root = self.root.clone().unwrap_or_default();
        rows(&self.models, &self.configs(cx), &root, &self.open, &self.dependencies)
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        if self.root.is_none() {
            return;
        }
        let task = self.backend.call_trusted(cx, |host, w| async move { ops::build::build_model(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                match found {
                    Ok(model) => this.set_model(model, cx),
                    Err(e) if this.models.is_empty() => this.error = Some(e.message),
                    Err(_) => {}
                }
                this.loaded = true;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Tells the editors which build scripts offer Load Gradle Changes.
    fn publish_stale(&self, cx: &mut Context<Self>) {
        let Some(root) = &self.root else { return };
        let idle = !self.is_syncing();
        let stale = self.models.iter().filter(|m| idle && m.stale && m.synced_at.is_some());
        let files = stale.flat_map(|m| build_scripts(m).map(|f| (root.join(f), Some(m.dir.clone())))).collect();
        self.load_changes.update(cx, |c, cx| c.set(crate::loadchanges::LoadTool::Gradle, files, cx));
    }

    fn set_model(&mut self, model: BuildModel, cx: &mut Context<Self>) {
        let first = self.models.is_empty();
        self.models = model.gradle;
        self.error = self.models.iter().find_map(|m| m.sync_error.clone());
        self.dependencies.clear();
        // Dependencies nodes that stay open show the build scripts as they are now.
        if let Some(root) = &self.root {
            for (key, file) in open_dependencies(&self.models, &self.open, root) {
                self.dependencies.insert(key, declared_dependencies(&file));
            }
        }
        if first {
            // The roots of the builds start open, as in IDEA.
            for m in &self.models {
                if let Some(p) = root_project(m) {
                    self.open.insert(project_key(m, &m.projects[p]));
                }
            }
        }
        self.publish_stale(cx);
    }

    /// Reload Gradle Project: Gradle reads the builds again (`gradle.reload`); `build_dir` limits it to one build.
    pub fn reload(&mut self, build_dir: Option<String>, cx: &mut Context<Self>) {
        if self.is_syncing() {
            return;
        }
        let request = RequestId::next();
        let offline = self.options().offline;
        self.sync = Sync::Running { request, message: "Reloading Gradle project\u{2026}".into() };
        self.output.update(cx, |o, cx| o.clear(cx));
        self.publish_stale(cx);
        cx.notify();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<SyncProgress>();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(p) = rx.next().await {
                let alive = this
                    .update(cx, |this, cx| {
                        if let Some(line) = p.line {
                            this.output.update(cx, |o, cx| o.push(line, cx));
                        } else if let Sync::Running { message, .. } = &mut this.sync {
                            *message = p.message;
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let progress = Channel::new(move |p| {
                tx.unbounded_send(p).ok();
            });
            ops::build::build_sync(&host, &w, BuildTool::Gradle, request, offline, Vec::new(), build_dir, progress)
                .await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.sync = Sync::Idle;
                let cancelled = result.as_ref().is_err_and(|e| e.kind == ide_core::error::ErrorKind::Cancelled);
                match result {
                    Ok(model) => {
                        this.set_model(model, cx);
                        if let Some(run) = this.workspace.upgrade().map(|w| w.read(cx).run_bar().read(cx).run().clone())
                        {
                            let models = this.models.clone();
                            run.update(cx, |r, cx| r.set_kotlin(&models, cx));
                        }
                    }
                    Err(_) if cancelled => {}
                    Err(e) => this.error = Some(e.message),
                }
                if !cancelled {
                    crate::plugins::events::build_synced(&this.workspace, "gradle", this.error.is_none(), cx);
                }
                this.publish_stale(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn cancel_reload(&mut self, cx: &mut Context<Self>) {
        if let Sync::Running { request, .. } = self.sync {
            ops::project::cancel_request(&self.backend.host, request);
        }
        cx.notify();
    }

    /// Settings › Build Tools › Gradle › Offline work of the project.
    fn offline_setting(&self) -> bool {
        self.backend
            .host
            .project(&self.backend.window)
            .is_ok_and(|p| p.settings.effective().languages.java.gradle.offline)
    }

    /// Offline mode is the project's Offline work setting; the toggle this panel kept on its own before is folded
    /// into it the first time it changes.
    pub fn set_offline(&mut self, on: bool, cx: &mut Context<Self>) {
        self.options.offline = false;
        self.save_options(cx);
        if self.offline_setting() == on {
            return;
        }
        self.backend
            .call(cx, move |host, w| async move {
                use ide_workspace::SettingsScope::Project;
                ide_host::ops::project::settings_set(
                    &host,
                    &w,
                    Project,
                    "languages.java.gradle.offline".into(),
                    on.to_string(),
                )
                .map(drop)
            })
            .detach();
    }

    pub fn set_skip_tests(&mut self, on: bool, cx: &mut Context<Self>) {
        self.options.skip_tests = on;
        self.save_options(cx);
    }

    fn save_options(&mut self, cx: &mut Context<Self>) {
        if let Some(root) = &self.root {
            store_options(&self.backend.dirs.data, root, self.options);
        }
        cx.notify();
    }

    pub fn expand_all(&mut self, cx: &mut Context<Self>) {
        let root = self.root.clone().unwrap_or_default();
        self.open = all_keys(&self.models, &self.configs(cx), &root);
        cx.notify();
    }

    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.open.clear();
        cx.notify();
    }

    /// Opens or closes the row `key`; the Dependencies of a project are read from its build script when first opened.
    pub fn toggle(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.open.remove(key) {
            self.open.insert(key.to_owned());
            if let Some(Row { node: Node::Dependencies { build, project }, .. }) =
                self.rows(cx).into_iter().find(|r| r.key == key)
                && !self.dependencies.contains_key(key)
                && let Some(file) = self.build_file(build, project)
            {
                self.dependencies.insert(key.to_owned(), declared_dependencies(&file));
            }
        }
        cx.notify();
    }

    fn build_file(&self, build: usize, project: usize) -> Option<PathBuf> {
        let root = self.root.as_ref()?;
        let p = self.models.get(build)?.projects.get(project)?;
        Some(root.join(p.build_file.as_ref()?))
    }

    /// The configuration a row runs: a task, a task group's tasks are not run, a saved configuration with the toggles.
    pub fn config_of(&self, key: &str, cx: &App) -> Option<RunConfig> {
        self.config_with(key, true, cx)
    }

    /// `config_of`, optionally without the toggles added to a saved configuration (Edit must not persist them).
    fn config_with(&self, key: &str, options: bool, cx: &App) -> Option<RunConfig> {
        let row = self.rows(cx).into_iter().find(|r| r.key == key)?;
        let root = self.root.clone().unwrap_or_default();
        match row.node {
            Node::Task { build, project, task } => {
                let model = self.models.get(build)?;
                // `-x test` fails a build without a `test` task, whatever the other linked builds have.
                let has_test = has_test_task(std::slice::from_ref(model));
                Some(row_config(&root, model, model.projects.get(project)?, task, self.options(), has_test))
            }
            Node::Run { id } => {
                let configs = self.configs(cx);
                let config = configs.iter().find(|c| c.id == id)?.clone();
                let build = (0..self.models.len())
                    .find(|&b| run_configs(b, &self.models, &configs, &root).iter().any(|c| c.id == id));
                let has_test = match build {
                    Some(b) => has_test_task(&self.models[b..=b]),
                    None => has_test_task(&self.models),
                };
                Some(if options { with_options(config, self.options(), has_test) } else { config })
            }
            _ => None,
        }
    }

    /// Double-click or Run: the task (or configuration) of the row runs in the Run window.
    pub fn run_row(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(config) = self.config_of(key, cx) else { return };
        let Some(ws) = self.workspace.upgrade() else { return };
        let run = ws.read(cx).run_bar().read(cx).run().clone();
        run.update(cx, |r, cx| r.start(config, cx));
        ws.update(cx, |w, cx| w.show_tool(crate::workspace::ToolId::Run, cx));
    }

    /// Runs `line` (`build --info`) in the selected project, as Execute Gradle Task does.
    pub fn run_line(&mut self, line: &str, cx: &mut Context<Self>) {
        let tasks = crate::run::split_args(line);
        if tasks.is_empty() {
            return;
        }
        let (b, p) = self.selected_project(cx).unwrap_or((0, 0));
        let Some(model) = self.models.get(b) else { return };
        let Some(project) = model.projects.get(p) else { return };
        let root = self.root.clone().unwrap_or_default();
        let config =
            task_config(&root, model, project, &tasks, self.options(), has_test_task(std::slice::from_ref(model)));
        let Some(ws) = self.workspace.upgrade() else { return };
        let run = ws.read(cx).run_bar().read(cx).run().clone();
        run.update(cx, |r, cx| r.start(config, cx));
        ws.update(cx, |w, cx| w.show_tool(crate::workspace::ToolId::Run, cx));
    }

    fn selected_project(&self, cx: &App) -> Option<(usize, usize)> {
        let key = self.selected.as_ref()?;
        self.rows(cx).into_iter().find(|r| &r.key == key).and_then(|r| match r.node {
            Node::Project { build, project }
            | Node::Tasks { build, project }
            | Node::Group { build, project, .. }
            | Node::Task { build, project, .. }
            | Node::Dependencies { build, project }
            | Node::Dependency { build, project, .. } => Some((build, project)),
            Node::Runs { build } => Some((build, root_project(self.models.get(build)?)?)),
            Node::Run { .. } => None,
        })
    }

    /// Edit Run Configuration of a task: the Run/Debug Configurations dialog with a new Gradle configuration for it.
    pub fn edit_row(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut config) = self.config_with(key, false, cx) else { return };
        if !config.id.starts_with("user:") && config.id.starts_with("gradle:task:") {
            config.id = format!(
                "user:{:x}",
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
            );
        }
        let Some(ws) = self.workspace.upgrade() else { return };
        let bar = ws.read(cx).run_bar().clone();
        bar.update(cx, |b, cx| b.edit_with(config, window, cx));
    }

    /// Analyze Dependencies of the selected project, or of the first build's root project.
    pub fn analyze(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (build, project) = self
            .selected_project(cx)
            .or_else(|| self.models.first().and_then(root_project).map(|p| (0, p)))
            .unwrap_or((0, 0));
        self.analyze_project(build, project, window, cx);
    }

    /// Analyze Dependencies of the project at `gradle_path` (`:app`) of any linked build.
    pub fn analyze_path(&mut self, gradle_path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let found = self
            .models
            .iter()
            .enumerate()
            .find_map(|(b, m)| m.projects.iter().position(|p| p.path == gradle_path).map(|p| (b, p)));
        if let Some((build, project)) = found {
            self.analyze_project(build, project, window, cx);
        }
    }

    fn analyze_project(&mut self, build: usize, project: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(model) = self.models.get(build) else { return };
        let Some(p) = model.projects.get(project) else { return };
        let target = crate::depanalyzer::Target {
            build_dir: model.dir.clone(),
            gradle_path: p.path.clone(),
            name: p.name.clone(),
            configurations: p.resolvable_configurations.clone().unwrap_or_default(),
            offline: self.options().offline,
            build_file: p.build_file.clone(),
        };
        let Some(ws) = self.workspace.upgrade() else { return };
        ws.update(cx, |w, cx| w.open_dependency_analyzer(target, window, cx));
    }

    fn open_build_file(&mut self, build: usize, project: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.build_file(build, project) else { return };
        if let Some(ws) = self.workspace.upgrade() {
            ws.update(cx, |w, cx| w.open_file(file, None, window, cx));
        }
    }

    /// Link Gradle Project: a folder with a Gradle build is imported next to the others.
    pub fn link(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let path = dir.display().to_string();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::build::gradle_link_projects(&host, &w, vec![path]).await
        });
        self.apply_model(task, cx);
    }

    /// Unlink Gradle Project: the build is no longer imported; its files and saved configurations stay.
    pub fn unlink(&mut self, build: usize, cx: &mut Context<Self>) {
        let Some(model) = self.models.get(build) else { return };
        let root = self.root.clone().unwrap_or_default();
        let path = root.join(&model.dir).display().to_string();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::build::gradle_unlink_projects(&host, &w, vec![path]).await
        });
        self.apply_model(task, cx);
    }

    fn apply_model(&mut self, task: Task<ide_core::IdeResult<BuildModel>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(model) => this.set_model(model, cx),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn pick_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Link".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.link(path, cx)).ok();
            }
        })
        .detach();
    }

    fn on_menu(&mut self, id: usize, key: String, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let node = self.rows(cx).into_iter().find(|r| r.key == key).map(|r| r.node);
        match (id, node) {
            (id, _) if id >= buildtools::PLUGIN => {
                buildtools::run(id, self.build_node(&key, cx).as_ref(), &self.backend.clone(), window, cx)
            }
            (MENU_RUN, _) => self.run_row(&key, cx),
            (MENU_EDIT, _) => self.edit_row(&key, window, cx),
            (MENU_OPEN, Some(Node::Project { build, project })) => self.open_build_file(build, project, window, cx),
            (MENU_RELOAD, Some(Node::Project { build, .. })) => {
                let dir = self.models.get(build).map(|m| m.dir.clone());
                self.reload(dir, cx)
            }
            (MENU_UNLINK, Some(Node::Project { build, .. })) => self.unlink(build, cx),
            (MENU_ANALYZE, Some(Node::Project { build, project })) => self.analyze_project(build, project, window, cx),
            _ => {}
        }
        cx.notify();
    }

    fn menu_rows(&self, key: &str, cx: &App) -> Vec<crate::ctxpop::Row> {
        let mut rows = self.own_rows(key, cx);
        buildtools::extend_menu(&mut rows, self.build_node(key, cx).as_ref(), &self.backend, cx);
        rows
    }

    /// What plugins are told about the row `key`; `None` for run configurations, which have no project.
    pub fn build_node(&self, key: &str, cx: &App) -> Option<BuildNode> {
        let row = self.rows(cx).into_iter().find(|r| r.key == key)?;
        let (build, project, kind, name) = match row.node {
            Node::Project { build, project } => (build, project, "project", None),
            Node::Tasks { build, project } => (build, project, "tasks", Some("tasks".to_owned())),
            Node::Group { build, project, group } => (build, project, "taskGroup", Some(group)),
            Node::Task { build, project, .. } => (build, project, "task", Some(row.label)),
            Node::Dependencies { build, project } => (build, project, "dependencies", Some("dependencies".to_owned())),
            Node::Dependency { build, project, label } => (build, project, "dependency", Some(label)),
            Node::Runs { .. } | Node::Run { .. } => return None,
        };
        let (root, project) = (self.root.as_ref()?, self.models.get(build)?.projects.get(project)?);
        Some(BuildNode {
            tool: "gradle",
            kind,
            name: name.unwrap_or_else(|| project.name.clone()),
            project_dir: if project.dir.is_empty() { root.clone() } else { root.join(&project.dir) },
            project_file: project.build_file.as_ref().map(|f| root.join(f)),
            project_path: Some(project.path.clone()),
        })
    }

    fn own_rows(&self, key: &str, cx: &App) -> Vec<crate::ctxpop::Row> {
        use crate::ctxpop::Row as R;
        let Some(row) = self.rows(cx).into_iter().find(|r| r.key == key) else { return Vec::new() };
        match row.node {
            Node::Task { .. } | Node::Run { .. } => {
                vec![R::item(MENU_RUN, "Run"), R::item(MENU_EDIT, "Modify Run Configuration\u{2026}")]
            }
            Node::Project { build, project } => {
                let is_root = self.models.get(build).and_then(root_project) == Some(project);
                let mut rows =
                    vec![R::item(MENU_OPEN, "Open Gradle Config"), R::item(MENU_ANALYZE, "Analyze Dependencies")];
                if is_root {
                    rows.push(R::item(MENU_RELOAD, "Reload Gradle Project"));
                    rows.push(R::Sep);
                    rows.push(R::item(MENU_UNLINK, "Unlink Gradle Project"));
                }
                rows
            }
            _ => Vec::new(),
        }
    }

    fn row_element(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let key = row.key.clone();
        let selected = self.selected.as_deref() == Some(key.as_str());
        let open = self.open.contains(&key);
        let label = row.label.clone();
        let runnable = matches!(row.node, Node::Task { .. } | Node::Run { .. });
        let (k1, k2, k3, k4) = (key.clone(), key.clone(), key.clone(), key.clone());
        div()
            .id(SharedString::from(format!("gradle-row-{key}")))
            .debug_selector(move || format!("gradle-row-{label}"))
            .w_full()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * row.depth as f32))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().id(SharedString::from(format!("gradle-fold-{key}"))).size(px(14.)).flex_none().when(
                row.expandable,
                |d| {
                    d.child(icons::icon_tinted(
                        if open { "chevron-down" } else { "chevron-right" },
                        px(12.),
                        Some(p.fg_muted),
                        cx,
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle(&k1, cx);
                        cx.stop_propagation();
                    }))
                },
            ))
            .child(icons::icon(row.icon, metrics::ICON, cx))
            .child(div().flex_none().child(row.label.clone()))
            .children(
                row.detail
                    .clone()
                    .map(|d| div().truncate().text_color(p.fg_muted).text_size(metrics::fs_small()).child(d)),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.selected = Some(k2.clone());
                window.focus(&this.focus, cx);
                if e.click_count() >= 2 {
                    if runnable {
                        this.run_row(&k2, cx);
                    } else {
                        this.toggle(&k2, cx);
                    }
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.selected = Some(k3.clone());
                    if !this.menu_rows(&k3, cx).is_empty() {
                        this.menu = Some((k4.clone(), e.position));
                    }
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let at = self.selected.as_ref().and_then(|k| rows.iter().position(|r| &r.key == k));
        match e.keystroke.key.as_str() {
            "down" => {
                let next = at.map_or(0, |i| (i + 1).min(rows.len().saturating_sub(1)));
                self.selected = rows.get(next).map(|r| r.key.clone());
            }
            "up" => {
                let next = at.map_or(0, |i| i.saturating_sub(1));
                self.selected = rows.get(next).map(|r| r.key.clone());
            }
            "right" => {
                if let Some(r) = at.and_then(|i| rows.get(i)).filter(|r| r.expandable && !self.open.contains(&r.key)) {
                    let key = r.key.clone();
                    self.toggle(&key, cx);
                }
            }
            "left" => {
                if let Some(r) = at.and_then(|i| rows.get(i)) {
                    if self.open.contains(&r.key) {
                        let key = r.key.clone();
                        self.toggle(&key, cx);
                    } else if let Some(parent) = rows[..at.unwrap_or(0)].iter().rev().find(|p| p.depth < r.depth) {
                        self.selected = Some(parent.key.clone());
                    }
                }
            }
            "enter" => {
                if let Some(r) = at.and_then(|i| rows.get(i)) {
                    let key = r.key.clone();
                    if matches!(r.node, Node::Task { .. } | Node::Run { .. }) {
                        self.run_row(&key, cx);
                    } else {
                        self.toggle(&key, cx);
                    }
                }
            }
            _ => return,
        }
        let _ = window;
        cx.stop_propagation();
        cx.notify();
    }
}

impl Focusable for GradlePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for GradlePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let syncing = self.is_syncing();
        let options = self.options();
        let has_run = self.selected.as_ref().is_some_and(|k| self.config_of(k, cx).is_some());
        let node = self.selected.as_ref().and_then(|key| self.build_node(key, cx));
        let plugin_buttons = buildtools::toolbar("gradle", node.as_ref(), &self.backend, cx);
        let button = |id: &'static str, icon: &'static str, tip: &'static str, on: bool, enabled: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .when(on, |d| d.bg(p.selected))
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
                .when(!enabled, |d| d.opacity(0.4))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip.to_owned()))
        };
        let border = cx.theme().border;
        let sep = || div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(border);
        let output_open = self.output.read(cx).is_open();
        let toolbar = div()
            .flex_none()
            .h(px(28.))
            .px_1()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(if syncing {
                button("gradle-cancel", "stop", "Cancel Reload", false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_reload(cx)))
            } else {
                button("gradle-reload", "refresh", "Reload All Gradle Projects", false, self.root.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.reload(None, cx)))
            })
            .child(
                button("gradle-link", "plus", "Link Gradle Project\u{2026}", false, true)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_link(window, cx))),
            )
            .child(sep())
            .child(button("gradle-run", "run", "Run Gradle Task", false, has_run).when(has_run, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    if let Some(key) = this.selected.clone() {
                        this.run_row(&key, cx);
                    }
                }))
            }))
            .child(
                button("gradle-offline", "build-offline", "Toggle Offline Mode", options.offline, true)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_offline(!options.offline, cx))),
            )
            .child(
                button("gradle-skip-tests", "skip-tests", "Toggle 'Skip Tests' Mode", options.skip_tests, true)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_skip_tests(!options.skip_tests, cx))),
            )
            .child(
                button("gradle-analyze", "build-dependencies", "Analyze Dependencies", false, !self.models.is_empty())
                    .on_click(cx.listener(|this, _, window, cx| this.analyze(window, cx))),
            )
            .child(sep())
            .child(
                button("gradle-expand", "expand-all", "Expand All", false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.expand_all(cx))),
            )
            .child(
                button("gradle-collapse", "collapse-all", "Collapse All", false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
            )
            .child(button("gradle-output", "toolwindow-build", "Sync Output", output_open, true).on_click(cx.listener(
                |this, _, _, cx| {
                    this.output.update(cx, |o, cx| o.toggle(cx));
                    cx.notify();
                },
            )))
            .children(plugin_buttons);
        let banner = match &self.sync {
            Sync::Running { message, .. } => Some((message.clone(), false)),
            Sync::Idle => self.error.clone().map(|e| (e, true)),
        };
        let banner = banner.map(|(text, error)| {
            div()
                .id("gradle-banner")
                .debug_selector(|| "gradle-banner".into())
                .flex_none()
                .px_2()
                .py_1()
                .text_size(metrics::fs_small())
                .when(error, |d| d.text_color(p.danger))
                .when(!error, |d| d.text_color(p.fg_muted))
                .max_h(px(80.))
                .overflow_y_scroll()
                .child(text.lines().next().unwrap_or_default().to_owned())
        });
        let rows = self.rows(cx);
        let body = if rows.is_empty() {
            let text = if !self.loaded {
                "Loading\u{2026}"
            } else {
                "There are no linked Gradle projects. Use Link Gradle Project to import a build."
            };
            div().id("gradle-empty").p(px(12.)).text_color(p.fg_muted).child(text).into_any_element()
        } else {
            div()
                .id("gradle-rows")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(4.))
                .flex()
                .flex_col()
                .children(rows.iter().map(|r| self.row_element(r, cx)))
                .into_any_element()
        };
        let menu = self.menu.clone().map(|(key, at)| {
            let rows = self.menu_rows(&key, cx);
            let panel = cx.entity();
            let close = cx.entity();
            crate::ctxpop::menu(
                "gradle-menu",
                at,
                &rows,
                move |id| {
                    let (panel, key) = (panel.clone(), key.clone());
                    Box::new(move |_, window, cx| {
                        panel.update(cx, |this, cx| this.on_menu(id, key.clone(), window, cx))
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .id("gradle-panel")
            .key_context("GradlePanel")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &ReloadGradle, _, cx| this.reload(None, cx)))
            .on_action(cx.listener(|this, _: &ToggleGradleOffline, _, cx| {
                let on = !this.options().offline;
                this.set_offline(on, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleGradleSkipTests, _, cx| {
                let on = !this.options.skip_tests;
                this.set_skip_tests(on, cx)
            }))
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .children(banner)
            .child(body)
            .child(self.output.clone())
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn task(group: &str, name: &str) -> GradleTask {
        GradleTask { name: name.into(), group: group.into(), description: None }
    }

    fn project(path: &str, name: &str, build: Option<&str>) -> GradleProject {
        GradleProject {
            path: path.into(),
            name: name.into(),
            dir: name.into(),
            build_file: Some(format!("{name}/build.gradle.kts")),
            tasks: vec![task("verification", "test"), task("build", "build"), task("", "custom")],
            resolvable_configurations: None,
            build: build.map(Into::into),
            kotlin: None,
            test_tasks: None,
        }
    }

    fn model() -> GradleModel {
        GradleModel {
            dir: String::new(),
            projects: vec![
                GradleProject {
                    dir: String::new(),
                    build_file: Some("build.gradle.kts".into()),
                    ..project(":", "shop", None)
                },
                project(":app", "app", None),
                project(":core:model", "model", None),
                project(":lib", "lib", Some(":lib")),
                project(":lib:util", "util", Some(":lib")),
            ],
            command: "/p/gradlew".into(),
            ..Default::default()
        }
    }

    #[test]
    fn modules_nest_by_path_and_an_included_build_is_a_nested_node() {
        let m = model();
        let open: HashSet<String> = all_keys(std::slice::from_ref(&m), &[], Path::new("/p"))
            .into_iter()
            .filter(|k| !k.ends_with(":tasks"))
            .collect();
        let got: Vec<(usize, String, Option<String>)> =
            rows(std::slice::from_ref(&m), &[], Path::new("/p"), &open, &HashMap::new())
                .into_iter()
                .filter(|r| matches!(r.node, Node::Project { .. }))
                .map(|r| (r.depth, r.label, r.detail))
                .collect();
        assert_eq!(
            got,
            vec![
                (0, "shop".into(), None),
                (1, "app".into(), None),
                (1, "model".into(), None),
                (1, "lib".into(), Some("included build".into())),
                (2, "util".into(), None),
            ]
        );
    }

    #[test]
    fn a_reload_reads_the_scripts_of_open_dependencies_nodes() {
        let m = model();
        let open: HashSet<String> = [format!("{}:deps", project_key(&m, &m.projects[1])), "gradle:|:app".into()].into();
        assert_eq!(
            open_dependencies(std::slice::from_ref(&m), &open, Path::new("/p")),
            [("gradle:|:app:deps".to_owned(), PathBuf::from("/p/app/build.gradle.kts"))]
        );
    }

    #[test]
    fn task_groups_are_alphabetical_with_other_last() {
        let m = model();
        let groups: Vec<String> = task_groups(&m, &m.projects[1]).into_iter().map(|(g, _)| g).collect();
        assert_eq!(groups, ["build", "verification", "other"]);
    }

    #[test]
    fn the_root_lists_and_runs_the_tasks_of_the_whole_main_build() {
        let mut m = model();
        m.projects[0].tasks = vec![task("build setup", "wrapper")];
        m.projects[3].tasks.push(task("build", "included"));
        let names = |p: usize| -> Vec<String> {
            task_groups(&m, &m.projects[p]).into_iter().flat_map(|(_, t)| t).map(|t| t.name.clone()).collect()
        };
        assert_eq!(names(0), ["build", "wrapper", "test", "custom"]);
        assert_eq!(names(1), ["build", "test", "custom"]);
        let args = |p: usize, task: &str| {
            row_config(Path::new("/p"), &m, &m.projects[p], task.into(), Options::default(), true).args
        };
        assert_eq!(args(0, "build"), ["build"], "in every project that has it");
        assert_eq!(args(0, "wrapper"), [":wrapper"], "a task of the root alone");
        assert_eq!(args(1, "build"), [":app:build"]);
    }

    #[test]
    fn a_module_task_runs_by_its_path_with_the_toggles() {
        let m = model();
        let plain = task_config(Path::new("/p"), &m, &m.projects[1], &["test".into()], Options::default(), true);
        assert_eq!(plain.args, ["app:test".replace("app", ":app")]);
        assert_eq!(plain.command, "/p/gradlew");
        assert!(plain.is_test);
        assert_eq!(plain.name, "app [test]");
        let offline = Options { offline: true, skip_tests: true };
        let c = task_config(Path::new("/p"), &m, &m.projects[0], &["build".into()], offline, true);
        assert_eq!(c.args, [":build", "--offline", "-x", "test"], "a root task runs by its path, not in every project");
        assert!(!c.is_test);
        let none = task_config(Path::new("/p"), &m, &m.projects[0], &["build".into()], offline, false);
        assert_eq!(none.args, [":build", "--offline"]);
        let excluded =
            task_config(Path::new("/p"), &m, &m.projects[0], &["build".into(), "-xtest".into()], offline, true);
        assert_eq!(excluded.args, [":build", "-xtest", "--offline"]);
    }

    #[test]
    fn a_task_row_of_the_root_project_names_only_its_own_task() {
        let m = model();
        assert_eq!(task_path(&m.projects[0], "hello"), ":hello");
        assert_eq!(task_path(&m.projects[1], "hello"), ":app:hello");
    }

    #[test]
    fn saved_configurations_belong_to_the_innermost_build() {
        let outer =
            GradleModel { dir: String::new(), projects: vec![project(":", "shop", None)], ..Default::default() };
        let inner =
            GradleModel { dir: "tools".into(), projects: vec![project(":", "tools", None)], ..Default::default() };
        let config = |id: &str, cwd: &str| RunConfig {
            id: id.into(),
            name: id.into(),
            kind: "gradle".into(),
            command: "gradle".into(),
            args: vec![],
            cwd: Some(PathBuf::from(cwd).into()),
            env: BTreeMap::new(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let configs = [config("a", "/p"), config("b", "/p/tools")];
        let models = [outer, inner];
        let ids =
            |b| run_configs(b, &models, &configs, Path::new("/p")).iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(0), ["a"]);
        assert_eq!(ids(1), ["b"]);
    }

    #[test]
    fn declared_dependencies_lists_coordinates_aliases_and_projects() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("build.gradle.kts");
        std::fs::write(
            &file,
            "dependencies {\n    implementation(\"io.ktor:ktor-client-core:2.3.0\")\n    implementation(libs.kotlinx.coroutines)\n    testImplementation(project(\":core:model\"))\n    // implementation(libs.ignored)\n}\n",
        )
        .unwrap();
        assert_eq!(
            declared_dependencies(&file),
            ["io.ktor:ktor-client-core:2.3.0", "libs.kotlinx.coroutines", "project :core:model"]
        );
    }

    #[test]
    fn options_are_kept_per_project() {
        let dir = tempfile::tempdir().unwrap();
        let on = Options { offline: true, skip_tests: false };
        store_options(dir.path(), Path::new("/a"), on);
        assert_eq!(load_options(dir.path(), Path::new("/a")), on);
        assert_eq!(load_options(dir.path(), Path::new("/b")), Options::default());
    }
}
