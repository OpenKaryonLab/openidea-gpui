//! What plugins declare for the window's menus, toolbars and status bar, projected onto the app's own widgets: the
//! entries of a menu whose `when` holds, as rows of [`crate::ctxpop`] that dispatch [`RunCommand`].

use super::when::{self, Facts};
use crate::backend::Backend;
use crate::ctxpop::Row;
use crate::theme::{self, metrics};
use gpui_kit::*;
use ide_extension::UiContribution;
use ide_host::plugins::PluginsSnapshot;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Runs a plugin's command with what a menu says it is about.
#[derive(Clone, Debug, Default, PartialEq, Action, serde::Serialize, serde::Deserialize, Eq)]
#[action(namespace = plugins, no_json)]
pub struct RunCommand {
    pub plugin: String,
    pub command: String,
    pub arg: Option<String>,
    pub paths: Vec<PathBuf>,
    /// The repositories and the branch a Git menu is about.
    pub git: Option<ide_plugin::GitActionContext>,
}

/// The UI contributions of the live plugins, their names, and what each window's editor is.
#[derive(Default)]
struct Declared {
    tools: BTreeMap<Arc<str>, Vec<crate::workspace::ToolId>>,
    ui: Arc<Vec<UiContribution>>,
    names: BTreeMap<String, String>,
    /// The capabilities each running plugin declares.
    capabilities: BTreeMap<String, Vec<String>>,
    titles: BTreeMap<(String, String), (String, Option<String>)>,
    windows: BTreeMap<Arc<str>, Facts>,
    images: BTreeMap<(String, String), Option<Arc<Image>>>,
}

impl Global for Declared {}

pub fn set(snapshot: &PluginsSnapshot, cx: &mut App) {
    let titles = super::commands_of(snapshot)
        .into_iter()
        .map(|c| ((c.plugin, c.decl.id), (c.decl.title, c.decl.icon)))
        .collect();
    let all = cx.default_global::<Declared>();
    all.ui = Arc::new(snapshot.ui.clone());
    all.names = snapshot.plugins.iter().map(|p| (p.id.clone(), p.name.clone())).collect();
    all.capabilities = snapshot
        .plugins
        .iter()
        .filter(|p| p.enabled && p.status != ide_host::plugins::PluginStatus::NeedsConsent)
        .map(|p| (p.id.clone(), p.capabilities.iter().map(|c| c.id.clone()).collect()))
        .collect();
    all.titles = titles;
    all.images.clear();
}

/// The declarations of one extension point, in the order plugins loaded.
pub fn declarations(point: &str, cx: &App) -> Vec<UiContribution> {
    let Some(all) = cx.try_global::<Declared>() else { return Vec::new() };
    all.ui.iter().filter(|c| c.point == point).cloned().collect()
}

pub fn declares(point: &str, cx: &App) -> bool {
    cx.try_global::<Declared>().is_some_and(|all| all.ui.iter().any(|c| c.point == point))
}

pub fn plugin_name(plugin: &str, cx: &App) -> String {
    cx.try_global::<Declared>().and_then(|all| all.names.get(plugin).cloned()).unwrap_or_else(|| plugin.to_owned())
}

/// The enabled plugins: id, name, and whether they declare any capability.
pub fn plugins(cx: &App) -> Vec<(String, String, bool)> {
    let Some(all) = cx.try_global::<Declared>() else { return Vec::new() };
    all.capabilities.iter().map(|(id, caps)| (id.clone(), plugin_name(id, cx), !caps.is_empty())).collect()
}

/// Whether a network permission of `plugin` takes its host from the setting `key`.
pub fn reads_host_of(plugin: &str, key: &str, cx: &App) -> bool {
    let caps = cx.try_global::<Declared>().and_then(|all| all.capabilities.get(plugin));
    caps.into_iter().flatten().any(|c| {
        c.strip_prefix("net:setting:").or_else(|| c.strip_prefix("net.http:setting:")).is_some_and(|k| k == key)
    })
}

/// The title of a plugin's command.
pub fn command_title(plugin: &str, command: &str, cx: &App) -> Option<String> {
    let key = (plugin.to_owned(), command.to_owned());
    cx.try_global::<Declared>()?.titles.get(&key).map(|(title, _)| title.clone())
}

/// Remembers what the focused editor of `window` is, for the `when` clauses of every menu there.
pub fn set_window_facts(window: &Arc<str>, facts: Facts, cx: &mut App) {
    let all = cx.default_global::<Declared>();
    if all.windows.get(window) != Some(&facts) {
        all.windows.insert(window.clone(), facts);
    }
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
pub fn menu(menu: &str, base: &Facts, about: &[Facts], cx: &App) -> Vec<MenuEntry> {
    entries(menu, None, base, about, cx)
}

/// The context menu entries `plugin` declares for the items of its own view.
pub fn view_item_menu(plugin: &str, view: &str, key: &str, base: &Facts, cx: &App) -> Vec<MenuEntry> {
    let kind = key.split(':').next().unwrap_or_default();
    let item = Facts::from([("viewItem".into(), json!(key)), ("viewItemKind".into(), json!(kind))]);
    entries("viewItem.context", Some((plugin, view)), base, &[item], cx)
}

fn entries(menu: &str, view: Option<(&str, &str)>, base: &Facts, about: &[Facts], cx: &App) -> Vec<MenuEntry> {
    let Some(all) = cx.try_global::<Declared>() else { return Vec::new() };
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

/// The plugins' entries of the branches popup, or of the menu of a branch.
pub fn git_menu(branch: bool, backend: &Backend, cx: &App) -> Vec<MenuEntry> {
    let slot = if branch { "git.branch.context" } else { "git.branches.popup" };
    let about = Facts::from([("vcsKind".into(), json!("git")), ("vcsAnyGit".into(), json!(true))]);
    menu(slot, &facts(backend, cx), &[about], cx)
}

/// The buttons plugins add to the toolbar `menu`; `about` and `arg` say what a click is about.
pub fn toolbar(slot: &str, about: &Facts, arg: Option<String>, backend: &Backend, cx: &mut App) -> Vec<AnyElement> {
    if !declares("menus", cx) {
        return Vec::new();
    }
    let list = menu(slot, &facts(backend, cx), std::slice::from_ref(about), cx);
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
    let mut out: Vec<(Option<(&str, &str)>, Vec<Row>)> = Vec::new();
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
    if paths.is_empty() || !declares("menus", cx) {
        return Default::default();
    }
    let facts = facts(backend, cx);
    let about = [resource_facts(paths, is_dir)];
    (menu(kind, &facts, &about, cx), menu("openIn", &facts, &about, cx))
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
pub fn project_panes(cx: &App) -> Vec<ProjectPane> {
    let Some(all) = cx.try_global::<Declared>() else { return Vec::new() };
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
    if !declares("menus", cx) {
        return Default::default();
    }
    let facts = facts(backend, cx);
    let mut of = resource_facts(paths, is_dir);
    of.insert("projectViewId".into(), about["viewId"].clone());
    of.insert("projectViewNodeKind".into(), about["nodes"][0]["kind"].clone());
    let of = [of];
    let mut list = menu("projectView.context", &facts, &of, cx);
    if paths.is_empty() {
        list.retain(|e| e.project_view);
        return (list, Vec::new());
    }
    (list, menu("openIn", &facts, &of, cx))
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
