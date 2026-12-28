//! The sbt tool window: each build's root project with its tasks, dependencies, sbt run configurations and the build's
//! other projects. A task runs in the Run window; Reload asks sbt for the projects, their folders and their libraries;
//! builds in other folders can be linked and unlinked.

use crate::backend::{Backend, BackendEvent};
use crate::icons;
use crate::loadchanges::{LoadChanges, LoadTool};
use crate::theme::{self, metrics};
use crate::workspace::{ToolId, Workspace};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_build::{BuildModel, SbtBuild, SbtProject};
use ide_core::{IdeEvent, RequestId};
use ide_host::ops::{self, Channel};
use ide_run::RunConfig;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

actions!(sbt, [ReloadSbt]);

/// The tasks listed for every project.
pub const TASKS: [&str; 8] = ["compile", "test", "run", "clean", "package", "doc", "update", "publishLocal"];

/// What a row stands for; `build` and `project` index the model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Project {
        build: usize,
        project: usize,
    },
    /// Tasks, Dependencies, Run Configurations.
    Folder,
    Task {
        build: usize,
        project: usize,
        task: &'static str,
    },
    /// `group:name:version`.
    Dependency(String),
    Run(String),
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

fn project_key(build: &SbtBuild, project: &SbtProject) -> String {
    format!("{}|{}", build.dir, project.id)
}

/// `dir` without `.` and trailing separators, so that `./app/` and `app` are one folder.
fn plain(dir: &Path) -> PathBuf {
    dir.components().filter(|c| *c != Component::CurDir).collect()
}

struct Tree<'a> {
    builds: &'a [SbtBuild],
    configs: &'a [RunConfig],
    root: &'a Path,
    open: &'a HashSet<String>,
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

    fn project(&mut self, b: usize, i: usize, depth: usize) {
        let build = &self.builds[b];
        let project = &build.projects[i];
        let key = project_key(build, project);
        let open = self.push(&key, depth, Node::Project { build: b, project: i }, &project.id, "file-scala", true);
        if let (true, Some(version), Some(row)) = (project.root, &build.version, self.out.last_mut()) {
            row.detail = Some(format!("sbt {version}"));
        }
        if !open {
            return;
        }
        let depth = depth + 1;
        let tasks = format!("{key}:tasks");
        if self.push(&tasks, depth, Node::Folder, "Tasks", "folder", true) {
            for task in TASKS {
                let node = Node::Task { build: b, project: i, task };
                self.push(&format!("{tasks}:{task}"), depth + 1, node, task, "build-task", false);
            }
        }
        let libraries = format!("{key}:deps");
        if !project.dependencies.is_empty()
            && self.push(&libraries, depth, Node::Folder, "Dependencies", "folder", true)
        {
            for d in &project.dependencies {
                let name = format!("{}:{}:{}", d.group, d.name, d.version);
                let node = Node::Dependency(name.clone());
                self.push(&format!("{libraries}:{name}"), depth + 1, node, &name, "folder-library", false);
            }
        }
        if !project.root {
            return;
        }
        let dir = plain(&self.root.join(&build.dir));
        let here = |c: &&RunConfig| {
            c.kind == "sbt"
                && plain(&ide_core::host_path::join(self.root, c.cwd.as_ref().map_or(Path::new(""), |d| &d.0))) == dir
        };
        let runs: Vec<&RunConfig> = self.configs.iter().filter(here).collect();
        let folder = format!("{key}:runs");
        if !runs.is_empty() && self.push(&folder, depth, Node::Folder, "Run Configurations", "folder", true) {
            for c in runs {
                let node = Node::Run(c.id.clone());
                self.push(&format!("{folder}:{}", c.id), depth + 1, node, &c.name, "build-task", false);
            }
        }
        for (other, p) in build.projects.iter().enumerate() {
            if !p.root {
                self.project(b, other, depth);
            }
        }
    }
}

/// The rows on screen: every build's root project, opened as `open` says.
pub fn rows(builds: &[SbtBuild], configs: &[RunConfig], root: &Path, open: &HashSet<String>) -> Vec<Row> {
    let mut tree = Tree { builds, configs, root, open, out: Vec::new() };
    for (b, build) in builds.iter().enumerate() {
        if let Some(i) = build.projects.iter().position(|p| p.root) {
            tree.project(b, i, 0);
        }
    }
    tree.out
}

/// The configuration that runs `task`: unscoped in the root project, else as `project/task`.
pub fn task_config(root: &Path, build: &SbtBuild, project: &SbtProject, task: &str) -> RunConfig {
    RunConfig {
        id: format!("sbt:task:{}:{}:{task}", build.dir, project.id),
        name: format!("{} [{task}]", project.id),
        kind: "sbt".into(),
        command: build.command.clone(),
        args: vec![if project.root { task.to_owned() } else { format!("{}/{task}", project.id) }],
        cwd: Some(plain(&root.join(&build.dir)).into()),
        env: BTreeMap::new(),
        detected: false,
        is_test: task == "test",
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// Whether a change of `path` can change what sbt reports.
fn is_build_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "sbt")
        || path.parent().is_some_and(|d| d.file_name().is_some_and(|n| n == "project"))
            && path.extension().is_some_and(|e| e == "scala" || e == "properties")
}

enum Sync {
    Idle,
    Running { request: RequestId, message: String },
}

pub struct SbtPanel {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    root: Option<PathBuf>,
    builds: Option<Vec<SbtBuild>>,
    open: HashSet<String>,
    selected: Option<String>,
    sync: Sync,
    error: Option<String>,
    output: Entity<crate::syncoutput::SyncOutput>,
    load_changes: Entity<LoadChanges>,
    menu: Option<(String, Point<Pixels>)>,
    focus: FocusHandle,
    _events: Subscription,
}

const MENU_RUN: usize = 0;
const MENU_EDIT: usize = 1;
const MENU_OPEN: usize = 2;
const MENU_RELOAD: usize = 3;
const MENU_COPY: usize = 4;
const MENU_UNLINK: usize = 5;

impl SbtPanel {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        backend: Backend,
        load_changes: Entity<LoadChanges>,
        cx: &mut Context<Self>,
    ) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. }) => this.load(cx),
            BackendEvent::Ide(IdeEvent::SettingsChanged { key }) if "languages.sbt.home".starts_with(key.as_str()) => {
                this.load(cx)
            }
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
            builds: None,
            open: HashSet::new(),
            selected: None,
            sync: Sync::Idle,
            error: None,
            output,
            load_changes,
            menu: None,
            focus: cx.focus_handle(),
            _events: events,
        }
    }

    pub fn project_opened(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.root = Some(root);
        self.builds = None;
        self.open.clear();
        self.error = None;
        self.load(cx);
    }

    /// The project became trusted: its builds can be read now.
    pub fn trusted(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.load(cx);
    }

    /// The sbt builds of the project, `None` until they were read.
    pub fn builds(&self) -> Option<&[SbtBuild]> {
        self.builds.as_deref()
    }

    pub fn is_syncing(&self) -> bool {
        matches!(self.sync, Sync::Running { .. })
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// What sbt printed during the last reload.
    pub fn output(&self) -> &Entity<crate::syncoutput::SyncOutput> {
        &self.output
    }

    pub fn rows(&self, cx: &App) -> Vec<Row> {
        let (Some(builds), Some(root)) = (&self.builds, &self.root) else { return Vec::new() };
        let run = self.workspace.upgrade().map(|w| w.read(cx).run_bar().read(cx).run().clone());
        let configs = run.as_ref().map(|r| r.read(cx).configs()).unwrap_or_default();
        rows(builds, configs, root, &self.open)
    }

    /// The labels of the rows on screen, indented by two spaces a level.
    pub fn visible_rows(&self, cx: &App) -> Vec<String> {
        self.rows(cx).iter().map(|r| format!("{}{}", "  ".repeat(r.depth), r.label)).collect()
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
                    Err(e) if this.builds.is_none() => this.error = Some(e.message),
                    Err(_) => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_model(&mut self, model: BuildModel, cx: &mut Context<Self>) {
        if self.builds.is_none() {
            let roots = model.sbt.iter().flat_map(|b| b.projects.iter().filter(|p| p.root).map(|p| project_key(b, p)));
            self.open.extend(roots);
        }
        self.builds = Some(model.sbt);
        self.publish_stale(cx);
    }

    /// Tells the editors which build files offer Load sbt Changes.
    fn publish_stale(&self, cx: &mut Context<Self>) {
        let Some(root) = &self.root else { return };
        let mut files = HashMap::new();
        if !self.is_syncing() {
            for build in self.builds.iter().flatten().filter(|b| b.stale && b.synced_at.is_some()) {
                files.extend(ide_build::sbt::build_files(&root.join(&build.dir)).into_iter().map(|f| (f, None)));
            }
        }
        self.load_changes.update(cx, |c, cx| c.set(LoadTool::Sbt, files, cx));
    }

    /// Link sbt Projects: the builds of `files` (`build.sbt`, or their folders) are imported next to the others.
    pub fn link(&mut self, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        let paths = files.iter().map(|f| f.display().to_string()).collect();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::build::sbt_link_projects(&host, &w, paths).await });
        self.apply_model(task, cx);
    }

    /// Unlink sbt Project: the build in `dir` is no longer imported; its files and saved configurations stay.
    pub fn unlink(&mut self, dir: String, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::build::sbt_unlink_projects(&host, &w, vec![dir]).await
        });
        self.apply_model(task, cx);
    }

    fn apply_model(&mut self, task: Task<ide_core::IdeResult<BuildModel>>, cx: &mut Context<Self>) {
        let root = self.root.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.root != root {
                    return;
                }
                match result {
                    Ok(model) => {
                        this.error = None;
                        this.set_model(model, cx)
                    }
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
            files: true,
            directories: true,
            multiple: true,
            prompt: Some("Link".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                this.update(cx, |this, cx| this.link(paths, cx)).ok();
            }
        })
        .detach();
    }

    fn ask_unlink(&mut self, build: usize, window: &mut Window, cx: &mut Context<Self>) {
        use crate::prompt::{Choice, Prompt};
        let Some(ws) = self.workspace.upgrade() else { return };
        let Some(dir) = self.builds.as_ref().and_then(|b| b.get(build)).map(|b| b.dir.clone()) else { return };
        // A build outside the project isn't in the Project view.
        let body = if Path::new(&dir).is_absolute() {
            "Remove this build from sbt? Its files stay on disk; link its build.sbt again to restore it."
        } else {
            "Remove this build from sbt? Files will remain in the Project view; link its build.sbt again to restore it."
        };
        let this = cx.entity();
        let prompt = Prompt {
            title: "Unlink sbt project?".into(),
            body: body.into(),
            input: None,
            choices: vec![
                Choice::new("Unlink", move |_, _, cx| this.update(cx, |t, cx| t.unlink(dir.clone(), cx))).primary(),
                Choice::cancel(),
            ],
        };
        ws.read(cx).overlay().clone().update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Reload All sbt Projects: sbt evaluates every build again.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.is_syncing() || self.builds.as_ref().is_none_or(Vec::is_empty) {
            return;
        }
        let request = RequestId::next();
        self.sync = Sync::Running { request, message: "Reloading sbt projects\u{2026}".into() };
        self.error = None;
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
            ops::build::sbt_sync(&host, &w, request, progress).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.sync = Sync::Idle;
                match result {
                    Ok(model) => this.set_model(model, cx),
                    Err(e) => {
                        if e.kind != ide_core::error::ErrorKind::Cancelled {
                            this.error = Some(e.message);
                        }
                        // The builds that could be read, and the files the failed one was read from.
                        this.load(cx);
                    }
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

    pub fn expand_all(&mut self, cx: &mut Context<Self>) {
        loop {
            let before = self.open.len();
            let closed: Vec<String> = self.rows(cx).into_iter().filter(|r| r.expandable).map(|r| r.key).collect();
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

    fn row(&self, key: &str, cx: &App) -> Option<Row> {
        self.rows(cx).into_iter().find(|r| r.key == key)
    }

    /// The configuration a task or run configuration row starts.
    pub fn config(&self, key: &str, cx: &App) -> Option<RunConfig> {
        match self.row(key, cx)?.node {
            Node::Task { build, project, task } => {
                let build = self.builds.as_ref()?.get(build)?;
                Some(task_config(self.root.as_ref()?, build, build.projects.get(project)?, task))
            }
            Node::Run(id) => {
                let run = self.workspace.upgrade()?.read(cx).run_bar().read(cx).run().clone();
                run.read(cx).configs().iter().find(|c| c.id == id).cloned()
            }
            _ => None,
        }
    }

    pub fn run_row(&mut self, key: &str, cx: &mut Context<Self>) {
        let (Some(config), Some(ws)) = (self.config(key, cx), self.workspace.upgrade()) else { return };
        let run = ws.read(cx).run_bar().read(cx).run().clone();
        run.update(cx, |r, cx| r.start(config, cx));
        ws.update(cx, |w, cx| w.show_tool(ToolId::Run, cx));
    }

    fn edit_row(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut config) = self.config(key, cx) else { return };
        if config.id.starts_with("sbt:task:") {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            config.id = format!("user:{:x}", now.map_or(0, |d| d.as_nanos()));
        }
        let Some(ws) = self.workspace.upgrade() else { return };
        let bar = ws.read(cx).run_bar().clone();
        bar.update(cx, |b, cx| b.edit_with(config, window, cx));
    }

    /// Enter or a double click: runs a task or configuration, opens or closes anything else.
    fn activate(&mut self, key: &str, cx: &mut Context<Self>) {
        match self.row(key, cx) {
            Some(Row { node: Node::Task { .. } | Node::Run(_), .. }) => self.run_row(key, cx),
            Some(row) if row.expandable => self.toggle(key, cx),
            _ => {}
        }
    }

    fn open_build(&mut self, build: usize, window: &mut Window, cx: &mut Context<Self>) {
        let dir = self.builds.as_ref().and_then(|b| b.get(build)).map(|b| b.dir.clone());
        if let (Some(root), Some(dir), Some(ws)) = (&self.root, dir, self.workspace.upgrade()) {
            let file = root.join(dir).join("build.sbt");
            ws.update(cx, |w, cx| w.open_file(file, None, window, cx));
        }
    }

    fn on_menu(&mut self, id: usize, key: String, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        match (id, self.row(&key, cx).map(|r| r.node)) {
            (MENU_RUN, _) => self.run_row(&key, cx),
            (MENU_EDIT, _) => self.edit_row(&key, window, cx),
            (MENU_OPEN, Some(Node::Project { build, .. })) => self.open_build(build, window, cx),
            (MENU_RELOAD, _) => self.reload(cx),
            (MENU_UNLINK, Some(Node::Project { build, .. })) => self.ask_unlink(build, window, cx),
            (MENU_COPY, Some(Node::Dependency(name))) => cx.write_to_clipboard(ClipboardItem::new_string(name)),
            _ => {}
        }
        cx.notify();
    }

    fn menu_rows(&self, key: &str, cx: &App) -> Vec<crate::ctxpop::Row> {
        use crate::ctxpop::Row as R;
        match self.row(key, cx).map(|r| r.node) {
            Some(Node::Task { .. } | Node::Run(_)) => {
                vec![R::item(MENU_RUN, "Run"), R::item(MENU_EDIT, "Edit Run Configuration\u{2026}")]
            }
            Some(Node::Project { build, project }) => {
                let mut rows =
                    vec![R::item(MENU_OPEN, "Open build.sbt"), R::Sep, R::item(MENU_RELOAD, "Reload All sbt Projects")];
                let builds = self.builds.as_deref().unwrap_or_default();
                if builds.get(build).and_then(|b| b.projects.get(project)).is_some_and(|p| p.root) {
                    rows.push(R::item(MENU_UNLINK, "Unlink sbt Project"));
                }
                rows
            }
            Some(Node::Dependency(_)) => vec![R::item(MENU_COPY, "Copy Coordinates")],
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
            Node::Folder => crate::locale::text(&row.label).to_string(),
            _ => row.label.clone(),
        };
        let (fold, click, menu) = (key.clone(), key.clone(), key.clone());
        div()
            .id(SharedString::from(format!("sbt-row-{key}")))
            .debug_selector(move || format!("sbt-row-{name}"))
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
            .child(div().id(SharedString::from(format!("sbt-fold-{key}"))).size(px(14.)).flex_none().when(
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
            .child(icons::icon(row.icon, metrics::ICON, cx))
            .child(div().flex_none().child(label))
            .children(
                row.detail
                    .clone()
                    .map(|d| div().truncate().text_color(p.fg_muted).text_size(metrics::fs_small()).child(d)),
            )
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
            "up" => self.selected = rows.get(at.map_or(0, |i| i.saturating_sub(1))).map(|r| r.key.clone()),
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

impl Focusable for SbtPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SbtPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let has_run = self.selected.as_ref().is_some_and(|k| self.config(k, cx).is_some());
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
        let sep = || div().w(px(1.)).h(px(16.)).mx(px(2.)).bg(cx.theme().border);
        let output_open = self.output.read(cx).is_open();
        let found = self.builds.as_ref().is_some_and(|b| !b.is_empty());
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
                button("sbt-cancel", "stop", "Cancel Reload", false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_reload(cx)))
            } else {
                button("sbt-reload", "refresh", "Reload All sbt Projects", false, found)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx)))
            })
            .child(
                button("sbt-link", "plus", "Link sbt Projects\u{2026}", false, true)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_link(window, cx))),
            )
            .child(sep())
            .child(button("sbt-run", "run", "Run sbt Task", false, has_run).when(has_run, |d| {
                d.on_click(cx.listener(|this, _, _, cx| {
                    if let Some(key) = this.selected.clone() {
                        this.run_row(&key, cx);
                    }
                }))
            }))
            .child(sep())
            .child(
                button("sbt-expand", "expand-all", "Expand All", false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.expand_all(cx))),
            )
            .child(
                button("sbt-collapse", "collapse-all", "Collapse All", false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
            )
            .child(button("sbt-output", "toolwindow-build", "Sync Output", output_open, true).on_click(cx.listener(
                |this, _, _, cx| {
                    this.output.update(cx, |o, cx| o.toggle(cx));
                    cx.notify();
                },
            )))
            .child(button("sbt-settings", "settings", "sbt Settings\u{2026}", false, true).on_click(cx.listener(
                |this, _, window, cx| {
                    let backend = this.backend.clone();
                    window.defer(cx, move |window, cx| crate::settings::open(backend, Some("build.sbt"), window, cx));
                },
            )));
        let banner = match &self.sync {
            Sync::Running { message, .. } => Some((message.clone(), false)),
            Sync::Idle => self.error.clone().map(|e| (e, true)),
        };
        let banner = banner.map(|(text, error)| {
            div()
                .id("sbt-banner")
                .debug_selector(|| "sbt-banner".into())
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
            let text =
                if self.builds.is_some() || self.error.is_some() { "No sbt projects" } else { "Loading\u{2026}" };
            div().id("sbt-empty").p(px(12.)).text_color(p.fg_muted).child(text).into_any_element()
        } else {
            div()
                .id("sbt-rows")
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
            let (panel, close) = (cx.entity(), cx.entity());
            crate::ctxpop::menu(
                "sbt-menu",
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
            .id("sbt-panel")
            .key_context("SbtPanel")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .on_action(cx.listener(|this, _: &ReloadSbt, _, cx| this.reload(cx)))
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

    fn project(id: &str, root: bool) -> SbtProject {
        SbtProject { id: id.into(), dir: if root { "" } else { id }.into(), root, dependencies: Vec::new() }
    }

    fn build() -> SbtBuild {
        let mut core = project("core", false);
        core.dependencies.push(ide_build::sbt::SbtDependency {
            group: "org.typelevel".into(),
            name: "cats-core_2.13".into(),
            version: "2.12.0".into(),
        });
        SbtBuild {
            dir: "svc".into(),
            command: "./sbt".into(),
            version: Some("1.10.7".into()),
            projects: vec![project("shop", true), core],
            synced_at: None,
            stale: false,
        }
    }

    #[test]
    fn projects_list_their_tasks_libraries_and_the_build_its_configurations() {
        let builds = [build()];
        let mut own = task_config(Path::new("/p"), &builds[0], &builds[0].projects[0], "run");
        own.cwd = Some(PathBuf::from("./svc/").into());
        own.name = "sbt run".into();
        let mut elsewhere = own.clone();
        elsewhere.cwd = None;
        let labels = |open: &[&str]| -> Vec<String> {
            let open = open.iter().map(|k| k.to_string()).collect();
            let rows = rows(&builds, &[own.clone(), elsewhere.clone()], Path::new("/p"), &open);
            rows.iter().map(|r| format!("{}{}", "  ".repeat(r.depth), r.label)).collect()
        };
        assert_eq!(labels(&[]), ["shop"]);
        assert_eq!(
            labels(&["svc|shop", "svc|shop:runs", "svc|core", "svc|core:deps"]),
            [
                "shop",
                "  Tasks",
                "  Run Configurations",
                "    sbt run",
                "  core",
                "    Tasks",
                "    Dependencies",
                "      org.typelevel:cats-core_2.13:2.12.0",
            ]
        );
    }

    #[test]
    fn a_task_is_scoped_with_its_project_except_in_the_root() {
        let b = build();
        let root = task_config(Path::new("/p"), &b, &b.projects[0], "test");
        assert_eq!(
            (root.command.as_str(), root.args.as_slice(), root.is_test),
            ("./sbt", ["test".into()].as_slice(), true)
        );
        assert_eq!(root.cwd.unwrap().0, Path::new("/p/svc"));
        let core = task_config(Path::new("/p"), &b, &b.projects[1], "compile");
        assert_eq!((core.args.as_slice(), core.is_test), (["core/compile".into()].as_slice(), false));
    }

    #[test]
    fn build_files_are_the_definition_and_its_plugins() {
        for (path, is) in [
            ("/p/build.sbt", true),
            ("/p/project/plugins.sbt", true),
            ("/p/project/build.properties", true),
            ("/p/project/Deps.scala", true),
            ("/p/src/Main.scala", false),
        ] {
            assert_eq!(is_build_file(Path::new(path)), is, "{path}");
        }
    }
}
