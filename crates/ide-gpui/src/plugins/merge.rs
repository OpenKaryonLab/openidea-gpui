//! The merge editors plugins provide: a choice in Settings › Version Control › Confirmation, and what the Conflicts
//! dialog runs for a file when one is chosen.

use super::ui::{self, RunCommand};
use super::when;
use crate::backend::Backend;
use crate::settings::Opt;
use gpui_kit::{App, SharedString};
use std::path::Path;

const POINT: &str = "mergeEditor";
const KEY: &str = "vcs.mergeEditor";

/// The Settings row: the built-in editor or that of an enabled plugin. A stored plugin that is off or gone stays
/// listed, so that Apply does not change it.
pub fn setting(cx: &App) -> Opt {
    let mut choices: Vec<(SharedString, SharedString)> = ui::all_declarations(POINT, cx)
        .into_iter()
        .map(|c| (c.plugin_id.clone().into(), ui::plugin_name(&c.plugin_id, cx).into()))
        .collect();
    choices.sort_by_key(|(_, name)| name.to_lowercase());
    let stored = Backend::settings(cx).map(|s| s.vcs.merge_editor).unwrap_or_default();
    if !stored.is_empty() && !choices.iter().any(|(id, _)| *id == stored) {
        let label = crate::locale::message("{name} (not available)", "name", &stored);
        choices.push((stored.into(), label.into()));
    }
    choices.insert(0, (SharedString::default(), crate::locale::text("Built-in")));
    Opt::select_owned(KEY, "Merge editor", choices).hint(
        "Resolve Conflicts opens files in this editor. Plugins that provide a merge editor are listed once enabled; the built-in editor opens while the chosen plugin is unavailable.",
    )
}

/// The command of the chosen plugin that resolves the conflicts of `path`, with the plugin's name; `None` for the
/// built-in editor.
pub fn editor_of(path: &Path, backend: &Backend, cx: &App) -> Option<(String, RunCommand)> {
    let chosen = backend.effective().vcs.merge_editor;
    let decl = ui::declarations(POINT, &backend.window, cx).into_iter().find(|c| c.plugin_id == chosen)?;
    let paths = vec![path.to_path_buf()];
    let mut facts = ui::facts(backend, cx);
    facts.extend(ui::resource_facts(&paths, false));
    when::holds(decl.decl["when"].as_str(), &facts).then_some(())?;
    let command = decl.decl["command"].as_str()?.to_owned();
    let arg = Some(path.to_string_lossy().into_owned());
    let name = ui::plugin_name(&chosen, cx);
    Some((name, RunCommand { plugin: chosen, command, arg, paths, git: None }))
}
