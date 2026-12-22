//! Tells which values of a `settings.toml` were dropped because they are invalid, once per file.

use crate::locale;
use crate::prompt::Level;
use crate::workspace::Workspace;
use gpui_kit::*;
use ide_host::ops::project::settings_take_warnings;
use ide_workspace::settings::{SettingsScope, SettingsWarning};
use std::rc::Rc;

/// The file, each invalid key with the parser's message, and what is used instead.
pub fn message(warning: &SettingsWarning) -> String {
    let name = if warning.scope == SettingsScope::Project { ".openidea/settings.toml" } else { "settings.toml" };
    let mut lines = vec![locale::message("Invalid settings in {name}", "name", name)];
    for invalid in &warning.invalid {
        let part = |p: &String| if p.contains('.') { format!("{p:?}") } else { p.clone() };
        let key = invalid.path.iter().map(part).collect::<Vec<_>>().join(".");
        lines.push(if key.is_empty() { invalid.message.clone() } else { format!("{key} — {}", invalid.message) });
    }
    let rest = if warning.invalid.iter().any(|i| i.path.is_empty()) {
        "The entire file was ignored."
    } else if warning.scope == SettingsScope::Project {
        "Using global settings or defaults for these values."
    } else {
        "Using defaults for these values."
    };
    lines.push(locale::text(rest).into());
    lines.join("\n")
}

impl Workspace {
    /// The host hands out each file's warning once, whichever window asks first.
    pub(crate) fn warn_invalid_settings(&mut self, cx: &mut Context<Self>) {
        let task = self.backend().call(cx, |host, w| async move { settings_take_warnings(&host, &w) });
        cx.spawn(async move |this, cx| {
            let Ok(warnings) = task.await else { return };
            this.update(cx, |this, cx| {
                for warning in warnings {
                    let (ws, file) = (cx.entity().downgrade(), warning.file.to_path_buf());
                    let open = Rc::new(move |window: &mut Window, cx: &mut App| {
                        ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)).ok();
                    });
                    let text = message(&warning);
                    this.overlay()
                        .clone()
                        .update(cx, |o, cx| o.offer(Level::Warning, text, vec![("Open settings.toml", open)], cx));
                }
            })
            .ok();
        })
        .detach();
    }
}
