//! The Cargo tool window: the workspace's members with their targets and features (`cargo metadata`), the dev /
//! release profile, and a cargo command line with history. Double-click (or Enter) on a target runs it; the features
//! checked here and the profile go to rust-analyzer and to the IDE's own cargo runs (`targets::with_cargo_options`).
//! Each member's Dependencies list its crates from `Cargo.lock`, transitive ones below them; double-click, Enter or
//! Cmd+click opens a crate's source.

use crate::backend::Backend;
use crate::icons;
use crate::theme::{self, metrics};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops;
use ide_run::RunConfig;
use ide_sdk::cargo::{CargoPackage, CargoTarget, CargoWorkspace, PublishPlan};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

actions!(cargo, [ShowPublishOrder]);

/// The id prefix of the configurations the window makes for targets.
pub const TARGET_ID: &str = "cargo-window:";
const HISTORY: usize = 20;

pub enum CargoEvent {
    Run(Box<RunConfig>),
    Debug(Box<RunConfig>),
    /// A crate's source file to open.
    Open(PathBuf),
    /// The publish order of the named package, to show.
    PublishOrder(String, Box<PublishPlan>),
    /// Show Publish Order was asked for with several packages and none selected.
    SelectMember,
}

impl EventEmitter<CargoEvent> for CargoPanel {}

enum Load {
    Idle,
    Loading,
    Loaded(CargoWorkspace),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Package(usize),
    Targets(usize),
    Target(usize, usize),
    Features(usize),
    Feature(usize, usize),
    Dependencies(usize),
    /// A package's crate: the index of its chain of `Cargo.lock` packages in `CargoPanel::chains`.
    Dependency(usize, usize),
}

/// A package of `Cargo.lock` and the packages it depends on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locked {
    pub name: String,
    pub version: String,
    /// `source` of the lock (`registry+https://…`), empty for a member or a path dependency.
    pub source: String,
    /// From a registry: its source sits in the cargo home.
    pub registry: bool,
    pub deps: Vec<usize>,
}

/// The packages of a `Cargo.lock` with their dependencies resolved to indices (`name`, `name version` or
/// `name version (source)`).
pub fn lock_graph(lock: &str) -> Vec<Locked> {
    let Ok(lock) = lock.parse::<toml::Table>() else { return Vec::new() };
    let Some(packages) = lock.get("package").and_then(toml::Value::as_array) else { return Vec::new() };
    let field = |p: &toml::Value, key: &str| p.get(key).and_then(toml::Value::as_str).unwrap_or("").to_owned();
    let mut by_name: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
    for (i, p) in packages.iter().enumerate() {
        by_name.entry(field(p, "name")).or_default().push(i);
    }
    packages
        .iter()
        .map(|p| {
            let deps = p.get("dependencies").and_then(toml::Value::as_array).into_iter().flatten();
            let deps = deps.filter_map(toml::Value::as_str).filter_map(|d| {
                let mut parts = d.splitn(3, ' ');
                let (name, version, source) = (parts.next()?, parts.next(), parts.next());
                let source = source.map(|s| s.trim_start_matches('(').trim_end_matches(')'));
                by_name.get(name)?.iter().copied().find(|&i| {
                    version.is_none_or(|v| field(&packages[i], "version") == v)
                        && source.is_none_or(|s| field(&packages[i], "source") == s)
                })
            });
            let source = field(p, "source");
            Locked {
                name: field(p, "name"),
                version: field(p, "version"),
                registry: source.starts_with("registry+") || source.starts_with("sparse+"),
                source,
                deps: deps.collect(),
            }
        })
        .collect()
}

/// Where the cargo home at `home` unpacked a registry crate: in the folder of its registry's host
/// (`registry/src/index.crates.io-<hash>`), else, for a mirror that replaces the source, wherever it is.
fn registry_source(home: &Path, locked: &Locked) -> Option<PathBuf> {
    let found = crate::modules::registry_sources(home, &[(locked.name.clone(), locked.version.clone())]);
    let url = locked.source.split_once('+').map_or("", |(_, url)| url);
    let host = url.split_once("://").map_or(url, |(_, rest)| rest).split(['/', ':']).next().unwrap_or("");
    let of_host = |d: &PathBuf| {
        let registry = d.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned());
        !host.is_empty() && registry.is_some_and(|r| r.strip_prefix(host).is_some_and(|rest| rest.starts_with('-')))
    };
    found.iter().find(|d| of_host(d)).or(found.first()).cloned()
}

/// The file a crate's source opens at: its `src/lib.rs`, else its manifest.
pub fn crate_entry(dir: &Path) -> PathBuf {
    let lib = dir.join("src/lib.rs");
    if lib.is_file() { lib } else { dir.join("Cargo.toml") }
}

/// Targets by kind as RustRover lists them: library, binaries, examples, tests, benches, then build scripts.
fn kind_order(kind: &str) -> usize {
    ["lib", "proc-macro", "bin", "example", "test", "bench"].iter().position(|k| *k == kind).unwrap_or(6)
}

fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "lib" | "proc-macro" => "folder-library",
        "bin" => "run",
        "example" => "file-rust",
        "test" => "folder-test",
        "bench" => "profile",
        _ => "toolwindow-build",
    }
}

/// `row` of the `old` model as the `new` one lists it, by package, target and feature names; `None` when it is gone.
fn restore(old: &CargoWorkspace, new: &CargoWorkspace, row: Row) -> Option<Row> {
    let package = |p: usize| {
        let before = old.packages.get(p)?;
        let at = new.packages.iter().position(|n| n.name == before.name)?;
        Some((at, before, &new.packages[at]))
    };
    Some(match row {
        Row::Package(p) => Row::Package(package(p)?.0),
        Row::Targets(p) => Row::Targets(package(p)?.0),
        Row::Features(p) => Row::Features(package(p)?.0),
        Row::Dependencies(p) => Row::Dependencies(package(p)?.0),
        Row::Target(p, t) => {
            let (at, before, now) = package(p)?;
            let target = before.targets.get(t)?;
            Row::Target(at, now.targets.iter().position(|n| n.name == target.name && n.kind == target.kind)?)
        }
        Row::Feature(p, f) => {
            let (at, before, now) = package(p)?;
            let name = &before.features.get(f)?.name;
            Row::Feature(at, now.features.iter().position(|n| n.name == *name)?)
        }
        Row::Dependency(..) => return None,
    })
}

/// The configuration a target runs as: a binary or example runs, a test or bench target runs its tests, a library
/// and the rest build. Required features are named; the chosen ones and the profile are added when it starts.
pub fn target_config(root: &std::path::Path, package: &CargoPackage, target: &CargoTarget) -> RunConfig {
    let p = ["-p".to_owned(), package.name.clone()];
    let (sub, select): (&str, Vec<String>) = match target.kind.as_str() {
        "bin" => ("run", vec!["--bin".into(), target.name.clone()]),
        "example" => ("run", vec!["--example".into(), target.name.clone()]),
        "test" => ("test", vec!["--test".into(), target.name.clone()]),
        "bench" => ("bench", vec!["--bench".into(), target.name.clone()]),
        "lib" | "proc-macro" => ("build", vec!["--lib".into()]),
        _ => ("build", Vec::new()),
    };
    let mut args: Vec<String> = std::iter::once(sub.to_owned()).chain(p).chain(select).collect();
    if !target.required_features.is_empty() {
        let required = target.required_features.iter().map(|f| format!("{}/{f}", package.name));
        args.extend(["--features".to_owned(), required.collect::<Vec<_>>().join(",")]);
    }
    RunConfig {
        id: format!("{TARGET_ID}{}:{}:{}", package.name, target.kind, target.name),
        name: target.name.clone(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args,
        cwd: Some(root.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: matches!(sub, "test" | "bench"),
        debug_adapter: Some("codelldb".into()),
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// The configuration of a typed cargo command line (`build --release`), run as typed.
pub fn command_config(root: &std::path::Path, line: &str) -> Option<RunConfig> {
    let line = line.trim();
    let line = line.strip_prefix("cargo ").unwrap_or(line).trim();
    let args = ide_run::import::split_args(line);
    let sub = args.iter().find(|a| !a.starts_with('+'))?.clone();
    Some(RunConfig {
        id: "cargo-command".into(),
        name: format!("cargo {line}"),
        kind: "cargo".into(),
        command: "cargo".into(),
        is_test: matches!(sub.as_str(), "test" | "nextest" | "bench" | "t"),
        args,
        cwd: Some(root.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    })
}

/// `history` with `line` as its newest entry, once.
fn remember(history: &mut Vec<String>, line: &str) {
    history.retain(|h| h != line);
    history.push(line.to_owned());
    if history.len() > HISTORY {
        history.remove(0);
    }
}

pub struct CargoPanel {
    backend: Backend,
    focus: FocusHandle,
    load: Load,
    /// The workspace last loaded, while a reload runs: the selection is restored against it.
    previous: Option<CargoWorkspace>,
    /// Show Publish Order was asked for before the project was read: it opens when the load ends.
    publish_when_loaded: bool,
    /// The project's chosen `package/feature`s and profile (Rust settings), as last read or set here.
    features: Vec<String>,
    profile: String,
    collapsed: HashSet<String>,
    /// Dependencies groups and crates are folded until opened.
    expanded: HashSet<String>,
    lock: Vec<Locked>,
    /// The `Cargo.lock` packages from a member to each listed crate, as `rows` last listed them.
    chains: RefCell<Vec<Vec<usize>>>,
    selected: Option<Row>,
    /// Counts the loads asked for (a reload, a project change), so only the latest one's result is shown.
    generation: u64,
    command: Entity<InputState>,
    history: Vec<String>,
    /// Where Up/Down stand in the history; `None` while typing a new line.
    recalled: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl CargoPanel {
    pub fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let command = cx.new(|cx| InputState::new(window, cx).placeholder("Cargo command, e.g. build --release"));
        let subscription = cx.subscribe_in(&command, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.run_command(window, cx);
            }
        });
        Self {
            backend,
            focus: cx.focus_handle(),
            load: Load::Idle,
            previous: None,
            publish_when_loaded: false,
            features: Vec::new(),
            profile: "dev".into(),
            collapsed: HashSet::new(),
            expanded: HashSet::new(),
            lock: Vec::new(),
            chains: RefCell::default(),
            selected: None,
            generation: 0,
            command,
            history: Vec::new(),
            recalled: None,
            _subscriptions: vec![subscription],
        }
    }

    /// The window opened another project: forgets the old one's metadata and loads the new one's when shown.
    pub fn project_changed(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.load = Load::Idle;
        self.previous = None;
        self.publish_when_loaded = false;
        self.lock.clear();
        self.selected = None;
        cx.notify();
    }

    /// Reloads when the window has been loaded or is loading (an unloaded one reads when it is shown).
    pub fn reload_if_shown(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.load, Load::Idle) {
            self.reload(cx);
        }
    }

    /// Reload Project: reads `cargo metadata` and the Rust settings again.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let rust = ops::project::settings_get(&self.backend.host, &self.backend.window).languages.rust;
        (self.features, self.profile) = (rust.features, rust.profile);
        // A reload while one runs keeps the workspace loaded before both.
        if let Load::Loaded(w) = std::mem::replace(&mut self.load, Load::Loading) {
            self.previous = Some(w);
        }
        cx.notify();
        self.generation += 1;
        let generation = self.generation;
        let call = self.backend.call(cx, |host, w| async move { ops::build::cargo_workspace(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            let lock = match &result {
                Ok(w) => {
                    let path = w.root.join("Cargo.lock");
                    let read = cx.background_executor().spawn(async move {
                        std::fs::read_to_string(path).map(|text| lock_graph(&text)).unwrap_or_default()
                    });
                    read.await
                }
                Err(_) => Vec::new(),
            };
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.lock = lock;
                let old = match std::mem::replace(&mut this.load, Load::Idle) {
                    Load::Loaded(w) => Some(w),
                    _ => this.previous.take(),
                };
                this.load = match result {
                    Ok(w) => {
                        this.selected = this.selected.and_then(|row| restore(old.as_ref()?, &w, row));
                        Load::Loaded(w)
                    }
                    Err(e) => {
                        this.previous = old;
                        Load::Failed(e.message)
                    }
                };
                if std::mem::take(&mut this.publish_when_loaded)
                    && matches!(this.load, Load::Loaded(_))
                    && !this.show_publish_order(cx)
                {
                    cx.emit(CargoEvent::SelectMember);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn workspace(&self) -> Option<&CargoWorkspace> {
        match &self.load {
            Load::Loaded(w) => Some(w),
            _ => None,
        }
    }

    fn rows(&self) -> Vec<Row> {
        let Some(w) = self.workspace() else { return Vec::new() };
        // Listing the same tree again numbers its crates the same way, so a selected crate stays selected.
        self.chains.borrow_mut().clear();
        let mut rows = Vec::new();
        for (pi, p) in w.packages.iter().enumerate() {
            rows.push(Row::Package(pi));
            if self.collapsed.contains(&p.name) {
                continue;
            }
            rows.push(Row::Targets(pi));
            if !self.collapsed.contains(&format!("{}/targets", p.name)) {
                let mut targets: Vec<usize> = (0..p.targets.len()).collect();
                targets.sort_by_key(|&t| (kind_order(&p.targets[t].kind), p.targets[t].name.clone()));
                rows.extend(targets.into_iter().map(|t| Row::Target(pi, t)));
            }
            if !p.features.is_empty() {
                rows.push(Row::Features(pi));
                if !self.collapsed.contains(&format!("{}/features", p.name)) {
                    rows.extend((0..p.features.len()).map(|f| Row::Feature(pi, f)));
                }
            }
            if let Some(member) = self.locked_member(p).filter(|&m| !self.lock[m].deps.is_empty()) {
                rows.push(Row::Dependencies(pi));
                if self.expanded.contains(&format!("{}/dependencies", p.name)) {
                    self.dependency_rows(pi, vec![member], &mut rows);
                }
            }
        }
        rows
    }

    fn locked_member(&self, p: &CargoPackage) -> Option<usize> {
        self.lock.iter().position(|l| l.name == p.name && l.version == p.version && !l.registry)
    }

    fn dependency_rows(&self, pi: usize, chain: Vec<usize>, rows: &mut Vec<Row>) {
        let Some(&last) = chain.last() else { return };
        let mut deps = self.lock[last].deps.clone();
        deps.sort_by(|a, b| {
            (&self.lock[*a].name, &self.lock[*a].version).cmp(&(&self.lock[*b].name, &self.lock[*b].version))
        });
        for dep in deps {
            let mut next = chain.clone();
            next.push(dep);
            let open = !chain.contains(&dep) && self.expanded.contains(&self.chain_key(pi, &next));
            let slot = {
                let mut chains = self.chains.borrow_mut();
                chains.push(next.clone());
                chains.len() - 1
            };
            rows.push(Row::Dependency(pi, slot));
            if open {
                self.dependency_rows(pi, next, rows);
            }
        }
    }

    fn chain(&self, slot: usize) -> Vec<usize> {
        self.chains.borrow().get(slot).cloned().unwrap_or_default()
    }

    fn chain_key(&self, pi: usize, chain: &[usize]) -> String {
        let names: Vec<String> =
            chain[1..].iter().map(|&i| format!("{}@{}", self.lock[i].name, self.lock[i].version)).collect();
        let package = self.workspace().map_or("", |w| w.packages[pi].name.as_str());
        format!("{package}/dependencies/{}", names.join("/"))
    }

    /// Whether a group or crate shows what is below it; `None` for rows with nothing below.
    fn is_open(&self, row: Row) -> Option<bool> {
        let key = self.fold_key(row)?;
        Some(match row {
            Row::Dependencies(_) | Row::Dependency(..) => self.expanded.contains(&key),
            _ => !self.collapsed.contains(&key),
        })
    }

    /// The source of a crate of `Cargo.lock`: unpacked in the cargo home, or a member's folder.
    fn source_of(&self, index: usize) -> Option<PathBuf> {
        let locked = self.lock.get(index)?;
        let dir = if locked.registry {
            registry_source(&crate::modules::Caches::from_env().cargo_home?, locked)?
        } else {
            let w = self.workspace()?;
            w.packages.iter().find(|p| p.name == locked.name)?.manifest.parent()?.to_path_buf()
        };
        Some(crate_entry(&dir))
    }

    fn open_dependency(&mut self, slot: usize, cx: &mut Context<Self>) {
        if let Some(path) = self.chain(slot).last().and_then(|&i| self.source_of(i)) {
            cx.emit(CargoEvent::Open(path));
        }
    }

    fn fold_key(&self, row: Row) -> Option<String> {
        let w = self.workspace()?;
        match row {
            Row::Package(p) => Some(w.packages[p].name.clone()),
            Row::Targets(p) => Some(format!("{}/targets", w.packages[p].name)),
            Row::Features(p) => Some(format!("{}/features", w.packages[p].name)),
            Row::Dependencies(p) => Some(format!("{}/dependencies", w.packages[p].name)),
            Row::Dependency(p, slot) => {
                let chain = self.chain(slot);
                let last = *chain.last()?;
                let leaf = self.lock[last].deps.is_empty() || chain[..chain.len() - 1].contains(&last);
                (!leaf).then(|| self.chain_key(p, &chain))
            }
            _ => None,
        }
    }

    fn selected_target(&self) -> Option<(&CargoPackage, &CargoTarget)> {
        let w = self.workspace()?;
        match self.selected? {
            Row::Target(p, t) => Some((&w.packages[p], &w.packages[p].targets[t])),
            _ => None,
        }
    }

    fn selected_package(&self) -> Option<usize> {
        match self.selected? {
            Row::Package(p)
            | Row::Targets(p)
            | Row::Target(p, _)
            | Row::Features(p)
            | Row::Feature(p, _)
            | Row::Dependencies(p)
            | Row::Dependency(p, _) => Some(p),
        }
    }

    pub fn publish_pending(&self) -> bool {
        self.publish_when_loaded
    }

    /// Show Publish Order for the package of the selected row, or the only package; false when there is none to take.
    pub fn show_publish_order(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(w) = self.workspace() else {
            self.publish_when_loaded = true;
            if matches!(self.load, Load::Failed(_)) {
                self.reload(cx);
            }
            return false;
        };
        let only = (w.packages.len() == 1).then_some(0);
        let Some(p) = self.selected_package().or(only) else { return false };
        let plan = ide_sdk::cargo::publish_plan(w, p);
        cx.emit(CargoEvent::PublishOrder(w.packages[p].name.clone(), Box::new(plan)));
        true
    }

    fn run_selected(&mut self, debug: bool, cx: &mut Context<Self>) {
        let Some(w) = self.workspace() else { return };
        let Some((package, target)) = self.selected_target() else { return };
        if debug && !matches!(target.kind.as_str(), "bin" | "example" | "test" | "bench") {
            return;
        }
        let config = Box::new(target_config(&w.root, package, target));
        cx.emit(if debug { CargoEvent::Debug(config) } else { CargoEvent::Run(config) });
    }

    /// Enter or double-click: a target runs, a group folds, a feature toggles.
    fn activate(&mut self, row: Row, cx: &mut Context<Self>) {
        match row {
            Row::Target(..) => self.run_selected(false, cx),
            Row::Feature(p, f) => self.toggle_feature(p, f, cx),
            Row::Dependency(_, slot) => self.open_dependency(slot, cx),
            _ => self.fold(row, None, cx),
        }
    }

    fn fold(&mut self, row: Row, open: Option<bool>, cx: &mut Context<Self>) {
        let (Some(key), Some(is_open)) = (self.fold_key(row), self.is_open(row)) else { return };
        let open = open.unwrap_or(!is_open);
        match row {
            Row::Dependencies(_) | Row::Dependency(..) if open => self.expanded.insert(key),
            Row::Dependencies(_) | Row::Dependency(..) => self.expanded.remove(&key),
            _ if open => self.collapsed.remove(&key),
            _ => self.collapsed.insert(key),
        };
        cx.notify();
    }

    fn store(&self, key: &'static str, value: String, cx: &mut Context<Self>) {
        self.backend
            .call(cx, move |host, w| async move {
                use ide_workspace::SettingsScope::Project;
                ops::project::settings_set(&host, &w, Project, key.into(), value).map(drop)
            })
            .detach();
    }

    fn toggle_feature(&mut self, p: usize, f: usize, cx: &mut Context<Self>) {
        let Some(w) = self.workspace() else { return };
        let package = &w.packages[p];
        let name = format!("{}/{}", package.name, package.features[f].name);
        if !self.features.contains(&name) {
            self.features.push(name);
        } else {
            self.features.retain(|n| *n != name);
        }
        let value = serde_json::to_string(&self.features).unwrap_or_else(|_| "[]".into());
        self.store("languages.rust.features", value, cx);
        cx.notify();
    }

    fn toggle_profile(&mut self, cx: &mut Context<Self>) {
        self.profile = if self.profile == "release" { "dev".into() } else { "release".into() };
        self.store("languages.rust.profile", serde_json::Value::from(self.profile.clone()).to_string(), cx);
        cx.notify();
    }

    fn run_command(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let line = self.command.read(cx).value().trim().to_owned();
        let root = self
            .workspace()
            .map(|w| w.root.clone())
            .or_else(|| self.backend.host.project(&self.backend.window).ok().map(|p| p.root.clone()));
        let Some(config) = root.as_deref().and_then(|r| command_config(r, &line)) else { return };
        remember(&mut self.history, &line);
        self.recalled = None;
        self.command.update(cx, |c, cx| c.set_value("", window, cx));
        cx.emit(CargoEvent::Run(Box::new(config)));
    }

    /// Up / Down in the command line: the older or newer lines run from here.
    fn recall(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.history.is_empty() {
            return;
        }
        let at = match (self.recalled, older) {
            (None, true) => Some(self.history.len() - 1),
            (None, false) => None,
            (Some(0), true) => Some(0),
            (Some(i), true) => Some(i - 1),
            (Some(i), false) => (i + 1 < self.history.len()).then_some(i + 1),
        };
        self.recalled = at;
        let text = at.map(|i| self.history[i].clone()).unwrap_or_default();
        self.command.update(cx, |c, cx| c.set_value(text, window, cx));
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.command.read(cx).focus_handle(cx).is_focused(window) {
            match event.keystroke.key.as_str() {
                "up" => self.recall(true, window, cx),
                "down" => self.recall(false, window, cx),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        let rows = self.rows();
        let at = self.selected.and_then(|s| rows.iter().position(|r| *r == s));
        let row = at.map(|i| rows[i]);
        match event.keystroke.key.as_str() {
            "up" => self.selected = rows.get(at.map_or(0, |i| i.saturating_sub(1))).copied(),
            "down" => self.selected = rows.get(at.map_or(0, |i| (i + 1).min(rows.len().saturating_sub(1)))).copied(),
            "enter" => {
                if let Some(row) = row {
                    self.activate(row, cx);
                }
            }
            "space" => {
                if let Some(Row::Feature(p, f)) = row {
                    self.toggle_feature(p, f, cx);
                }
            }
            "left" | "right" => {
                if let Some(row) = row {
                    self.fold(row, Some(event.keystroke.key == "right"), cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn row(&self, i: usize, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let w = self.workspace().expect("rows come from a workspace");
        let selected = self.selected == Some(row);
        let (depth, fold, icon, label, note): (usize, Option<bool>, Option<&str>, String, Option<String>) = match row {
            Row::Package(pi) => {
                let pk = &w.packages[pi];
                (0, self.is_open(row), Some("module"), pk.name.clone(), Some(pk.version.clone()))
            }
            Row::Targets(_) => (1, self.is_open(row), Some("folder"), "Targets".into(), None),
            Row::Features(_) => (1, self.is_open(row), Some("folder"), "Features".into(), None),
            Row::Dependencies(_) => (1, self.is_open(row), Some("folder-library"), "Dependencies".into(), None),
            Row::Dependency(_, slot) => {
                let chain = self.chain(slot);
                let locked = chain.last().and_then(|&i| self.lock.get(i));
                let (name, version) =
                    locked.map_or((String::new(), String::new()), |l| (l.name.clone(), l.version.clone()));
                (chain.len(), self.is_open(row), Some("file-cargo"), name, Some(version))
            }
            Row::Target(pi, ti) => {
                let t = &w.packages[pi].targets[ti];
                (2, None, Some(kind_icon(&t.kind)), t.name.clone(), Some(t.kind.clone()))
            }
            Row::Feature(pi, fi) => {
                let pk = &w.packages[pi];
                let f = &pk.features[fi];
                let note = pk.default_features.contains(&f.name).then(|| "default".to_owned());
                (2, None, None, f.name.clone(), note)
            }
        };
        let checked = match row {
            Row::Feature(pi, fi) => {
                let pk = &w.packages[pi];
                Some(self.features.contains(&format!("{}/{}", pk.name, pk.features[fi].name)))
            }
            _ => None,
        };
        let selector = match row {
            Row::Package(pi) => format!("cargo-package-{}", w.packages[pi].name),
            Row::Targets(pi) => format!("cargo-targets-{}", w.packages[pi].name),
            Row::Features(pi) => format!("cargo-features-{}", w.packages[pi].name),
            Row::Target(pi, ti) => {
                let t = &w.packages[pi].targets[ti];
                format!("cargo-target-{}-{}-{}", w.packages[pi].name, t.kind, t.name)
            }
            Row::Feature(pi, _) => format!("cargo-feature-{}-{label}", w.packages[pi].name),
            Row::Dependencies(pi) => format!("cargo-dependencies-{}", w.packages[pi].name),
            Row::Dependency(pi, slot) => {
                let names: Vec<String> = self.chain(slot)[1..].iter().map(|&i| self.lock[i].name.clone()).collect();
                format!("cargo-dependency-{}-{}", w.packages[pi].name, names.join("-"))
            }
        };
        div()
            .id(("cargo-row", i))
            .debug_selector(move || selector.clone())
            .w_full()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * depth as f32))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().id(("cargo-fold", i)).size(px(14.)).flex_none().when_some(fold, |d, open| {
                d.child(icons::icon_tinted(
                    if open { "chevron-down" } else { "chevron-right" },
                    px(12.),
                    Some(p.fg_muted),
                    cx,
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.fold(row, None, cx);
                    cx.stop_propagation();
                }))
            }))
            .when_some(checked, |d, on| d.child(Checkbox::new(("cargo-feature", i)).checked(on)))
            .when_some(icon, |d, icon| d.child(icons::icon(icon, metrics::ICON, cx)))
            .child(div().flex_none().child(label))
            .children(note.map(|t| div().flex_none().text_color(p.fg_muted).text_size(metrics::fs_small()).child(t)))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.selected = Some(row);
                window.focus(&this.focus, cx);
                match row {
                    // The whole row is the checkbox's label.
                    Row::Feature(pi, fi) if e.click_count() == 1 => this.toggle_feature(pi, fi, cx),
                    Row::Feature(..) => {}
                    // Cmd+click (Ctrl+click off macOS) opens a crate as in the editor.
                    Row::Dependency(_, slot) if e.modifiers().secondary(cx) => this.open_dependency(slot, cx),
                    _ if e.click_count() >= 2 => this.activate(row, cx),
                    _ => {}
                }
                cx.notify();
            }))
            .into_any_element()
    }
}

impl Focusable for CargoPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CargoPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if matches!(self.load, Load::Idle) {
            self.reload(cx);
        }
        let p = *theme::palette(cx);
        let button = |id: &'static str, icon: &'static str, tip: &'static str, enabled: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                .when(!enabled, |d| d.opacity(0.4))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip.to_owned()))
        };
        let target = self.selected_target().map(|(_, t)| t.kind.clone());
        let runnable = target.is_some();
        let debuggable = target.as_deref().is_some_and(|k| matches!(k, "bin" | "example" | "test" | "bench"));
        let packaged = self.selected_package().is_some();
        let release = self.profile == "release";
        let toolbar = div()
            .h(px(28.))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .px(px(8.))
            .child(
                button("cargo-reload", "refresh", "Reload Cargo Project", true)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            )
            .child(
                button("cargo-run", "run", "Run Target", runnable)
                    .on_click(cx.listener(|this, _, _, cx| this.run_selected(false, cx))),
            )
            .child(
                button("cargo-debug", "debug", "Debug Target", debuggable)
                    .on_click(cx.listener(|this, _, _, cx| this.run_selected(true, cx))),
            )
            .child(button("cargo-publish-order", "build-dependencies", "Show Publish Order", packaged).on_click(
                cx.listener(|this, _, _, cx| {
                    this.show_publish_order(cx);
                }),
            ))
            .child(div().flex_1())
            .child(
                div()
                    .id("cargo-profile")
                    .debug_selector(|| "cargo-profile".to_owned())
                    .px(px(6.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .text_color(if release { p.fg } else { p.fg_muted })
                    .child(if release { "release" } else { "dev" })
                    .tooltip(theme::tooltip("Profile of the IDE's cargo runs: click to switch dev / release"))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_profile(cx))),
            );
        let body: AnyElement = match &self.load {
            Load::Idle | Load::Loading => {
                div().p(px(12.)).text_color(p.fg_muted).child("Reading the Cargo project\u{2026}").into_any_element()
            }
            Load::Failed(message) => div()
                .id("cargo-error")
                .debug_selector(|| "cargo-error".to_owned())
                .p(px(12.))
                .text_color(p.fg_muted)
                .child(format!("Cannot read the Cargo project: {message}"))
                .into_any_element(),
            Load::Loaded(_) => {
                let rows: Vec<AnyElement> =
                    self.rows().into_iter().enumerate().map(|(i, row)| self.row(i, row, cx)).collect();
                div().id("cargo-list").size_full().overflow_y_scroll().px(px(4.)).children(rows).into_any_element()
            }
        };
        div()
            .key_context("CargoPanel")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(toolbar)
            .child(div().flex_1().min_h_0().child(body))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .p(px(6.))
                    .border_t_1()
                    .border_color(p.border)
                    .child(div().flex_none().text_color(p.fg_muted).child("cargo"))
                    .child(div().flex_1().min_w_0().child(Input::new(&self.command))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_sdk::cargo::{CargoFeature, CargoTarget};
    use std::path::Path;

    fn package() -> CargoPackage {
        let target = |name: &str, kind: &str, required: &[&str]| CargoTarget {
            name: name.into(),
            kind: kind.into(),
            src: Default::default(),
            required_features: required.iter().map(|f| f.to_string()).collect(),
        };
        CargoPackage {
            name: "app".into(),
            version: "0.1.0".into(),
            manifest: "/w/Cargo.toml".into(),
            targets: vec![target("tool", "bin", &["tls"]), target("app", "lib", &[]), target("it", "test", &[])],
            features: vec![CargoFeature { name: "tls".into(), enables: vec![] }],
            default_features: vec![],
            publish: None,
            dependencies: vec![],
        }
    }

    const TWO_REGISTRIES: &str = r#"
[[package]]
name = "app"
version = "0.1.0"
dependencies = ["codec 1.0.0 (registry+https://b.example.com/index)", "log"]

[[package]]
name = "codec"
version = "1.0.0"
source = "registry+https://a.example.com/index"

[[package]]
name = "codec"
version = "1.0.0"
source = "sparse+https://b.example.com/index/"

[[package]]
name = "log"
version = "0.4.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

    #[test]
    fn a_dependency_of_a_named_source_is_that_source_s_crate() {
        let lock =
            TWO_REGISTRIES.replace("sparse+https://b.example.com/index/", "registry+https://b.example.com/index");
        let graph = lock_graph(&lock);
        assert_eq!(graph[0].deps, [2, 3]);
        assert!(graph[1].registry && graph[2].registry && !graph[0].registry);
        // A sparse registry's crates are registry crates too.
        assert!(lock_graph(TWO_REGISTRIES)[2].registry);

        let home = tempfile::tempdir().unwrap();
        for registry in ["a.example.com-0123456789abcdef", "b.example.com-fedcba9876543210"] {
            std::fs::create_dir_all(home.path().join("registry/src").join(registry).join("codec-1.0.0")).unwrap();
        }
        let dir = registry_source(home.path(), &graph[2]).unwrap();
        assert!(dir.starts_with(home.path().join("registry/src/b.example.com-fedcba9876543210")), "{dir:?}");
        let dir = registry_source(home.path(), &graph[1]).unwrap();
        assert!(dir.starts_with(home.path().join("registry/src/a.example.com-0123456789abcdef")), "{dir:?}");
    }

    #[test]
    fn targets_run_build_or_test_by_kind() {
        let p = package();
        let config = |t: usize| target_config(Path::new("/w"), &p, &p.targets[t]);
        assert_eq!(config(0).args, ["run", "-p", "app", "--bin", "tool", "--features", "app/tls"]);
        assert_eq!(config(1).args, ["build", "-p", "app", "--lib"]);
        assert!(config(2).is_test && config(2).args == ["test", "-p", "app", "--test", "it"]);
        assert!(crate::targets::takes_cargo_options(&config(0)));
    }

    #[test]
    fn a_selection_follows_its_target_across_a_reload_and_goes_when_it_is_gone() {
        let old = CargoWorkspace { root: "/w".into(), packages: vec![package()], root_package: None };
        let mut new = old.clone();
        new.packages[0].targets.remove(0);
        assert_eq!(restore(&old, &new, Row::Target(0, 1)), Some(Row::Target(0, 0)));
        assert_eq!(restore(&old, &new, Row::Target(0, 0)), None);
        assert_eq!(restore(&old, &new, Row::Feature(0, 0)), Some(Row::Feature(0, 0)));
    }

    #[test]
    fn a_runnable_target_can_start_a_debug_session() {
        let p = package();
        for t in [0, 2] {
            let config = target_config(Path::new("/w"), &p, &p.targets[t]);
            assert!(crate::launch::launch_config(&config, "/w").is_ok(), "{}", config.name);
        }
    }

    #[test]
    fn the_command_line_runs_as_typed_and_keeps_a_history() {
        let c = command_config(Path::new("/w"), "cargo +nightly test --doc -- \"a b\"").unwrap();
        assert_eq!(c.args, ["+nightly", "test", "--doc", "--", "a b"]);
        assert!(c.is_test && !crate::targets::takes_cargo_options(&c));
        assert!(command_config(Path::new("/w"), "  ").is_none());
        let mut history = vec!["build".to_owned(), "test".into()];
        remember(&mut history, "build");
        assert_eq!(history, ["test", "build"]);
    }
}
