//! The Maven tool window, as IntelliJ IDEA's: the profiles, then each top-level project with its lifecycle phases, plugin
//! goals, dependencies, Maven run configurations and modules. A phase or goal runs in the Run window; the toolbar reloads
//! the projects and keeps the Offline and Skip Tests toggles, and a click on a profile changes it.

use crate::backend::{Backend, BackendEvent};
use crate::icons;
use crate::plugins::buildtools::{self, BuildNode};
use crate::prompt::Level;
use crate::theme::{self, metrics};
use crate::workspace::{ToolId, Workspace};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_build::maven;
use ide_build::pom_edit::ArtifactKey;
use ide_build::{BuildModel, BuildTool, MavenDependency, MavenModel, MavenPlugin, MavenProfile, MavenProject};
use ide_core::{IdeEvent, RequestId};
use ide_host::ops::{self, Channel};
use ide_run::RunConfig;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

actions!(maven, [ReloadMaven, ToggleMavenOffline, ToggleMavenSkipTests, ToggleMavenBasicPhases, OpenMavenSettingsXml]);

const LIFECYCLE: [&str; 9] = ["clean", "validate", "compile", "test", "package", "verify", "install", "site", "deploy"];

/// Every phase of the clean, default and site lifecycles.
const ALL_PHASES: [&str; 30] = [
    "pre-clean",
    "clean",
    "post-clean",
    "validate",
    "initialize",
    "generate-sources",
    "process-sources",
    "generate-resources",
    "process-resources",
    "compile",
    "process-classes",
    "generate-test-sources",
    "process-test-sources",
    "generate-test-resources",
    "process-test-resources",
    "test-compile",
    "process-test-classes",
    "test",
    "prepare-package",
    "package",
    "pre-integration-test",
    "integration-test",
    "post-integration-test",
    "verify",
    "install",
    "deploy",
    "pre-site",
    "site",
    "post-site",
    "site-deploy",
];

/// What the window keeps per project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    pub offline: bool,
    pub skip_tests: bool,
    /// The lifecycle lists the main phases only.
    pub basic_phases: bool,
    /// Explicit choices by profile id; an unlisted profile keeps its default.
    pub profiles: BTreeMap<String, bool>,
}

impl Default for Options {
    fn default() -> Self {
        Self { offline: false, skip_tests: false, basic_phases: true, profiles: BTreeMap::new() }
    }
}

const OPTIONS_KEY: &str = "maven-options";

fn load_options(data: &Path, root: &Path) -> Options {
    let all: BTreeMap<String, Options> = crate::session::ui_load(data, OPTIONS_KEY).unwrap_or_default();
    all.get(&root.display().to_string()).cloned().unwrap_or_default()
}

fn store_options(data: &Path, root: &Path, options: Options) {
    let mut all: BTreeMap<String, Options> = crate::session::ui_load(data, OPTIONS_KEY).unwrap_or_default();
    all.insert(root.display().to_string(), options);
    crate::session::ui_store(data, OPTIONS_KEY, &all);
}

/// Whether a Maven run gets the profile.
fn is_active(profile: &MavenProfile, options: &Options) -> bool {
    options.profiles.get(&profile.id).copied().unwrap_or(profile.active_by_default)
}

/// The choice a click stores, as IDEA's Toggle Profile: the opposite of the default, then the other one said
/// explicitly, then the default again.
fn next_choice(profile: &MavenProfile, options: &Options) -> Option<bool> {
    match options.profiles.get(&profile.id) {
        Some(false) => Some(true),
        Some(true) => None,
        None => Some(!profile.active_by_default),
    }
}

/// The `-P` entries of the explicit choices (`a`, `!b`). A profile that is on by default is named too when chosen, since
/// `-P` would turn it off.
pub fn profile_args(profiles: &[MavenProfile], options: &Options) -> Vec<String> {
    profiles
        .iter()
        .filter_map(|p| match options.profiles.get(&p.id) {
            Some(true) => Some(p.id.clone()),
            Some(false) if p.active_by_default => Some(format!("!{}", p.id)),
            _ => None,
        })
        .collect()
}

/// What a row stands for; `project` indexes the model's projects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Profiles,
    Profile(String),
    Project(usize),
    /// Lifecycle, Plugins, a plugin, Run Configurations.
    Folder(usize),
    /// A phase or `prefix:goal`.
    Goal {
        project: usize,
        goal: String,
    },
    Dependency {
        project: usize,
        /// The module's own dependency that brings this one in.
        direct: ArtifactKey,
        coordinates: String,
    },
    Run {
        id: String,
    },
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

fn coordinates(d: &MavenDependency) -> String {
    let parts = [Some(&d.group_id), Some(&d.artifact_id), d.classifier.as_ref(), d.version.as_ref()];
    parts.into_iter().flatten().map(String::as_str).collect::<Vec<_>>().join(":")
}

fn plugin_coordinates(p: &MavenPlugin) -> String {
    let version = p.version.as_ref().map(|v| format!(":{v}")).unwrap_or_default();
    format!("{}:{}{version}", p.group_id, p.artifact_id)
}

fn project_key(p: &MavenProject) -> String {
    format!("{}|{}", p.project_root.as_deref().unwrap_or_default(), p.pom)
}

/// `pom-dev.xml` for a project that is not in a `pom.xml`.
fn alternate_pom(p: &MavenProject) -> Option<&str> {
    p.pom_args().map(|[_, file]| file)
}

/// The project's name, after its file when that is an alternate POM.
fn project_label(p: &MavenProject) -> String {
    alternate_pom(p).map_or_else(|| p.display_name.clone(), |file| format!("{file} ({})", p.display_name))
}

struct Tree<'a> {
    model: &'a MavenModel,
    configs: &'a [RunConfig],
    root: &'a Path,
    open: &'a HashSet<String>,
    options: &'a Options,
    out: Vec<Row>,
}

impl Tree<'_> {
    /// Adds a row; true when its children show.
    fn push(&mut self, key: &str, depth: usize, node: Node, label: &str, icon: &'static str, expandable: bool) -> bool {
        self.out.push(Row {
            key: key.to_owned(),
            depth,
            node,
            label: label.to_owned(),
            detail: None,
            icon,
            expandable,
        });
        expandable && self.open.contains(key)
    }

    fn detail(&mut self, text: String) {
        if let Some(row) = self.out.last_mut() {
            row.detail = Some(text);
        }
    }

    fn profiles(&mut self) {
        let mut profiles: Vec<&MavenProfile> = self.model.profiles.iter().collect();
        profiles.sort_by_key(|p| p.id.to_lowercase());
        if profiles.is_empty() || !self.push("profiles", 0, Node::Profiles, "Profiles", "maven-profiles", true) {
            return;
        }
        for p in profiles {
            let icon = if is_active(p, self.options) { "check" } else { "" };
            self.push(&format!("profile:{}", p.id), 1, Node::Profile(p.id.clone()), &p.id, icon, false);
            match self.options.profiles.get(&p.id) {
                Some(true) => self.detail("enabled".into()),
                Some(false) => self.detail("disabled".into()),
                None if p.active_by_default => self.detail("active by default".into()),
                None => {}
            }
        }
    }

    fn project(&mut self, i: usize, depth: usize, above: &mut Vec<usize>) {
        let model = self.model;
        let p = &model.projects[i];
        let key = project_key(p);
        let icon = if above.is_empty() { "maven-project" } else { "maven-module" };
        if !self.push(&key, depth, Node::Project(i), &project_label(p), icon, true) {
            return;
        }
        let depth = depth + 1;
        let lifecycle = format!("{key}:lifecycle");
        if self.push(&lifecycle, depth, Node::Folder(i), "Lifecycle", "folder", true) {
            let phases: &[&str] = if self.options.basic_phases { &LIFECYCLE } else { &ALL_PHASES };
            for phase in phases {
                let node = Node::Goal { project: i, goal: phase.to_string() };
                self.push(&format!("{lifecycle}:{phase}"), depth + 1, node, phase, "maven-goal", false);
            }
        }
        let plugins = format!("{key}:plugins");
        if self.push(&plugins, depth, Node::Folder(i), "Plugins", "folder", !p.plugins.is_empty()) {
            for plugin in &p.plugins {
                let k = format!("{plugins}:{}:{}", plugin.group_id, plugin.artifact_id);
                let shown = !plugin.goals.is_empty();
                let open = self.push(&k, depth + 1, Node::Folder(i), &plugin.prefix, "maven-plugin", shown);
                self.detail(plugin_coordinates(plugin));
                for goal in plugin.goals.iter().filter(|_| open) {
                    let goal = format!("{}:{goal}", plugin.prefix);
                    let node = Node::Goal { project: i, goal: goal.clone() };
                    self.push(&format!("{k}:{goal}"), depth + 2, node, &goal, "maven-plugin-goal", false);
                }
            }
        }
        let deps = format!("{key}:deps");
        if !p.dependencies.is_empty()
            && self.push(&deps, depth, Node::Folder(i), "Dependencies", "folder-library", true)
        {
            self.dependencies(i, &deps, &p.dependencies, None, depth + 1);
        }
        let runs = run_configs(p, self.configs, self.root);
        let runs_key = format!("{key}:runs");
        if !runs.is_empty() && self.push(&runs_key, depth, Node::Folder(i), "Run Configurations", "folder", true) {
            for c in runs {
                let node = Node::Run { id: c.id.clone() };
                self.push(&format!("{runs_key}:{}", c.id), depth + 1, node, &c.name, "maven-goal", false);
            }
        }
        above.push(i);
        for pom in &p.modules {
            let module = model.projects.iter().position(|m| m.pom == *pom && m.project_root == p.project_root);
            if let Some(m) = module.filter(|m| !above.contains(m)) {
                self.project(m, depth, above);
            }
        }
        above.pop();
    }

    /// The resolved dependencies; the occurrences Maven left out are not shown.
    fn dependencies(
        &mut self,
        project: usize,
        parent: &str,
        list: &[MavenDependency],
        direct: Option<&ArtifactKey>,
        depth: usize,
    ) {
        for (n, d) in list.iter().enumerate().filter(|(_, d)| d.resolved()) {
            let direct = direct.cloned().unwrap_or_else(|| ArtifactKey::new(&d.group_id, &d.artifact_id));
            let label = coordinates(d);
            let key = format!("{parent}/{}:{}:{n}", d.group_id, d.artifact_id);
            let node = Node::Dependency { project, direct: direct.clone(), coordinates: label.clone() };
            let children = d.children.iter().any(|c| c.resolved());
            let open = self.push(&key, depth, node, &label, "folder-library", children);
            if !matches!(d.scope.as_str(), "" | "compile") {
                self.detail(d.scope.clone());
            }
            if open {
                self.dependencies(project, &key, &d.children, Some(&direct), depth + 1);
            }
        }
    }
}

/// The Maven configurations that run in the project's folder. The goals of a POM belong to it; a configuration with
/// just a folder uses the default POM.
fn run_configs<'a>(project: &MavenProject, configs: &'a [RunConfig], root: &Path) -> Vec<&'a RunConfig> {
    let dir = root.join(&project.dir);
    let cwd = |c: &RunConfig| c.cwd.as_ref().map_or(root.to_path_buf(), |p| ide_core::host_path::join(root, &p.0));
    let same = |a: &Path, b: &Path| a.components().eq(b.components());
    let own = |c: &RunConfig| match c.id.strip_prefix("maven:goal:") {
        Some(goal) => goal.strip_prefix(&project.pom).is_some_and(|rest| rest.starts_with(':')),
        None => alternate_pom(project).is_none(),
    };
    configs.iter().filter(|c| c.kind == "maven" && same(&cwd(c), &dir) && own(c)).collect()
}

/// The rows on screen.
pub fn rows(
    model: &MavenModel,
    configs: &[RunConfig],
    root: &Path,
    open: &HashSet<String>,
    options: &Options,
) -> Vec<Row> {
    let mut tree = Tree { model, configs, root, open, options, out: Vec::new() };
    tree.profiles();
    for i in (0..model.projects.len()).filter(|&i| !model.projects[i].aggregated) {
        tree.project(i, 0, &mut Vec::new());
    }
    tree.out
}

/// `spring-boot:run` as the coordinates of the project's plugin with that prefix: Maven itself finds a prefix in its
/// default plugin groups only.
fn resolved_goal(goal: &str, project: &MavenProject) -> String {
    let resolved = goal.split_once(':').and_then(|(prefix, name)| {
        let plugin = project.plugins.iter().find(|p| p.prefix == prefix && !p.group_id.is_empty())?;
        (!name.contains(':')).then(|| format!("{}:{name}", plugin_coordinates(plugin)))
    });
    resolved.unwrap_or_else(|| goal.to_owned())
}

/// The toggles added to a command line that does not say otherwise.
fn with_options(mut args: Vec<String>, profiles: &[MavenProfile], options: &Options) -> Vec<String> {
    let has = |args: &[String], flags: &[&str]| {
        args.iter().any(|a| flags.iter().any(|f| a == f || a.strip_prefix(f).is_some_and(|r| r.starts_with('='))))
    };
    if options.offline && !has(&args, &["-o", "--offline"]) {
        args.push("-o".into());
    }
    if options.skip_tests && !has(&args, &["-DskipTests"]) {
        args.push("-DskipTests".into());
    }
    let profiles = profile_args(profiles, options);
    if !profiles.is_empty() && !has(&args, &["--activate-profiles"]) && !args.iter().any(|a| a.starts_with("-P")) {
        args.push(format!("-P{}", profiles.join(",")));
    }
    args
}

/// The configuration that runs `goals` in `project`.
pub fn goal_config(
    root: &Path,
    project: &MavenProject,
    goals: &[String],
    profiles: &[MavenProfile],
    options: &Options,
) -> RunConfig {
    const TESTS: [&str; 7] =
        ["test", "verify", "integration-test", "install", "deploy", "surefire:test", "failsafe:integration-test"];
    let own: Vec<MavenProfile> = profiles.iter().filter(|p| p.project_root == project.project_root).cloned().collect();
    let args = goals.iter().map(|g| resolved_goal(g, project)).collect();
    let mut args = with_options(args, &own, options);
    if let Some(pom) = project.pom_args()
        && !args.iter().any(|a| a == "-f" || a == "--file" || a.starts_with("-f=") || a.starts_with("--file="))
    {
        args.extend(pom.map(str::to_owned));
    }
    let names: Vec<&str> = goals.iter().filter(|g| !g.starts_with('-')).map(String::as_str).collect();
    RunConfig {
        id: format!("maven:goal:{}:{}", project.pom, goals.join(" ")),
        name: format!("{} [{}]", project_label(project), names.join(",")),
        kind: "maven".into(),
        command: if project.command.is_empty() { "mvn".into() } else { project.command.clone() },
        is_test: !args.iter().any(|a| a == "-DskipTests") && names.iter().any(|g| TESTS.contains(g)),
        args,
        cwd: Some(root.join(&project.dir).into()),
        // The launcher resolves the JDK, so a changed setting applies.
        env: BTreeMap::new(),
        detected: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// Whether a change of `path` can change the Maven model.
fn is_build_file(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(maven::pom_name_ok)
        || path.parent().is_some_and(|d| d.file_name().is_some_and(|n| n == ".mvn"))
}

const SETTINGS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<settings xmlns="http://maven.apache.org/SETTINGS/1.0.0"
          xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
          xsi:schemaLocation="http://maven.apache.org/SETTINGS/1.0.0 http://maven.apache.org/xsd/settings-1.0.0.xsd">
</settings>
"#;

/// The user `settings.xml` the project's Maven runs read: the configured one, else the one `-s` in `.mvn/maven.config`
/// names, else `~/.m2/settings.xml`.
pub fn settings_xml(root: &Path, configured: &str, home: &Path) -> PathBuf {
    let config = std::fs::read_to_string(root.join(".mvn/maven.config")).unwrap_or_default();
    let words: Vec<&str> = config.split_whitespace().collect();
    let named = words.iter().enumerate().find_map(|(i, w)| match *w {
        "-s" | "--settings" => words.get(i + 1).copied(),
        w => w.strip_prefix("--settings=").or_else(|| w.strip_prefix("-s").filter(|r| !r.is_empty())),
    });
    match Some(configured.trim()).filter(|c| !c.is_empty()).or(named) {
        Some(path) => match path.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => root.join(path),
        },
        None => home.join(".m2/settings.xml"),
    }
}

enum Sync {
    Idle,
    Running { request: RequestId, message: String },
}

pub struct MavenPanel {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    root: Option<PathBuf>,
    model: Option<MavenModel>,
    loaded: bool,
    open: HashSet<String>,
    selected: Option<String>,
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
const MENU_SETTINGS: usize = 4;
const MENU_JUMP: usize = 5;
const MENU_COPY: usize = 6;
const MENU_BASIC: usize = 7;
const MENU_UNLINK: usize = 8;

impl MavenPanel {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        backend: Backend,
        load_changes: Entity<crate::loadchanges::LoadChanges>,
        cx: &mut Context<Self>,
    ) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. }) => this.load(cx),
            BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. })
                if created.iter().chain(modified).chain(removed).any(|p| is_build_file(p)) =>
            {
                this.load(cx)
            }
            _ => {}
        });
        let output = cx.new(|_| crate::syncoutput::SyncOutput::new());
        // Its close button changes the toolbar.
        cx.observe(&output, |_, _, cx| cx.notify()).detach();
        Self {
            workspace,
            backend,
            root: None,
            model: None,
            loaded: false,
            open: HashSet::new(),
            selected: None,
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

    /// The project is open: reads its Maven projects and what the window keeps for it.
    pub fn project_opened(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.options = load_options(&self.backend.dirs.data, &root);
        self.root = Some(root);
        self.model = None;
        self.open.clear();
        self.error = None;
        self.loaded = false;
        self.load(cx);
    }

    /// The project became trusted: its projects can be read now.
    pub fn trusted(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.load(cx);
    }

    pub fn options(&self) -> &Options {
        &self.options
    }

    pub fn model(&self) -> Option<&MavenModel> {
        self.model.as_ref()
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

    pub fn rows(&self, cx: &App) -> Vec<Row> {
        let (Some(model), Some(root)) = (&self.model, &self.root) else { return Vec::new() };
        let ws = self.workspace.upgrade();
        let run = ws.map(|w| w.read(cx).run_bar().read(cx).run().clone());
        let configs = run.as_ref().map(|r| r.read(cx).configs()).unwrap_or_default();
        rows(model, configs, root, &self.open, &self.options)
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
                    Err(e) if this.model.is_none() => this.error = Some(e.message),
                    Err(_) => {}
                }
                this.loaded = true;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_model(&mut self, model: BuildModel, cx: &mut Context<Self>) {
        let first = self.model.is_none();
        self.model = model.maven;
        self.error = self.model.as_ref().and_then(|m| m.sync_error.clone());
        if first && let Some(m) = &self.model {
            self.open.extend(m.projects.iter().filter(|p| !p.aggregated).map(project_key));
        }
        self.publish_stale(cx);
    }

    /// The POM that Add as Maven Project on `path`, a `pom.xml`, a `pom-*.xml` or a folder with a `pom.xml`, adds: one the
    /// model lacks.
    pub fn addable(&self, path: &Path) -> Option<PathBuf> {
        let (root, model) = (self.root.as_ref()?, self.model.as_ref()?);
        let pom = if path.is_dir() { path.join("pom.xml") } else { path.to_path_buf() };
        if !maven::pom_name_ok(pom.file_name()?.to_str()?) || !pom.is_file() {
            return None;
        }
        let real = dunce::canonicalize(&pom).ok()?;
        let known = |p: &MavenProject| dunce::canonicalize(root.join(&p.pom)).is_ok_and(|p| p == real);
        (!model.projects.iter().any(known)).then_some(real)
    }

    /// Adds the project of `pom` to the model, or takes it and its modules out. The files stay as they are.
    pub fn set_linked(&mut self, pom: &Path, linked: bool, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let rel = pom.strip_prefix(&root).unwrap_or(pom).to_string_lossy().replace('\\', "/");
        let task = self.backend.call(cx, move |host, w| async move {
            let maven = host.project(&w)?.settings.effective().languages.java.maven;
            let (mut own, mut hidden) = (maven.linked_projects, maven.unlinked_projects);
            // Undoing the opposite choice is enough; only otherwise a new entry is needed.
            let (undo, add) = if linked { (&mut hidden, &mut own) } else { (&mut own, &mut hidden) };
            let before = undo.len();
            undo.retain(|p| *p != rel);
            let undone = undo.len() != before;
            if !undone && !add.contains(&rel) {
                add.push(rel);
            }
            let (name, list) = match linked == undone {
                true => ("unlinkedProjects", hidden),
                false => ("linkedProjects", own),
            };
            let key = format!("languages.java.maven.{name}");
            let value = serde_json::json!(list).to_string();
            ops::project::settings_set(&host, &w, ide_workspace::SettingsScope::Project, key, value).map(drop)
        });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            this.update(cx, |this, cx| {
                match done {
                    Ok(()) => this.load(cx),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn ask_unlink(&mut self, project: usize, window: &mut Window, cx: &mut Context<Self>) {
        use crate::prompt::{Choice, Prompt};
        let Some(ws) = self.workspace.upgrade() else { return };
        let (Some(root), Some(project)) = (&self.root, self.model.as_ref().and_then(|m| m.projects.get(project)))
        else {
            return;
        };
        let (pom, this) = (root.join(&project.pom), cx.entity());
        let prompt = Prompt {
            title: "Unlink Maven projects?".into(),
            body: "Remove this project and its modules from Maven? Files will remain in the Project view.".into(),
            input: None,
            choices: vec![
                Choice::new("Unlink", move |_, _, cx| this.update(cx, |t, cx| t.set_linked(&pom, false, cx))).primary(),
                Choice::cancel(),
            ],
        };
        ws.read(cx).overlay().clone().update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Tells the editors which POMs offer Load Maven Changes.
    fn publish_stale(&self, cx: &mut Context<Self>) {
        let Some(root) = &self.root else { return };
        let stale = self.model.as_ref().filter(|m| m.stale && m.synced_at.is_some() && !self.is_syncing());
        let poms = stale.into_iter().flat_map(|m| &m.projects).map(|p| (root.join(&p.pom), None)).collect();
        self.load_changes.update(cx, |c, cx| c.set(crate::loadchanges::LoadTool::Maven, poms, cx));
    }

    /// Reload All Maven Projects: Maven reads the effective POMs and the dependencies again.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.is_syncing() {
            return;
        }
        let request = RequestId::next();
        let offline = self.options.offline;
        let profiles = self.model.as_ref().map(|m| profile_args(&m.profiles, &self.options)).unwrap_or_default();
        self.sync = Sync::Running { request, message: "Reloading Maven projects\u{2026}".into() };
        self.output.update(cx, |o, cx| o.clear(cx));
        self.publish_stale(cx);
        cx.notify();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<ide_build::SyncProgress>();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(p) = rx.next().await {
                let shown = this.update(cx, |this, cx| {
                    if let Some(line) = p.line {
                        this.output.update(cx, |o, cx| o.push(line, cx));
                    } else if let Sync::Running { message, .. } = &mut this.sync {
                        *message = p.message;
                        cx.notify();
                    }
                });
                if shown.is_err() {
                    break;
                }
            }
        })
        .detach();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let progress = Channel::new(move |p| {
                tx.unbounded_send(p).ok();
            });
            ops::build::build_sync(&host, &w, BuildTool::Maven, request, offline, profiles, None, progress).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.sync = Sync::Idle;
                let cancelled = result.as_ref().is_err_and(|e| e.kind == ide_core::error::ErrorKind::Cancelled);
                match result {
                    Ok(model) => this.set_model(model, cx),
                    Err(e) => {
                        this.publish_stale(cx);
                        if !cancelled {
                            this.error = Some(e.message);
                        }
                    }
                }
                if !cancelled {
                    crate::plugins::events::build_synced(&this.workspace, "maven", this.error.is_none(), cx);
                }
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

    fn change_options(&mut self, change: impl FnOnce(&mut Options), cx: &mut Context<Self>) {
        change(&mut self.options);
        if let Some(root) = &self.root {
            store_options(&self.backend.dirs.data, root, self.options.clone());
        }
        cx.notify();
    }

    pub fn set_offline(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_options(|o| o.offline = on, cx);
    }

    pub fn set_skip_tests(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_options(|o| o.skip_tests = on, cx);
    }

    /// Show Basic Phases Only: the lifecycle lists the nine main phases, or every phase.
    pub fn set_basic_phases(&mut self, on: bool, cx: &mut Context<Self>) {
        self.change_options(|o| o.basic_phases = on, cx);
    }

    pub fn toggle_profile(&mut self, id: &str, cx: &mut Context<Self>) {
        let found = self.model.as_ref().and_then(|m| m.profiles.iter().find(|p| p.id == id));
        let Some(choice) = found.map(|p| next_choice(p, &self.options)) else { return };
        self.change_options(
            |o| {
                match choice {
                    Some(on) => o.profiles.insert(id.to_owned(), on),
                    None => o.profiles.remove(id),
                };
            },
            cx,
        );
    }

    pub fn expand_all(&mut self, cx: &mut Context<Self>) {
        // Transitive dependencies stay closed: a build has thousands of them.
        loop {
            let before = self.open.len();
            let closed = self.rows(cx).into_iter().filter(|r| r.expandable);
            let closed: Vec<String> =
                closed.filter(|r| !matches!(r.node, Node::Dependency { .. })).map(|r| r.key).collect();
            self.open.extend(closed);
            if self.open.len() == before {
                break;
            }
        }
        cx.notify();
    }

    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.open.clear();
        cx.notify();
    }

    pub fn toggle(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.open.remove(key) {
            self.open.insert(key.to_owned());
        }
        cx.notify();
    }

    /// The configuration a row runs; `options`: with the toggles added to a saved one (Edit must not persist them).
    fn config_of(&self, key: &str, options: bool, cx: &App) -> Option<RunConfig> {
        let row = self.rows(cx).into_iter().find(|r| r.key == key)?;
        let (model, root) = (self.model.as_ref()?, self.root.as_ref()?);
        match row.node {
            Node::Goal { project, goal } => {
                Some(goal_config(root, model.projects.get(project)?, &[goal], &model.profiles, &self.options))
            }
            Node::Run { id } => {
                let run = self.workspace.upgrade()?.read(cx).run_bar().read(cx).run().clone();
                let mut config = run.read(cx).configs().iter().find(|c| c.id == id)?.clone();
                if options {
                    config.args = with_options(config.args, &model.profiles, &self.options);
                }
                Some(config)
            }
            _ => None,
        }
    }

    pub fn config(&self, key: &str, cx: &App) -> Option<RunConfig> {
        self.config_of(key, true, cx)
    }

    /// The configuration of `goals` in the module whose POM a plugin names, by its path in the project or in full.
    pub fn goals_of(&self, pom: &str, goals: &[String]) -> Result<RunConfig, String> {
        let goals: Vec<String> = goals.iter().filter(|g| !g.trim().is_empty()).cloned().collect();
        if goals.is_empty() {
            return Err("Maven goals must not be empty".into());
        }
        let missing = || format!("Maven module not found: {pom}");
        let (model, root) = (self.model.as_ref().ok_or_else(missing)?, self.root.as_ref().ok_or_else(missing)?);
        let wanted: PathBuf = root.join(pom).components().collect();
        let project = model.projects.iter().find(|p| root.join(&p.pom) == wanted).ok_or_else(missing)?;
        Ok(goal_config(root, project, &goals, &model.profiles, &self.options))
    }

    /// The configuration of `line` (`clean install -DskipTests`) in the first module, the project's own.
    pub fn line_config(&self, line: &str) -> Option<RunConfig> {
        let goals = crate::run::split_args(line);
        let project = self.model.as_ref()?.projects.first().filter(|_| !goals.is_empty())?;
        self.goals_of(&project.pom.to_string(), &goals).ok()
    }

    pub fn run_row(&mut self, key: &str, cx: &mut Context<Self>) {
        let (Some(config), Some(ws)) = (self.config(key, cx), self.workspace.upgrade()) else { return };
        let run = ws.read(cx).run_bar().read(cx).run().clone();
        run.update(cx, |r, cx| r.start(config, cx));
        ws.update(cx, |w, cx| w.show_tool(ToolId::Run, cx));
    }

    fn edit_row(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut config) = self.config_of(key, false, cx) else { return };
        if config.id.starts_with("maven:goal:") {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            config.id = format!("user:{:x}", now.map_or(0, |d| d.as_nanos()));
        }
        let Some(ws) = self.workspace.upgrade() else { return };
        let bar = ws.read(cx).run_bar().clone();
        bar.update(cx, |b, cx| b.edit_with(config, window, cx));
    }

    /// Enter or a double click: runs a goal, changes a profile, opens or closes anything else.
    fn activate(&mut self, key: &str, cx: &mut Context<Self>) {
        match self.rows(cx).into_iter().find(|r| r.key == key).map(|r| r.node) {
            Some(Node::Goal { .. } | Node::Run { .. }) => self.run_row(key, cx),
            Some(Node::Profile(id)) => self.toggle_profile(&id, cx),
            Some(_) => self.toggle(key, cx),
            None => {}
        }
    }

    fn open_pom(&mut self, project: usize, window: &mut Window, cx: &mut Context<Self>) {
        let pom = self.model.as_ref().and_then(|m| m.projects.get(project)).map(|p| p.pom.clone());
        if let (Some(root), Some(pom), Some(ws)) = (&self.root, pom, self.workspace.upgrade()) {
            let file = root.join(pom);
            ws.update(cx, |w, cx| w.open_file(file, None, window, cx));
        }
    }

    /// Jump to Source: the `<dependency>` element that brings the dependency of the row in.
    pub fn jump_to_dependency(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Node::Dependency { project, direct, .. }) =
            self.rows(cx).into_iter().find(|r| r.key == key).map(|r| r.node)
        else {
            return;
        };
        let Some(pom) = self.model.as_ref().and_then(|m| m.projects.get(project)).map(|p| p.pom.clone()) else {
            return;
        };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::build::maven_dependency_declaration(&host, &w, pom, direct).await
        });
        let ws = self.workspace.clone();
        cx.spawn_in(window, async move |_, cx| {
            let found = task.await;
            ws.update_in(cx, |w, window, cx| match found {
                Ok(at) => w.open_file(at.path.to_path_buf(), Some(at.range.start), window, cx),
                Err(e) => w.notify(Level::Warning, format!("Cannot find the declaration: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Open settings.xml: Maven's user settings file, created from a template when missing.
    pub fn open_settings_xml(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(root), Some(ws)) = (self.root.clone(), self.workspace.upgrade()) else { return };
        let settings = crate::backend::effective_settings(&self.backend.host, &self.backend.window);
        let home = self.backend.host.home_dir().unwrap_or_default();
        let file = settings_xml(&root, &settings.languages.java.maven.user_settings, &home);
        let made = if file.exists() {
            Ok(())
        } else {
            file.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&file, SETTINGS_XML))
        };
        ws.update(cx, |w, cx| match made {
            Ok(()) => w.open_file(file, None, window, cx),
            Err(e) => {
                let text = format!("Cannot create settings.xml: {}: {e}", file.display());
                w.notify(Level::Error, text, cx)
            }
        });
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
            (MENU_OPEN, Some(Node::Project(i))) => self.open_pom(i, window, cx),
            (MENU_RELOAD, _) => self.reload(cx),
            (MENU_SETTINGS, _) => self.open_settings_xml(window, cx),
            (MENU_UNLINK, Some(Node::Project(i))) => self.ask_unlink(i, window, cx),
            (MENU_JUMP, _) => self.jump_to_dependency(&key, window, cx),
            (MENU_COPY, Some(Node::Dependency { coordinates, .. })) => {
                cx.write_to_clipboard(ClipboardItem::new_string(coordinates))
            }
            (MENU_BASIC, _) => self.set_basic_phases(!self.options.basic_phases, cx),
            _ => {}
        }
        cx.notify();
    }

    fn menu_rows(&self, key: &str, cx: &App) -> Vec<crate::ctxpop::Row> {
        let mut rows = self.own_rows(key, cx);
        buildtools::extend_menu(&mut rows, self.build_node(key, cx).as_ref(), &self.backend, cx);
        rows
    }

    /// What plugins are told about the row `key`; `None` for profiles and run configurations, which have no project.
    pub fn build_node(&self, key: &str, cx: &App) -> Option<BuildNode> {
        let row = self.rows(cx).into_iter().find(|r| r.key == key)?;
        let (project, kind, name) = match row.node {
            Node::Project(i) => (i, "project", None),
            Node::Goal { project, .. } if key.contains(":lifecycle:") => (project, "phase", Some(row.label)),
            Node::Goal { project, .. } => (project, "goal", Some(row.label)),
            Node::Dependency { project, .. } => (project, "dependency", Some(row.label)),
            Node::Folder(i) => {
                let folder = key.strip_prefix(&project_key(self.model.as_ref()?.projects.get(i)?))?;
                match folder {
                    ":lifecycle" => (i, "lifecycle", None),
                    ":plugins" => (i, "plugins", None),
                    ":deps" => (i, "dependencies", None),
                    ":runs" => return None,
                    _ => (i, "plugin", row.detail),
                }
            }
            Node::Profiles | Node::Profile(_) | Node::Run { .. } => return None,
        };
        let (root, project) = (self.root.as_ref()?, self.model.as_ref()?.projects.get(project)?);
        // Folders are named in the interface language: a plugin gets the same name in any.
        let name = match kind {
            "project" => project.artifact_id.clone(),
            kind => name.unwrap_or_else(|| kind.to_owned()),
        };
        Some(BuildNode {
            tool: "maven",
            kind,
            name,
            project_dir: if project.dir.is_empty() { root.clone() } else { root.join(&project.dir) },
            project_file: Some(root.join(&project.pom)),
            project_path: None,
        })
    }

    fn own_rows(&self, key: &str, cx: &App) -> Vec<crate::ctxpop::Row> {
        use crate::ctxpop::Row as R;
        let Some(row) = self.rows(cx).into_iter().find(|r| r.key == key) else { return Vec::new() };
        match row.node {
            Node::Goal { .. } | Node::Run { .. } => {
                vec![R::item(MENU_RUN, "Run"), R::item(MENU_EDIT, "Edit Run Configuration\u{2026}")]
            }
            Node::Project(_) => vec![
                R::item(MENU_OPEN, "Open pom.xml"),
                R::item(MENU_SETTINGS, "Open settings.xml"),
                R::Sep,
                R::item(MENU_RELOAD, "Reload All Maven Projects"),
                R::item(MENU_UNLINK, "Unlink Maven Projects\u{2026}"),
            ],
            Node::Folder(_) if key.ends_with(":lifecycle") => {
                vec![R::item(MENU_BASIC, "Show Basic Phases Only").active(self.options.basic_phases)]
            }
            Node::Dependency { .. } => {
                vec![R::item(MENU_JUMP, "Jump to Source"), R::item(MENU_COPY, "Copy Coordinates")]
            }
            _ => Vec::new(),
        }
    }

    fn row_element(&self, row: &Row, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let key = row.key.clone();
        let selected = self.selected.as_deref() == Some(key.as_str());
        let open = self.open.contains(&key);
        let name = row.label.clone();
        // Folder names are the window's own words, everything else is data.
        let label = match row.node {
            Node::Profiles | Node::Folder(_) => crate::locale::text(&row.label).to_string(),
            _ => row.label.clone(),
        };
        let detail = row.detail.clone().map(|d| match row.node {
            Node::Profile(_) => crate::locale::text(&d).to_string(),
            _ => d,
        });
        let (fold, click, menu) = (key.clone(), key.clone(), key.clone());
        div()
            .id(SharedString::from(format!("maven-row-{key}")))
            .debug_selector(move || format!("maven-row-{name}"))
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
            .child(div().id(SharedString::from(format!("maven-fold-{key}"))).size(px(14.)).flex_none().when(
                row.expandable,
                |d| {
                    let icon = if open { "chevron-down" } else { "chevron-right" };
                    d.child(icons::icon_tinted(icon, px(12.), Some(p.fg_muted), cx)).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.toggle(&fold, cx);
                            cx.stop_propagation();
                        },
                    ))
                },
            ))
            .child(if row.icon.is_empty() {
                div().size(metrics::ICON).flex_none().into_any_element()
            } else {
                icons::icon(row.icon, metrics::ICON, cx).into_any_element()
            })
            .child(div().flex_none().child(label))
            .children(detail.map(|d| div().truncate().text_color(p.fg_muted).text_size(metrics::fs_small()).child(d)))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.selected = Some(click.clone());
                window.focus(&this.focus, cx);
                if e.click_count() >= 2 {
                    this.activate(&click, cx);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.selected = Some(menu.clone());
                    if !this.menu_rows(&menu, cx).is_empty() {
                        this.menu = Some((menu.clone(), e.position));
                    }
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn on_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let at = self.selected.as_ref().and_then(|k| rows.iter().position(|r| &r.key == k));
        let row = at.and_then(|i| rows.get(i));
        match e.keystroke.key.as_str() {
            "down" => {
                let next = at.map_or(0, |i| (i + 1).min(rows.len().saturating_sub(1)));
                self.selected = rows.get(next).map(|r| r.key.clone());
            }
            "up" => {
                self.selected = rows.get(at.map_or(0, |i| i.saturating_sub(1))).map(|r| r.key.clone());
            }
            "right" => {
                if let Some(r) = row.filter(|r| r.expandable && !self.open.contains(&r.key)) {
                    self.open.insert(r.key.clone());
                }
            }
            "left" => {
                if let Some(r) = row
                    && !self.open.remove(&r.key)
                    && let Some(parent) = rows[..at.unwrap_or(0)].iter().rev().find(|p| p.depth < r.depth)
                {
                    self.selected = Some(parent.key.clone());
                }
            }
            "enter" => {
                if let Some(key) = row.map(|r| r.key.clone()) {
                    self.activate(&key, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Focusable for MavenPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MavenPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (offline, skip_tests, basic) = (self.options.offline, self.options.skip_tests, self.options.basic_phases);
        let has_run = self.selected.as_ref().is_some_and(|k| self.config(k, cx).is_some());
        let node = self.selected.as_ref().and_then(|key| self.build_node(key, cx));
        let plugin_buttons = buildtools::toolbar("maven", node.as_ref(), &self.backend, cx);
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
            .child(if self.is_syncing() {
                button("maven-cancel", "stop", "Cancel Reload", false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_reload(cx)))
            } else {
                button("maven-reload", "refresh", "Reload All Maven Projects", false, self.model.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx)))
            })
            .child(sep())
            .child(button("maven-run", "run", "Run Maven Build", false, has_run).when(has_run, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    if let Some(key) = this.selected.clone() {
                        this.run_row(&key, cx);
                    }
                }))
            }))
            .child(
                button("maven-offline", "build-offline", "Toggle Offline Mode", offline, true)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_offline(!offline, cx))),
            )
            .child(
                button("maven-skip-tests", "skip-tests", "Toggle 'Skip Tests' Mode", skip_tests, true)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_skip_tests(!skip_tests, cx))),
            )
            .child(
                button("maven-basic-phases", "maven-goal", "Show Basic Phases Only", basic, true)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_basic_phases(!basic, cx))),
            )
            .child(sep())
            .child(
                button("maven-expand", "expand-all", "Expand All", false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.expand_all(cx))),
            )
            .child(
                button("maven-collapse", "collapse-all", "Collapse All", false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
            )
            .child(button("maven-output", "toolwindow-build", "Sync Output", output_open, true).on_click(cx.listener(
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
                .id("maven-banner")
                .debug_selector(|| "maven-banner".into())
                .flex_none()
                .px_2()
                .py_1()
                .text_size(metrics::fs_small())
                .text_color(if error { p.danger } else { p.fg_muted })
                .max_h(px(80.))
                .overflow_y_scroll()
                .child(text.lines().next().unwrap_or_default().to_owned())
        });
        let rows = self.rows(cx);
        let body = if rows.is_empty() {
            let text = if self.loaded { "No Maven projects" } else { "Loading\u{2026}" };
            div().id("maven-empty").p(px(12.)).text_color(p.fg_muted).child(text).into_any_element()
        } else {
            div()
                .id("maven-rows")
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
                "maven-menu",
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
            .id("maven-panel")
            .key_context("MavenPanel")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &ReloadMaven, _, cx| this.reload(cx)))
            .on_action(cx.listener(|this, _: &ToggleMavenOffline, _, cx| this.set_offline(!this.options.offline, cx)))
            .on_action(
                cx.listener(|this, _: &ToggleMavenSkipTests, _, cx| this.set_skip_tests(!this.options.skip_tests, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleMavenBasicPhases, _, cx| {
                this.set_basic_phases(!this.options.basic_phases, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenMavenSettingsXml, window, cx| this.open_settings_xml(window, cx)))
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

    fn project(pom: &str, name: &str, modules: &[&str]) -> MavenProject {
        MavenProject {
            pom: pom.into(),
            dir: pom.trim_end_matches("pom.xml").trim_end_matches('/').into(),
            artifact_id: name.into(),
            display_name: name.into(),
            modules: modules.iter().map(|m| m.to_string()).collect(),
            plugins: vec![MavenPlugin {
                group_id: "org.springframework.boot".into(),
                artifact_id: "spring-boot-maven-plugin".into(),
                version: Some("3.5.0".into()),
                prefix: "spring-boot".into(),
                goals: vec!["run".into()],
            }],
            command: "/p/mvnw".into(),
            ..Default::default()
        }
    }

    fn model() -> MavenModel {
        let profile = |id: &str, on| MavenProfile { project_root: None, id: id.into(), active_by_default: on };
        let mut app = project("app/pom.xml", "app", &[]);
        app.aggregated = true;
        let transitive = MavenDependency { group_id: "g".into(), artifact_id: "deep".into(), ..Default::default() };
        app.dependencies = vec![MavenDependency {
            group_id: "g".into(),
            artifact_id: "a".into(),
            version: Some("1".into()),
            scope: "test".into(),
            children: vec![transitive],
            ..Default::default()
        }];
        let mut model = MavenModel::default();
        model.projects = vec![project("pom.xml", "shop", &["app/pom.xml"]), app];
        model.profiles = vec![profile("prod", false), profile("Dev", true)];
        model
    }

    fn labels(open: &[&str], options: &Options) -> Vec<String> {
        let open = open.iter().map(|k| k.to_string()).collect();
        rows(&model(), &[], Path::new("/p"), &open, options)
            .into_iter()
            .map(|r| format!("{}{}", "  ".repeat(r.depth), r.label))
            .collect()
    }

    #[test]
    fn modules_nest_and_the_dependencies_unfold() {
        assert_eq!(
            labels(&["|pom.xml", "|app/pom.xml", "|app/pom.xml:deps", "|app/pom.xml:deps/g:a:0"], &Options::default()),
            [
                "Profiles",
                "shop",
                "  Lifecycle",
                "  Plugins",
                "  app",
                "    Lifecycle",
                "    Plugins",
                "    Dependencies",
                "      g:a:1",
                "        g:deep",
            ]
        );
    }

    #[test]
    fn the_lifecycle_lists_the_basic_phases_or_all_of_them() {
        let open = ["|pom.xml", "|pom.xml:lifecycle"];
        let count = |basic_phases| {
            let options = Options { basic_phases, ..Default::default() };
            labels(&open, &options).iter().filter(|l| l.starts_with("    ")).count()
        };
        assert_eq!((count(true), count(false)), (LIFECYCLE.len(), ALL_PHASES.len()));
        assert!(LIFECYCLE.iter().all(|p| ALL_PHASES.contains(p)));
    }

    #[test]
    fn a_goal_runs_with_the_toggles_and_the_coordinates_of_its_plugin() {
        let m = model();
        let run = |goals: &[&str], options: &Options| {
            let goals: Vec<String> = goals.iter().map(|g| g.to_string()).collect();
            goal_config(Path::new("/p"), &m.projects[1], &goals, &m.profiles, options)
        };
        let plain = run(&["test"], &Options::default());
        assert_eq!((plain.args.as_slice(), plain.is_test), (["test".to_owned()].as_slice(), true));
        assert_eq!(plain.name, "app [test]");
        assert_eq!(plain.cwd.unwrap().0, Path::new("/p/app"));
        let goal = run(&["spring-boot:run"], &Options::default());
        assert_eq!(goal.args, ["org.springframework.boot:spring-boot-maven-plugin:3.5.0:run"]);
        let profiles = [("prod".to_owned(), true), ("Dev".to_owned(), false)].into();
        let all = Options { offline: true, skip_tests: true, profiles, ..Default::default() };
        let full = run(&["install"], &all);
        assert_eq!(full.args, ["install", "-o", "-DskipTests", "-Pprod,!Dev"]);
        assert!(!full.is_test);
        assert_eq!(run(&["install", "-Pqa", "--offline"], &all).args, ["install", "-Pqa", "--offline", "-DskipTests"]);
    }

    #[test]
    fn an_alternate_pom_is_named_and_passed_to_maven() {
        let mut m = model();
        let mut alternate = project("pom-dev.xml", "shop", &[]);
        alternate.dir = String::new();
        m.projects.push(alternate);
        let (root, options) = (Path::new("/p"), Options::default());
        let run = |i: usize, goals: &[&str]| {
            let goals: Vec<String> = goals.iter().map(|g| g.to_string()).collect();
            goal_config(root, &m.projects[i], &goals, &[], &options)
        };
        let config = run(2, &["test"]);
        assert_eq!(config.args, ["test", "-f", "pom-dev.xml"]);
        assert_eq!(config.name, "pom-dev.xml (shop) [test]");
        assert!(config.is_test);
        assert_eq!(run(2, &["test", "--file=other.xml"]).args, ["test", "--file=other.xml"]);
        assert_eq!(run(0, &["test"]).args, ["test"]);
        let saved = RunConfig { id: "user:1".into(), ..run(0, &["verify"]) };
        let configs = [config, run(0, &["test"]), saved];
        let own = |i: usize| -> Vec<&str> {
            run_configs(&m.projects[i], &configs, root).into_iter().map(|c| c.id.as_str()).collect()
        };
        assert_eq!(own(2), ["maven:goal:pom-dev.xml:test"]);
        assert_eq!(own(0), ["maven:goal:pom.xml:test", "user:1"]);
        let shown = rows(&m, &[], root, &HashSet::new(), &options);
        assert!(shown.iter().any(|r| r.label == "pom-dev.xml (shop)"));
        assert!(is_build_file(Path::new("/p/pom-dev.xml")) && !is_build_file(Path::new("/p/build.xml")));
    }

    #[test]
    fn a_profile_goes_from_its_default_through_both_choices() {
        let m = model();
        let mut options = Options::default();
        let mut seen = Vec::new();
        for _ in 0..3 {
            let choice = next_choice(&m.profiles[1], &options);
            seen.push(choice);
            match choice {
                Some(on) => options.profiles.insert("Dev".into(), on),
                None => options.profiles.remove("Dev"),
            };
        }
        assert_eq!(seen, [Some(false), Some(true), None], "active by default");
        assert_eq!(next_choice(&m.profiles[0], &options), Some(true));
    }

    #[test]
    fn settings_xml_is_the_configured_one_then_the_one_of_maven_config() {
        let dir = tempfile::tempdir().unwrap();
        let home = Path::new("/home/me");
        assert_eq!(settings_xml(dir.path(), "", home), home.join(".m2/settings.xml"));
        std::fs::create_dir(dir.path().join(".mvn")).unwrap();
        std::fs::write(dir.path().join(".mvn/maven.config"), "-T\n4\n-s\nci/settings.xml\n").unwrap();
        assert_eq!(settings_xml(dir.path(), "", home), dir.path().join("ci/settings.xml"));
        assert_eq!(settings_xml(dir.path(), "~/m2.xml", home), home.join("m2.xml"));
    }
}
