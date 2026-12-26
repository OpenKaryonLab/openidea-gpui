//! What plugins add to the context menus and toolbars of the Maven and Gradle tool windows.

use super::ui::{self, MenuEntry, RunCommand};
use super::when::Facts;
use crate::backend::Backend;
use crate::ctxpop::Row;
use gpui_kit::{AnyElement, App, Window};
use serde::Serialize;
use serde_json::json;
use std::path::PathBuf;

/// The rows plugins add are numbered from here.
pub const PLUGIN: usize = 1000;

/// A row that belongs to a project, as the command sees it. Paths are absolute.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildNode {
    /// `maven` or `gradle`.
    pub tool: &'static str,
    /// `project`, `phase`, `goal`, `task`, `dependency` or a folder of the tree (`lifecycle`, `plugins`, ...).
    pub kind: &'static str,
    pub name: String,
    pub project_dir: PathBuf,
    pub project_file: Option<PathBuf>,
    /// The Gradle path (`:app`); none for Maven.
    pub project_path: Option<String>,
}

fn facts(node: Option<&BuildNode>) -> Facts {
    let text = |of: fn(&BuildNode) -> Option<&str>| json!(node.and_then(of).unwrap_or_default());
    Facts::from([
        ("buildNodeKind".into(), text(|n| Some(n.kind))),
        ("buildNodeName".into(), text(|n| Some(&n.name))),
        ("buildProjectPath".into(), text(|n| n.project_path.as_deref())),
        ("buildSelectionCount".into(), json!(node.iter().len())),
    ])
}

fn arg(node: Option<&BuildNode>) -> String {
    json!({ "nodes": node.as_slice() }).to_string()
}

fn entries(node: &BuildNode, backend: &Backend, cx: &App) -> Vec<MenuEntry> {
    if !ui::declares("menus", &backend.window, cx) {
        return Vec::new();
    }
    let slot = format!("{}.context", node.tool);
    ui::menu(&slot, &ui::facts(backend, cx), &[facts(Some(node))], &backend.window, cx)
}

/// Adds the plugins' entries for `node` to its context menu.
pub fn extend_menu(rows: &mut Vec<Row>, node: Option<&BuildNode>, backend: &Backend, cx: &App) {
    let entries = node.map(|n| entries(n, backend, cx)).unwrap_or_default();
    if !entries.is_empty() && !rows.is_empty() {
        rows.push(Row::Sep);
    }
    rows.extend(ui::rows(&entries, PLUGIN));
}

/// Runs the entry `id` that [`extend_menu`] added.
pub fn run(id: usize, node: Option<&BuildNode>, backend: &Backend, window: &mut Window, cx: &mut App) {
    let Some(node) = node else { return };
    if let Some(entry) = entries(node, backend, cx).get(id - PLUGIN) {
        let run: RunCommand = entry.action(Some(arg(Some(node))), &[]);
        window.dispatch_action(Box::new(run), cx);
    }
}

/// The plugins' buttons in the toolbar of `tool`'s window, about the selected row.
pub fn toolbar(tool: &str, node: Option<&BuildNode>, backend: &Backend, cx: &mut App) -> Vec<AnyElement> {
    ui::toolbar(&format!("{tool}.toolbar"), &facts(node), Some(arg(node)), backend, cx)
}
