//! What plugins declare for the window's menus, toolbars and status bar, projected onto the app's own widgets: the
//! entries of a menu whose `when` holds, as rows of [`crate::ctxpop`] that dispatch [`RunCommand`].

use super::when::{self, Facts};
use crate::backend::Backend;
use crate::ctxpop::Row;
use crate::theme::{self, metrics};
use gpui_kit::*;
use ide_extension::UiContribution;
use ide_host::plugins::ui_points::KEYMAPS;
use ide_host::plugins::{PluginInfo, PluginStatus, PluginsSnapshot};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Runs a plugin's command with what a menu says it is about.
#[derive(Clone, Debug, Default, PartialEq, Action, serde::Serialize, serde::Deserialize, Eq)]
#[action(namespace = plugins, no_json)]
pub struct RunCommand {
    pub plugin: String,
    pub command: String,
    pub arg: Option<String>,
    pub paths: Vec<PathBuf>,
    /// The repositories and the branch or the commits a Git menu is about.
    pub git: Option<ide_plugin::GitActionContext>,
}

/// What the plugins enabled in one window's project contribute.
#[derive(Default)]
struct Scope {
    ui: Vec<UiContribution>,
    commands: Vec<super::PluginCommand>,
    names: BTreeMap<String, String>,
    /// The capabilities each running plugin declares.
    capabilities: BTreeMap<String, Vec<String>>,
    /// The hosts each plugin may open links of.
    links: BTreeMap<String, Vec<String>>,
    titles: BTreeMap<(String, String), (String, Option<String>)>,
}

/// Each window's scope, what its editor is, and the icons read so far.
#[derive(Default)]
struct Declared {
    scopes: BTreeMap<Arc<str>, Scope>,
    tools: BTreeMap<Arc<str>, Vec<crate::workspace::ToolId>>,
    windows: BTreeMap<Arc<str>, Facts>,
    images: BTreeMap<(String, String), Option<Arc<Image>>>,
}

impl Global for Declared {}

/// Replaces what `window` has: `snapshot` is the plugins as its project sees them.
pub fn set(window: &Arc<str>, snapshot: &PluginsSnapshot, cx: &mut App) {
    let commands = super::commands_of(snapshot);
    let titles = commands
        .iter()
        .map(|c| ((c.plugin.clone(), c.decl.id.clone()), (c.decl.title.clone(), c.decl.icon.clone())))
        .collect();
    let running = |p: &&PluginInfo| p.enabled && p.status != PluginStatus::NeedsConsent;
    let scope = Scope {
        ui: snapshot.ui.clone(),
        commands,
        names: snapshot.plugins.iter().map(|p| (p.id.clone(), p.name.clone())).collect(),
        capabilities: snapshot
            .plugins
            .iter()
            .filter(running)
            .map(|p| (p.id.clone(), p.capabilities.iter().map(|c| c.id.clone()).collect()))
            .collect(),
        links: snapshot
            .plugins
            .iter()
            .filter(running)
            .map(|p| {
                let granted = p.capabilities.iter().filter(|c| c.granted);
                (p.id.clone(), granted.filter_map(|c| c.id.strip_prefix("url.handle:")).map(str::to_owned).collect())
            })
            .collect(),
        titles,
    };
    let all = cx.default_global::<Declared>();
    all.scopes.insert(window.clone(), scope);
    all.images.clear();
}

/// The window is gone.
pub fn forget(window: &Arc<str>, cx: &mut App) {
    if cx.has_global::<Declared>() {
        let all = cx.global_mut::<Declared>();
        all.scopes.remove(window);
        all.tools.remove(window);
        all.windows.remove(window);
    }
}

fn scope<'a>(window: &Arc<str>, cx: &'a App) -> Option<&'a Scope> {
    cx.try_global::<Declared>()?.scopes.get(window)
}

fn scopes(cx: &App) -> impl Iterator<Item = &Scope> {
    cx.try_global::<Declared>().into_iter().flat_map(|all| all.scopes.values())
}

/// The commands plugins contribute to `window`.
pub fn commands(window: &Arc<str>, cx: &App) -> Vec<super::PluginCommand> {
    scope(window, cx).map(|s| s.commands.clone()).unwrap_or_default()
}

/// The commands plugins contribute to any window.
pub fn all_commands(cx: &App) -> Vec<super::PluginCommand> {
    let mut out: Vec<super::PluginCommand> = Vec::new();
    for c in scopes(cx).flat_map(|s| &s.commands) {
        if !out.contains(c) {
            out.push(c.clone());
        }
    }
    out
}

/// How the keymap names the command of a plugin: this, the plugin's id, a dot and the command's.
pub const ACTION_PREFIX: &str = "plugin.";

pub fn action_id(plugin: &str, command: &str) -> String {
    format!("{ACTION_PREFIX}{plugin}.{command}")
}

/// The shortcuts plugins declare, by [`action_id`], in the keymap's spelling. Escape is not among them.
pub fn shortcuts(cx: &App) -> Vec<(String, String)> {
    let declared = all_declarations(KEYMAPS, cx).into_iter().filter_map(|c| {
        let own = c.decl["mac"].as_str().filter(|_| cfg!(target_os = "macos"));
        let key = own.or(c.decl["key"].as_str()).filter(|k| *k != ESCAPE)?;
        Some((action_id(&c.plugin_id, c.decl["command"].as_str()?), typed(key)))
    });
    declared.collect()
}

/// The commands of `window` that Escape runs once nothing else had a use for it, and holds for now.
pub fn escape_commands(backend: &Backend, cx: &App) -> Vec<RunCommand> {
    let declared = declarations(KEYMAPS, &backend.window, cx);
    if declared.is_empty() {
        return Vec::new();
    }
    let facts = facts(backend, cx);
    let escape = declared.into_iter().filter(|c| c.decl["key"] == ESCAPE);
    let holds = escape.filter(|c| when::holds(c.decl["when"].as_str(), &facts));
    let run = |c: UiContribution| {
        Some(RunCommand { command: c.decl["command"].as_str()?.to_owned(), plugin: c.plugin_id, ..Default::default() })
    };
    holds.filter_map(run).collect()
}

const ESCAPE: &str = "Escape";

/// `Ctrl+Backslash` is `Ctrl+\`: a plugin names a key, the keymap what it types.
fn typed(binding: &str) -> String {
    let stroke = |stroke: &str| {
        let (mods, key) = stroke.rsplit_once('+').map_or(("", stroke), |(m, k)| (m, k));
        let key = match key {
            "Minus" => "-",
            "Equal" => "=",
            "Comma" => ",",
            "Period" => ".",
            "Slash" => "/",
            "Semicolon" => ";",
            "Quote" => "'",
            "Backslash" => "\\",
            "Backquote" => "`",
            key => key,
        };
        if mods.is_empty() { key.to_owned() } else { format!("{mods}+{key}") }
    };
    binding.split_whitespace().map(stroke).collect::<Vec<_>>().join(" ")
}

/// The declarations of one extension point in `window`, in the order plugins loaded.
pub fn declarations(point: &str, window: &Arc<str>, cx: &App) -> Vec<UiContribution> {
    scope(window, cx).into_iter().flat_map(|s| &s.ui).filter(|c| c.point == point).cloned().collect()
}

/// The declarations of one extension point in any window.
pub fn all_declarations(point: &str, cx: &App) -> Vec<UiContribution> {
    let mut out: Vec<UiContribution> = Vec::new();
    for c in scopes(cx).flat_map(|s| &s.ui).filter(|c| c.point == point) {
        if !out.iter().any(|o| o.plugin_id == c.plugin_id && o.key == c.key) {
            out.push(c.clone());
        }
    }
    out
}

pub fn declares(point: &str, window: &Arc<str>, cx: &App) -> bool {
    scope(window, cx).is_some_and(|s| s.ui.iter().any(|c| c.point == point))
}

/// Whether `plugin` runs in the project of `window`.
pub fn runs(plugin: &str, window: &Arc<str>, cx: &App) -> bool {
    scope(window, cx).is_some_and(|s| s.capabilities.contains_key(plugin))
}

/// Whether the user lets `plugin` open links of `host`.
pub fn opens_host(plugin: &str, host: &str, window: &Arc<str>, cx: &App) -> bool {
    let hosts = scope(window, cx).and_then(|s| s.links.get(plugin));
    hosts.is_some_and(|hosts| hosts.iter().any(|h| ide_extension::host_matches(h, host)))
}

pub fn plugin_name(plugin: &str, cx: &App) -> String {
    scopes(cx).find_map(|s| s.names.get(plugin).cloned()).unwrap_or_else(|| plugin.to_owned())
}

/// The plugins enabled in some window: id, name, and whether they declare any capability.
pub fn plugins(cx: &App) -> Vec<(String, String, bool)> {
    let all: BTreeMap<_, _> = scopes(cx).flat_map(|s| &s.capabilities).collect();
    all.into_iter().map(|(id, caps)| (id.clone(), plugin_name(id, cx), !caps.is_empty())).collect()
}

/// Whether a network permission of `plugin` takes its host from the setting `key`.
pub fn reads_host_of(plugin: &str, key: &str, cx: &App) -> bool {
    let caps = scopes(cx).find_map(|s| s.capabilities.get(plugin));
    caps.into_iter().flatten().any(|c| {
        c.strip_prefix("net:setting:").or_else(|| c.strip_prefix("net.http:setting:")).is_some_and(|k| k == key)
    })
}

/// The title of a plugin's command.
pub fn command_title(plugin: &str, command: &str, cx: &App) -> Option<String> {
    let key = (plugin.to_owned(), command.to_owned());
    scopes(cx).find_map(|s| s.titles.get(&key)).map(|(title, _)| title.clone())
}

/// Remembers what the focused editor of `backend`'s window is, for the `when` clauses of every menu there.
/// Returns whether anything changed.
pub fn set_window_facts(backend: &Backend, facts: Facts, cx: &mut App) -> bool {
    let all = cx.default_global::<Declared>();
    let changed = all.windows.get(&backend.window) != Some(&facts);
    if changed {
        all.windows.insert(backend.window.clone(), facts);
        sync_tools_menu(backend, false, cx);
    }
    changed
}

/// The window's context keys: its editor, its project and those the plugins set (`plugin.<id>.<key>`).
pub fn facts(backend: &Backend, cx: &App) -> Facts {
    let mut facts =
        cx.try_global::<Declared>().and_then(|all| all.windows.get(&backend.window).cloned()).unwrap_or_default();
    if let Some(host) = backend.plugins() {
        for k in host.context_keys(Some(&backend.window)) {
            if let Ok(value) = serde_json::from_str(&k.value) {
                facts.insert(format!("plugin.{}.{}", k.plugin_id, k.key), value);
            }
        }
    }
    facts
}

/// The keys of the file or folder a menu is about.
pub fn resource_facts(paths: &[PathBuf], is_dir: bool) -> Facts {
    let Some(path) = paths.first() else { return Facts::new() };
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = match name.rfind('.') {
        Some(dot) if dot > 0 && !is_dir => name[dot..].to_owned(),
        _ => String::new(),
    };
    let dir = path.parent().unwrap_or(Path::new("")).to_string_lossy().into_owned();
    Facts::from([
        ("resourcePath".into(), json!(path.to_string_lossy())),
        ("resourceFilename".into(), json!(name)),
        ("resourceExtname".into(), json!(ext)),
        ("resourceDir".into(), json!(dir)),
        ("resourceIsDir".into(), json!(is_dir)),
        ("resourceSelectionCount".into(), json!(paths.len())),
    ])
}

/// One entry of a plugin menu.
#[derive(Clone, Debug, PartialEq)]
pub struct MenuEntry {
    pub plugin: String,
    pub command: String,
    pub title: String,
    pub icon: Option<String>,
    pub submenu: Option<String>,
    /// The entry also belongs in the panes plugins add to the Project view.
    pub project_view: bool,
}

impl MenuEntry {
    pub fn action(&self, arg: Option<String>, paths: &[PathBuf]) -> RunCommand {
        RunCommand { plugin: self.plugin.clone(), command: self.command.clone(), arg, paths: paths.to_vec(), git: None }
    }
}

/// The entries of `menu` whose `when` holds for every one of `about` (once per selected thing), over `base`.
pub fn menu(menu: &str, base: &Facts, about: &[Facts], window: &Arc<str>, cx: &App) -> Vec<MenuEntry> {
    entries(menu, None, base, about, window, cx)
}

/// The context menu entries `plugin` declares for the items of its own view.
pub fn view_item_menu(plugin: &str, view: &str, key: &str, backend: &Backend, cx: &App) -> Vec<MenuEntry> {
    let kind = key.split(':').next().unwrap_or_default();
    let item = Facts::from([("viewItem".into(), json!(key)), ("viewItemKind".into(), json!(kind))]);
    entries("viewItem.context", Some((plugin, view)), &facts(backend, cx), &[item], &backend.window, cx)
}

fn entries(
    menu: &str,
    view: Option<(&str, &str)>,
    base: &Facts,
    about: &[Facts],
    window: &Arc<str>,
    cx: &App,
) -> Vec<MenuEntry> {
    let Some(all) = scope(window, cx) else { return Vec::new() };
    all.ui
        .iter()
        .filter(|c| c.point == "menus" && c.decl["menu"] == menu)
        .filter(|c| view.is_none_or(|(plugin, view)| c.plugin_id == plugin && c.decl["view"] == view))
        .filter_map(|c| {
            let clause = c.decl["when"].as_str();
            let holds = |extra: &Facts| {
                let mut facts = base.clone();
                facts.extend(extra.clone());
                when::holds(clause, &facts)
            };
            let shown = if about.is_empty() { when::holds(clause, base) } else { about.iter().all(holds) };
            let command = c.decl["command"].as_str()?.to_owned();
            let (title, icon) = all.titles.get(&(c.plugin_id.clone(), command.clone()))?.clone();
            shown.then(|| MenuEntry {
                plugin: c.plugin_id.clone(),
                command,
                title,
                icon,
                submenu: c.decl["submenu"].as_str().map(str::to_owned),
                project_view: c.decl["projectViewContext"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// One row of the Tools menu: a command, or the commands its plugin puts under it.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolsEntry {
    pub title: String,
    run: RunCommand,
    pub children: Vec<(String, RunCommand)>,
}

thread_local! {
    /// The window whose entries the Tools menu shows, and those.
    static TOOLS: std::cell::RefCell<(Option<Arc<str>>, Vec<ToolsEntry>)> = Default::default();
}

/// The plugins' entries of the Tools menu, by title; the commands of a submenu in the order their plugin lists them.
fn tools_entries(backend: &Backend, cx: &App) -> Vec<ToolsEntry> {
    if !declares("menus", &backend.window, cx) {
        return Vec::new();
    }
    let facts = facts(backend, cx);
    let Some(all) = scope(&backend.window, cx) else { return Vec::new() };
    let children = |plugin: &str, command: &str| {
        let subs = all.ui.iter().filter(|c| c.point == ide_host::plugins::ui_points::TOOLS_SUBMENUS);
        let ids = subs
            .filter(|c| c.plugin_id == plugin && c.decl["command"] == command)
            .flat_map(|c| c.decl["commands"].as_array().into_iter().flatten().filter_map(|id| id.as_str()));
        ids.filter_map(|id| {
            let command = all.commands.iter().find(|c| c.plugin == plugin && c.decl.id == id)?;
            let run = RunCommand { plugin: plugin.to_owned(), command: id.to_owned(), ..Default::default() };
            when::holds(command.decl.when.as_deref(), &facts).then(|| (command.decl.title.clone(), run))
        })
        .collect()
    };
    let mut out: Vec<_> = menu("tools", &facts, &[], &backend.window, cx)
        .into_iter()
        .map(|e| ToolsEntry { children: children(&e.plugin, &e.command), run: e.action(None, &[]), title: e.title })
        .collect();
    out.sort_by_key(|e| e.title.to_lowercase());
    out
}

/// Has the Tools menu show the entries of `backend`'s window: when the window is `front`, or was the last one there.
pub fn sync_tools_menu(backend: &Backend, front: bool, cx: &mut App) {
    if !front && TOOLS.with_borrow(|(window, _)| window.as_ref().is_some_and(|w| *w != backend.window)) {
        return;
    }
    let entries = tools_entries(backend, cx);
    let before = TOOLS.replace((Some(backend.window.clone()), entries.clone())).1;
    if before != entries {
        cx.set_menus(crate::menus::menus());
    }
}

pub fn tools_menu() -> Vec<MenuItem> {
    let item = |title: &str, run: &RunCommand| MenuItem::action(title.to_owned(), run.clone());
    TOOLS.with_borrow(|(_, entries)| {
        let rows = entries.iter().map(|e| match e.children.is_empty() {
            true => item(&e.title, &e.run),
            false => MenuItem::submenu(Menu {
                name: e.title.clone().into(),
                items: e.children.iter().map(|(title, run)| item(title, run)).collect(),
                disabled: false,
            }),
        });
        let line = (!entries.is_empty()).then(MenuItem::separator);
        line.into_iter().chain(rows).collect()
    })
}

pub const GIT_BRANCHES: &str = "git.branches.popup";
pub const GIT_BRANCH: &str = "git.branch.context";
pub const GIT_LOG: &str = "git.log.context";

/// The plugins' entries of a Git menu: the branches popup, a branch's or that of commits.
pub fn git_menu(slot: &str, backend: &Backend, cx: &App) -> Vec<MenuEntry> {
    let about = Facts::from([("vcsKind".into(), json!("git")), ("vcsAnyGit".into(), json!(true))]);
    menu(slot, &facts(backend, cx), &[about], &backend.window, cx)
}

/// The buttons plugins add to the toolbar `menu`; `about` and `arg` say what a click is about.
pub fn toolbar(slot: &str, about: &Facts, arg: Option<String>, backend: &Backend, cx: &mut App) -> Vec<AnyElement> {
    if !declares("menus", &backend.window, cx) {
        return Vec::new();
    }
    let list = menu(slot, &facts(backend, cx), std::slice::from_ref(about), &backend.window, cx);
    let host = backend.plugins();
    list.into_iter()
        .map(|e| {
            let asset = |_| format!("commandIcon/{}", e.command);
            let icon = e.icon.as_deref().and_then(|i| icon(&e.plugin, i, asset, metrics::ICON, host.as_deref(), cx));
            let icon = icon.unwrap_or_else(|| crate::icons::icon("plugin", metrics::ICON, cx));
            let selector = format!("plugin-tool-{}-{}", e.plugin, e.command);
            let run = e.action(arg.clone(), &[]);
            let hover = theme::palette(cx).toolbar_hover;
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(move |d| d.bg(hover))
                .tooltip(theme::tooltip(e.title.clone()))
                .on_click(move |_, window, cx| window.dispatch_action(run.boxed_clone(), cx))
                .child(icon)
                .into_any_element()
        })
        .collect()
}

/// The plugins' buttons in the toolbar of a Run or Debug console.
pub fn run_toolbar(
    id: String,
    config: &ide_run::RunConfig,
    running: bool,
    debug: bool,
    backend: &Backend,
    cx: &mut App,
) -> Vec<AnyElement> {
    let about = Facts::from([
        ("runConfigKind".into(), json!(config.kind)),
        ("runConfigId".into(), json!(config.id)),
        ("runActive".into(), json!(running)),
        ("runDebug".into(), json!(debug)),
    ]);
    let arg = json!({"id": id, "configId": config.id, "kind": config.kind, "running": running, "debug": debug});
    toolbar("runConsole.toolbar", &about, Some(arg.to_string()), backend, cx)
}

/// The rows of `entries`, numbered from `first`: those of one plugin that name the same submenu are collected under it,
/// a submenu of one row is that row.
#[allow(clippy::type_complexity)]
pub fn rows(entries: &[MenuEntry], first: usize) -> Vec<Row> {
    let mut out: Vec<(Option<_>, Vec<Row>)> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let row = Row::data(first + i, e.title.clone());
        let group = e.submenu.as_deref().map(|s| (e.plugin.as_str(), s));
        match out.iter_mut().find(|(g, _)| g.is_some() && *g == group) {
            Some((_, rows)) => rows.push(row),
            None => out.push((group, vec![row])),
        }
    }
    out.into_iter()
        .map(|(group, mut rows)| match group {
            Some((_, label)) if rows.len() > 1 => Row::Sub { label: label.to_owned(), rows },
            _ => rows.remove(0),
        })
        .collect()
}

/// A plugin icon: a name of the app's own set, or an SVG of the package (`asset`, with a dark variant).
pub fn icon(
    plugin: &str,
    name: &str,
    asset: impl Fn(bool) -> String,
    size: Pixels,
    host: Option<&ide_host::plugins::PluginHost>,
    cx: &mut App,
) -> Option<AnyElement> {
    if !name.ends_with(".svg") {
        return crate::icons::known(name).then(|| crate::icons::icon(name, size, cx));
    }
    let host = host?;
    let dark = crate::theme::is_dark(cx);
    let mut load = |id: String| {
        let key = (plugin.to_owned(), id.clone());
        cx.default_global::<Declared>()
            .images
            .entry(key)
            .or_insert_with(|| {
                let found = host.assets(plugin, &id).ok()?.into_iter().find(|(k, _)| *k == id)?.1;
                Some(Arc::new(Image::from_bytes(ImageFormat::Svg, found.into_bytes())))
            })
            .clone()
    };
    let light = asset(false);
    let image = if dark { load(asset(true)).or_else(|| load(light)) } else { load(light) };
    image.map(|image| img(image).size(size).flex_none().into_any_element())
}

/// Whether a command is offered in this window: not hidden, and its `when` holds.
pub fn offered(command: &super::PluginCommand, facts: &Facts) -> bool {
    !command.decl.hidden && when::holds(command.decl.when.as_deref(), facts)
}

/// The one copy of a label a plugin gives a button of a notification, which are otherwise the app's own. A plugin
/// has only so many of them.
pub(super) fn label(text: &str) -> &'static str {
    static ALL: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();
    let mut all = ALL.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = all.get(text) {
        return known;
    }
    let label: &'static str = Box::leak(text.into());
    all.insert(label);
    label
}

/// Menus of changed files: of the working tree, and of a commit in Git Log.
pub const CHANGES: &str = "changes.context";
pub const LOG_CHANGES: &str = "git.log.changes.context";

/// Adds the plugins' entries of `kind` (`projectView.context`, `editorTab.context`) for `paths` to a context menu, and
/// their Open In entries to its Open In submenu (one of their own when it has none). The rows are numbered from `first`,
/// and [`file_menu`] names them by the same order.
pub fn extend_file_menu(rows: &mut Vec<Row>, list: &[MenuEntry], open_in: &[MenuEntry], first: usize) {
    if !list.is_empty() {
        rows.push(Row::Sep);
        rows.extend(self::rows(list, first));
    }
    if open_in.is_empty() {
        return;
    }
    let more = self::rows(open_in, first + list.len());
    let own = rows.iter_mut().find_map(|r| match r {
        Row::Sub { label, rows } if label == OPEN_IN => Some(rows),
        _ => None,
    });
    match own {
        Some(rows) => rows.extend(more),
        None => rows.extend([Row::Sep, Row::Sub { label: OPEN_IN.into(), rows: more }]),
    }
}

const OPEN_IN: &str = "Open In";

/// The plugins' entries of a file's context menu, and their Open In entries.
pub fn file_menu(
    kind: &str,
    paths: &[PathBuf],
    is_dir: bool,
    backend: &Backend,
    cx: &App,
) -> (Vec<MenuEntry>, Vec<MenuEntry>) {
    if paths.is_empty() || !declares("menus", &backend.window, cx) {
        return Default::default();
    }
    let facts = facts(backend, cx);
    let about = [resource_facts(paths, is_dir)];
    (menu(kind, &facts, &about, &backend.window, cx), menu("openIn", &facts, &about, &backend.window, cx))
}

/// The plugins' entries for changed `files` (those that still exist) in the menu `slot`.
pub fn changes_menu(slot: &str, files: &[PathBuf], backend: &Backend, cx: &App) -> Vec<MenuEntry> {
    file_menu(slot, files, false, backend, cx).0
}

/// Remembers the plugins' tool windows of `window`, for the lists of tool windows other views show.
pub fn set_tools(window: &Arc<str>, tools: Vec<crate::workspace::ToolId>, cx: &mut App) {
    cx.default_global::<Declared>().tools.insert(window.clone(), tools);
}

pub fn tools(window: &Arc<str>, cx: &App) -> Vec<crate::workspace::ToolId> {
    cx.try_global::<Declared>().and_then(|all| all.tools.get(window).cloned()).unwrap_or_default()
}

/// A pane a plugin adds to the Project view.
pub struct ProjectPane {
    pub plugin: String,
    pub id: String,
    pub title: String,
}

/// The plugins' panes of the Project view, in their order.
pub fn project_panes(window: &Arc<str>, cx: &App) -> Vec<ProjectPane> {
    let Some(all) = scope(window, cx) else { return Vec::new() };
    let mut list: Vec<_> = all
        .ui
        .iter()
        .filter(|c| c.point == "projectViewPanes")
        .filter_map(|c| {
            let text = |key: &str| c.decl[key].as_str().map(str::to_owned);
            let pane = ProjectPane { plugin: c.plugin_id.clone(), id: text("id")?, title: text("title")? };
            Some((c.decl["weight"].as_i64().unwrap_or(0), pane))
        })
        .collect();
    list.sort_by(|a, b| (a.0, &a.1.plugin, &a.1.id).cmp(&(b.0, &b.1.plugin, &b.1.id)));
    list.into_iter().map(|(_, p)| p).collect()
}

/// [`file_menu`] of the Project view: `about` is the pane and its selected rows. A selection without files (virtual
/// folders) has only the entries that ask for the pane.
pub fn project_menu(
    paths: &[PathBuf],
    is_dir: bool,
    about: &Value,
    backend: &Backend,
    cx: &App,
) -> (Vec<MenuEntry>, Vec<MenuEntry>) {
    if !declares("menus", &backend.window, cx) {
        return Default::default();
    }
    let facts = facts(backend, cx);
    let mut of = resource_facts(paths, is_dir);
    of.insert("projectViewId".into(), about["viewId"].clone());
    of.insert("projectViewNodeKind".into(), about["nodes"][0]["kind"].clone());
    let of = [of];
    let mut list = menu("projectView.context", &facts, &of, &backend.window, cx);
    if paths.is_empty() {
        list.retain(|e| e.project_view);
        return (list, Vec::new());
    }
    (list, menu("openIn", &facts, &of, &backend.window, cx))
}

/// Runs entry `n` of [`project_menu`].
pub fn run_project_entry(
    entries: &(Vec<MenuEntry>, Vec<MenuEntry>),
    n: usize,
    paths: &[PathBuf],
    about: &Value,
    window: &mut Window,
    cx: &mut App,
) {
    match entries.0.get(n).filter(|e| e.project_view) {
        Some(e) => window.dispatch_action(Box::new(e.action(Some(about.to_string()), paths)), cx),
        None => run_file_entry(entries, n, paths, window, cx),
    }
}

/// Runs entry `n` of [`file_menu`] about `paths`.
pub fn run_file_entry(
    (list, open_in): &(Vec<MenuEntry>, Vec<MenuEntry>),
    n: usize,
    paths: &[PathBuf],
    window: &mut Window,
    cx: &mut App,
) {
    let Some(first) = paths.first() else { return };
    if let Some(e) = list.iter().chain(open_in).nth(n) {
        window.dispatch_action(Box::new(e.action(Some(path_arg(first, None)), paths)), cx);
    }
}

/// `{path, line, column}` or the path alone, as a menu's argument.
pub fn path_arg(path: &Path, position: Option<(u32, u32)>) -> String {
    match position {
        Some((line, column)) => json!({ "path": path.to_string_lossy(), "line": line, "column": column }).to_string(),
        None => path.to_string_lossy().into_owned(),
    }
}

/// The facts of an editor: its path, language and state.
pub fn editor_facts(path: &Path, language: &str, read_only: bool, selection: bool) -> Facts {
    Facts::from([
        ("editorPath".into(), json!(path.to_string_lossy())),
        ("editorLangId".into(), json!(language)),
        ("editorLang".into(), json!(language)),
        ("editorReadOnly".into(), json!(read_only)),
        ("editorHasSelection".into(), json!(selection)),
        ("textEditorActive".into(), Value::Bool(true)),
        // Menus and Find Action are about the editor behind them, whatever holds the focus meanwhile.
        ("editorFocus".into(), Value::Bool(true)),
        ("editorTextFocus".into(), Value::Bool(true)),
        ("editorAreaFocus".into(), Value::Bool(true)),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn entry(plugin: &str, command: &str, submenu: Option<&str>) -> MenuEntry {
        MenuEntry {
            plugin: plugin.into(),
            command: command.into(),
            title: command.into(),
            icon: None,
            submenu: submenu.map(str::to_owned),
            project_view: false,
        }
    }

    fn shape(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::Item { id, label, .. } => format!("{id}:{label}"),
                Row::Sub { label, rows } => format!("{label}[{}]", shape(rows).join(",")),
                Row::Sep => "-".into(),
            })
            .collect()
    }

    #[test]
    fn a_plugin_s_submenu_collects_its_entries_and_one_entry_needs_none() {
        let list = [
            entry("a", "one", Some("Tools")),
            entry("a", "two", None),
            entry("a", "three", Some("Tools")),
            entry("b", "four", Some("Tools")),
        ];
        assert_eq!(shape(&rows(&list, 10)), ["Tools[10:one,12:three]", "11:two", "13:four"]);
    }

    #[test]
    fn the_resource_keys_name_the_file() {
        let facts = resource_facts(&[PathBuf::from("/p/mappers/UserMapper.xml")], false);
        assert!(when::holds(Some("resourceExtname == .xml && resourceDir == /p/mappers && !resourceIsDir"), &facts));
        let dir = resource_facts(&[PathBuf::from("/p/a.b"), PathBuf::from("/p/c")], true);
        assert!(when::holds(Some("resourceExtname == '' && resourceSelectionCount == 2"), &dir));
    }
}
