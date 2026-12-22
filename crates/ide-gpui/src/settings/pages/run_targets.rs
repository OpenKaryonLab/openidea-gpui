//! Build, Execution, Deployment › Run Targets: the machines and containers run configurations can run on, laid out as
//! the CMake pages are: a list with Add, Remove, Copy and Move, and the fields of the selected one. A target is edited
//! as the JSON it is stored as, so the keys the page does not show are kept.

use super::cmake::{
    Edit, PageView, Toolbar, args, free_name, list_rows, new_input, note, part, remember, row, text, toolbar,
};
use crate::locale::{message, text as tr};
use crate::settings::{Draft, PageScope, PageSpec, Section, groups};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{IconName, Sizable as _};
use gpui_kit::*;
use ide_core::remote_settings::{RunTarget, SshConfiguration};
use serde_json::Value as Json;
use std::path::{Path, PathBuf};

pub const TARGETS: &str = "runTargets";
const DEFAULT: &str = "run.defaultTarget";
const SCOPE: PageScope = PageScope::Chosen;

pub(super) fn page() -> PageSpec {
    PageSpec::new("build.runTargets", groups::BUILD, "Run Targets")
        .order(90)
        .project_scope()
        .keywords(&["run on", "ssh", "docker", "compose", "container", "image", "service", "published ports", "remote"])
        .section(Section::plain(vec![part("Run targets", TargetsView::list)]))
        .section(Section::plain(vec![part("Default run target", TargetsView::default_target)]))
        .section(Section::plain(vec![part("Target Settings", TargetsView::fields)]))
}

const SSH: u8 = 1;
const DOCKER: u8 = 2;
const COMPOSE: u8 = 4;
const WSL: u8 = 8;
const CONTAINER: u8 = DOCKER | COMPOSE;
const ANY: u8 = SSH | CONTAINER | WSL;

const KINDS: [(&str, &str, u8); 4] =
    [("ssh", "SSH", SSH), ("docker", "Docker", DOCKER), ("compose", "Docker Compose", COMPOSE), ("wsl", "WSL", WSL)];

/// A text field: its key, label and example, the kinds that have it, and whether it holds a list.
struct Field(&'static str, &'static str, &'static str, u8, bool);

const FIELDS: [Field; 12] = [
    Field("name", "Name", "", ANY, false),
    Field("distro", "Distribution", "Ubuntu", WSL, false),
    Field("projectRoot", "Project folder on target", "~/project", SSH | WSL, false),
    Field("image", "Image", "python:3.12", DOCKER, false),
    Field("composeFiles", "Compose files", "compose.yaml", COMPOSE, true),
    Field("service", "Service", "", COMPOSE, false),
    Field("containerRoot", "Container folder", "/workspaces/project", CONTAINER, false),
    Field("ports", "Published ports", "8000:8000", CONTAINER, true),
    Field("runOptions", "Run options", "--network host", CONTAINER, false),
    Field("python", "Python interpreter", "python3", ANY, false),
    Field("node", "Node.js interpreter", "node", ANY, false),
    Field("java", "Java executable", "java", ANY, false),
];

/// The files `docker compose` reads in a folder without `-f`, in its order of preference.
const DEFAULT_COMPOSE_FILES: [&str; 4] = ["compose.yaml", "compose.yml", "docker-compose.yaml", "docker-compose.yml"];

/// The services `files` define, else those of the first default Compose file of `root`.
fn compose_services(root: &Path, files: &[String]) -> Vec<String> {
    let read = |f: &str| std::fs::read_to_string(root.join(f)).ok();
    let texts: Vec<String> = match files {
        [] => DEFAULT_COMPOSE_FILES.iter().find_map(|f| read(f)).into_iter().collect(),
        files => files.iter().filter_map(|f| read(f)).collect(),
    };
    let mut names: Vec<String> = Vec::new();
    for name in texts.iter().flat_map(|t| crate::compose::targets(t)).filter_map(|t| t.service) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// `path` as a target stores it: relative to the project, with `/`, when it lies inside.
fn relative(root: Option<&Path>, path: &Path) -> String {
    match root.and_then(|r| path.strip_prefix(r).ok()) {
        Some(rel) => rel.to_string_lossy().replace('\\', "/"),
        None => path.to_string_lossy().into_owned(),
    }
}

/// A list field's entries. Only commas and semicolons separate files, whose names can hold spaces.
fn split(key: &str, value: &str) -> Vec<String> {
    let separates = |c: char| matches!(c, ',' | ';') || (key == "ports" && c.is_whitespace());
    value.split(separates).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

pub struct TargetsView {
    draft: Entity<Draft>,
    root: Option<PathBuf>,
    selected: usize,
    inputs: Vec<Entity<InputState>>,
    /// The target the fields were filled from.
    shown: Option<(usize, Json)>,
    /// Id and name of the Services window's Docker connections.
    docker: Vec<(String, String)>,
    /// The Compose files read last and the services in them.
    services: (Option<Vec<String>>, Vec<String>),
    _subs: Vec<Subscription>,
}

impl PageView for TargetsView {
    const KEY: &'static str = "settings-run-targets";

    fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut subs = vec![cx.observe(&draft, |_, _, cx| cx.notify())];
        let inputs = FIELDS
            .iter()
            .map(|&Field(key, _, example, _, list)| {
                let input = new_input(window, cx);
                input.update(cx, |i, cx| i.set_placeholder(example, window, cx));
                subs.push(cx.subscribe_in(&input, window, move |this, input, e: &InputEvent, _, cx| {
                    if matches!(e, InputEvent::Change) {
                        let value = input.read(cx).value().to_string();
                        let value = if list { split(key, &value).into() } else { Json::from(value) };
                        this.typed(key, value, cx);
                    }
                }));
                input
            })
            .collect();
        let backend = draft.read(cx).backend().clone();
        let root = backend.host.project(&backend.window).ok().map(|p| p.root.clone());
        let task = backend.call(cx, |host, _| async move { ide_host::ops::docker::docker_settings(&host).await });
        cx.spawn(async move |this, cx| {
            let Ok(found) = task.await else { return };
            this.update(cx, |this, cx| {
                this.docker = found.connections.into_iter().map(|c| (c.id, c.name)).collect();
                cx.notify();
            })
            .ok();
        })
        .detach();
        remember(cx);
        Self {
            draft,
            root,
            selected: 0,
            inputs,
            shown: None,
            docker: Vec::new(),
            services: (None, Vec::new()),
            _subs: subs,
        }
    }
}

impl TargetsView {
    fn saved(&self, cx: &App) -> Vec<Json> {
        self.draft.read(cx).get(TARGETS, SCOPE).as_array().cloned().unwrap_or_default()
    }

    fn write(&self, list: Vec<Json>, cx: &mut App) {
        self.draft.update(cx, |d, cx| d.set(TARGETS, Json::Array(list), SCOPE, cx));
    }

    fn index(&self, cx: &App) -> usize {
        self.selected.min(self.saved(cx).len().saturating_sub(1))
    }

    fn current(&self, cx: &App) -> Option<Json> {
        self.saved(cx).get(self.index(cx)).cloned()
    }

    fn set(&mut self, key: &str, value: Json, cx: &mut Context<Self>) {
        let (mut list, i) = (self.saved(cx), self.index(cx));
        let Some(target) = list.get_mut(i).filter(|t| t.is_object()) else { return };
        // A key that is not there reads as empty: showing it is no edit.
        let same = match &value {
            Json::Array(_) => Json::from(args(target, key)) == value,
            Json::String(s) => text(target, key) == *s,
            other => target.get(key) == Some(other),
        };
        if !same {
            target[key] = value;
            self.write(list, cx);
        }
    }

    /// An edit made in a field: the others need not be filled in again, unless they were behind already.
    fn typed(&mut self, key: &str, value: Json, cx: &mut Context<Self>) {
        let current =
            self.shown.as_ref().is_some_and(|(i, t)| *i == self.index(cx) && Some(t) == self.current(cx).as_ref());
        self.set(key, value, cx);
        if current {
            self.shown = self.current(cx).map(|t| (self.index(cx), t));
        }
    }

    pub fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        cx.notify();
    }

    pub fn act(&mut self, edit: Edit, _: &mut Window, cx: &mut Context<Self>) {
        let (mut list, i) = (self.saved(cx), self.index(cx));
        let taken: Vec<String> = list.iter().map(|t| text(t, "name")).collect();
        match edit {
            Edit::Add | Edit::Copy => {
                let copied = list.get(i).filter(|_| edit == Edit::Copy);
                let mut target = copied.cloned().unwrap_or_else(|| {
                    let mut new = serde_json::to_value(RunTarget::default()).unwrap_or_default();
                    match self.ssh(cx).first() {
                        Some((id, _)) => new["sshConfig"] = id.clone().into(),
                        None => new["kind"] = "docker".into(),
                    }
                    new["name"] = "Target".into();
                    new
                });
                target["name"] = free_name(&text(&target, "name"), &taken).into();
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
                target["id"] = format!("target-{:x}", now.map_or(0, |d| d.as_nanos())).into();
                list.push(target);
                self.selected = list.len() - 1;
            }
            Edit::Remove if i < list.len() => {
                list.remove(i);
                self.selected = i.min(list.len().saturating_sub(1));
            }
            Edit::Move(by) => {
                let Some(to) = i.checked_add_signed(by).filter(|to| *to < list.len()) else { return };
                list.swap(i, to);
                self.selected = to;
            }
            Edit::Remove => return,
        }
        self.write(list, cx);
    }

    /// Id and name of the SSH configurations.
    fn ssh(&self, cx: &App) -> Vec<(String, String)> {
        let configs = self.draft.read(cx).get("ssh.configs", PageScope::Global);
        let configs: Vec<SshConfiguration> = serde_json::from_value(configs).unwrap_or_default();
        configs.into_iter().map(|c| (c.id, if c.name.is_empty() { c.host } else { c.name })).collect()
    }

    fn list(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (list, index) = (self.saved(cx), self.index(cx));
        let badge = |t: &Json| KINDS.iter().find(|(k, ..)| *k == text(t, "kind")).map(|(_, label, _)| *label);
        let rows = list
            .iter()
            .map(|t| {
                let name = Some(text(t, "name")).filter(|n| !n.trim().is_empty());
                (name.unwrap_or_else(|| text(t, "id")), badge(t), true)
            })
            .collect();
        let any = !list.is_empty();
        let can = Toolbar { remove: any, copy: any, up: index > 0, down: index + 1 < list.len() };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(toolbar("run-targets", can, cx, Self::act))
            .child(list_rows("run-target", rows, index, "No run targets. Click + to add one.", cx, Self::select))
            .child(note(
                tr("Choose a target under \u{201c}Run on\u{201d} in a run configuration. Interpreters left empty are looked up \
                    on the target's PATH."),
                cx,
            ))
            .into_any_element()
    }

    /// A drop-down of (value, label) choices; a value that is not among them is kept as missing.
    fn choice(
        &self,
        id: &'static str,
        mut choices: Vec<(String, String)>,
        current: String,
        cx: &mut Context<Self>,
        pick: fn(&mut Self, &str, &mut Context<Self>),
    ) -> impl IntoElement + use<> {
        if !choices.iter().any(|(v, _)| *v == current) {
            let label = if current.is_empty() { String::new() } else { message("{name} (missing)", "name", &current) };
            choices.insert(0, (current.clone(), label));
        }
        let shown = choices.iter().find(|(v, _)| *v == current).map(|(_, l)| l.clone()).unwrap_or_default();
        let view = cx.entity();
        Button::new(id)
            .debug_selector(move || id.into())
            .label(shown)
            .small()
            .outline()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for (value, label) in choices.iter().filter(|(_, l)| !l.is_empty()).cloned() {
                    let (view, checked) = (view.clone(), value == current);
                    menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| pick(v, &value, cx));
                    }));
                }
                menu
            })
    }

    fn default_target(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut choices = vec![(String::new(), tr("Local machine").to_string())];
        choices.extend(self.saved(cx).iter().map(|t| (text(t, "id"), text(t, "name"))));
        let backend = self.draft.read(cx).backend().clone();
        if let (Some(root), Some(host)) = (&self.root, backend.plugins()) {
            let plugins = host.run_targets(root).into_iter();
            choices.extend(plugins.map(|t| (t.id, format!("{} ({})", t.target.name, t.plugin_name))));
        }
        let current = self.draft.read(cx).get(DEFAULT, SCOPE).as_str().unwrap_or_default().to_owned();
        let picker = self.choice("run-target-default", choices, current, cx, |this, id, cx| {
            this.draft.update(cx, |d, cx| d.set(DEFAULT, id.into(), SCOPE, cx));
        });
        row("Default run target", picker).into_any_element()
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Json> {
        let (index, target) = (self.index(cx), self.current(cx)?);
        if self.shown.as_ref() != Some(&(index, target.clone())) {
            self.shown = Some((index, target.clone()));
            for (input, &Field(key, _, _, _, list)) in self.inputs.iter().zip(&FIELDS) {
                let value = if list { args(&target, key).join(", ") } else { text(&target, key) };
                if input.read(cx).value() != value.as_str() {
                    input.update(cx, |i, cx| i.set_value(value, window, cx));
                }
            }
        }
        Some(target)
    }

    /// Reads the services of the target's Compose files once per set of files.
    fn load_services(&mut self, files: Vec<String>, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone().filter(|_| self.services.0.as_ref() != Some(&files)) else { return };
        self.services = (Some(files.clone()), Vec::new());
        let asked = files.clone();
        let task = cx.background_spawn(async move { compose_services(&root, &files) });
        cx.spawn(async move |this, cx| {
            let names = task.await;
            this.update(cx, |this, cx| {
                if this.services.0.as_ref() == Some(&asked) {
                    this.services.1 = names;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The services the selected target can run.
    pub fn services(&self) -> &[String] {
        &self.services.1
    }

    /// Adds chosen Compose files to the selected target.
    pub fn add_compose_files(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let Some(target) = self.current(cx) else { return };
        let mut files = args(&target, "composeFiles");
        for file in paths.iter().map(|p| relative(self.root.as_deref(), p)) {
            if !files.contains(&file) {
                files.push(file);
            }
        }
        self.set("composeFiles", files.into(), cx);
    }

    fn browse(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr("Select Compose File")),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                this.update(cx, |this, cx| this.add_compose_files(&paths, cx)).ok();
            }
        })
        .detach();
    }

    fn check(&self, target: &Json, key: &'static str, label: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let on = target.get(key).and_then(Json::as_bool).unwrap_or(false);
        Checkbox::new(key).label(tr(label)).checked(on).on_click(cx.listener(move |this, on: &bool, _, cx| {
            this.set(key, (*on).into(), cx);
        }))
    }

    fn fields(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(target) = self.sync(window, cx) else { return div().into_any_element() };
        let kind = text(&target, "kind");
        let mask = KINDS.iter().find(|(k, ..)| *k == kind).map_or(SSH, |(.., mask)| *mask);
        if mask == COMPOSE {
            self.load_services(args(&target, "composeFiles"), cx);
        }
        let mut col = div().flex().flex_col().gap_2().w_full();
        for (i, &Field(key, label, _, kinds, _)) in FIELDS.iter().enumerate() {
            if kinds & mask == 0 {
                continue;
            }
            let input =
                div().debug_selector(move || format!("run-target-{key}")).child(Input::new(&self.inputs[i]).small());
            let field = match key {
                "service" if !self.services.1.is_empty() => {
                    let services = self.services.1.iter().map(|s| (s.clone(), s.clone())).collect();
                    let current = text(&target, key);
                    let pick =
                        |this: &mut Self, name: &str, cx: &mut Context<Self>| this.set("service", name.into(), cx);
                    self.choice("run-target-service-list", services, current, cx, pick).into_any_element()
                }
                "composeFiles" => div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(input.flex_1().min_w_0())
                    .child(
                        Button::new("run-target-compose-browse")
                            .icon(IconName::FolderOpen)
                            .xsmall()
                            .ghost()
                            .tooltip(tr("Browse\u{2026}"))
                            .on_click(cx.listener(|this, _, _, cx| this.browse(cx))),
                    )
                    .into_any_element(),
                _ => input.into_any_element(),
            };
            col = col.child(row(label, field));
            match key {
                "name" => {
                    let kinds = KINDS.iter().filter(|(k, ..)| *k != "wsl" || cfg!(windows) || kind == "wsl");
                    let kinds = kinds.map(|(k, label, _)| ((*k).to_owned(), (*label).to_owned())).collect();
                    let pick = |this: &mut Self, k: &str, cx: &mut Context<Self>| this.set("kind", k.into(), cx);
                    col = col.child(row("Type", self.choice("run-target-kind", kinds, kind.clone(), cx, pick)));
                    if mask == SSH {
                        let ssh = self.ssh(cx);
                        if ssh.is_empty() {
                            col = col.child(note(
                                tr("Add SSH configurations in Settings › Tools › SSH Configurations."),
                                cx,
                            ));
                        }
                        let current = text(&target, "sshConfig");
                        let pick =
                            |this: &mut Self, id: &str, cx: &mut Context<Self>| this.set("sshConfig", id.into(), cx);
                        col =
                            col.child(row("SSH configuration", self.choice("run-target-ssh", ssh, current, cx, pick)));
                    } else if mask & CONTAINER != 0 {
                        let mut docker = vec![(String::new(), tr("Docker CLI default").to_string())];
                        docker.extend(self.docker.iter().cloned());
                        let current = text(&target, "dockerConnection");
                        let pick = |this: &mut Self, id: &str, cx: &mut Context<Self>| {
                            this.set("dockerConnection", id.into(), cx)
                        };
                        let picker = self.choice("run-target-docker", docker, current, cx, pick);
                        col = col.child(row("Docker connection", picker));
                    }
                }
                "projectRoot" if mask == SSH => {
                    col = col
                        .child(note(tr("Files are uploaded here and the working directory is mapped into it."), cx))
                        .child(self.check(
                            &target,
                            "syncBeforeRun",
                            "Upload changed project files before each run",
                            cx,
                        ));
                }
                "composeFiles" => {
                    col = col.child(note(
                        tr("Relative to the project, separated by commas; empty uses the project's default file."),
                        cx,
                    ));
                }
                "containerRoot" => {
                    let hint = if mask == COMPOSE {
                        "Empty: where the service mounts the project."
                    } else {
                        "The project is mounted here; paths and the working directory are mapped into it."
                    };
                    col = col.child(note(tr(hint), cx));
                }
                "runOptions" => {
                    let label = "Run as the image's user, not the project folder's owner (Linux)";
                    col = col.child(self.check(&target, "imageUser", label, cx));
                }
                _ => {}
            }
        }
        col.into_any_element()
    }

    /// For tests: types `value` into the field `key` of the selected target.
    pub fn type_field(&mut self, key: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = FIELDS.iter().position(|f| f.0 == key) {
            self.inputs[i].update(cx, |s, cx| s.replace_all(value.to_owned(), window, cx));
        }
    }

    /// For tests: the text the field `key` shows.
    pub fn field(&self, key: &str, cx: &App) -> String {
        let input = FIELDS.iter().position(|f| f.0 == key).map(|i| self.inputs[i].read(cx).value().to_string());
        input.unwrap_or_default()
    }

    /// Changes the type of the selected target.
    pub fn set_kind(&mut self, kind: &str, cx: &mut Context<Self>) {
        self.set("kind", kind.into(), cx);
    }
}

impl Render for TargetsView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn services_come_from_the_chosen_files_or_the_first_default_one() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, services: &[&str]| {
            let body: String = services.iter().map(|s| format!("  {s}:\n    image: x\n")).collect();
            std::fs::write(dir.path().join(name), format!("services:\n{body}volumes:\n  data:\n")).unwrap();
        };
        write("docker-compose.yml", &["old"]);
        write("compose.yaml", &["web", "db"]);
        write("dev.yaml", &["web", "mail"]);
        assert_eq!(compose_services(dir.path(), &[]), ["web", "db"]);
        let files = ["compose.yaml".to_owned(), "dev.yaml".to_owned(), "gone.yaml".to_owned()];
        assert_eq!(compose_services(dir.path(), &files), ["web", "db", "mail"]);
    }

    #[test]
    fn files_inside_the_project_are_stored_relative() {
        let root = Path::new("/p/app");
        assert_eq!(relative(Some(root), Path::new("/p/app/deploy/compose.yaml")), "deploy/compose.yaml");
        assert_eq!(relative(Some(root), Path::new("/p/apple/compose.yaml")), "/p/apple/compose.yaml");
        assert_eq!(split("composeFiles", "my file.yaml, b.yaml"), ["my file.yaml", "b.yaml"]);
        assert_eq!(split("ports", "80:80 81:81;82:82"), ["80:80", "81:81", "82:82"]);
    }
}
