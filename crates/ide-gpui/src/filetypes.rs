//! File › Override File Type…: the language of the open file, whatever its name says. Kept per file in the project's
//! settings (`files.fileTypeOverrides`), as IDEA keeps it per project.

use crate::chooser::{Item, Picked};
use crate::prompt::Level;
use crate::workspace::Workspace;
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_workspace::SettingsScope;
use std::collections::BTreeMap;
use std::path::Path;

actions!(filetypes, [OverrideFileType]);

const KEY: &str = "files.fileTypeOverrides";

/// How the settings name `path`: relative to the project when it is inside.
fn key_of(path: &Path, root: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

impl Workspace {
    pub fn override_file_type(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.active_editor(cx).map(|v| v.read(cx).path.clone()) else { return };
        let Ok(open) = self.backend().host.project(&self.backend().window) else { return };
        let key = key_of(&path, &open.root);
        let overrides = open.settings.effective().files.file_type_overrides;
        let mut languages: Vec<(String, String)> =
            open.languages.all().into_iter().map(|l| (l.name, l.id.as_str().to_owned())).collect();
        languages.sort_by_key(|(name, id)| (name.to_lowercase(), id.clone()));
        let mut items = Vec::new();
        let mut targets = Vec::new();
        if overrides.contains_key(&key) {
            items.push(Item::new(crate::locale::text("Revert File Type Override")));
            targets.push(None);
        }
        for (i, (name, id)) in languages.iter().enumerate() {
            let same = |j: usize| languages.get(j).is_some_and(|l| l.0 == *name);
            let mut item = Item::new(name.clone());
            // The id tells languages of the same name apart.
            if same(i + 1) || i > 0 && same(i - 1) {
                item = item.detail(id.clone());
            }
            items.push(item);
            targets.push(Some(id.clone()));
        }
        let ws = cx.weak_entity();
        self.chooser().clone().update(cx, |c, cx| {
            c.show(
                crate::locale::text("Override File Type"),
                crate::locale::text("File type"),
                items,
                false,
                move |picked, _, cx| {
                    let Picked::Item(i) = picked else { return };
                    let mut overrides = overrides.clone();
                    match &targets[i] {
                        Some(id) => overrides.insert(key.clone(), id.clone()),
                        None => overrides.remove(&key),
                    };
                    ws.update(cx, |w, cx| w.store_file_types(overrides, cx)).ok();
                },
                window,
                cx,
            )
        });
    }

    fn store_file_types(&mut self, overrides: BTreeMap<String, String>, cx: &mut Context<Self>) {
        let json = serde_json::to_string(&overrides).unwrap_or_else(|_| "{}".into());
        let task = self.backend().call(cx, move |host, window| async move {
            ide_host::ops::project::settings_set(&host, &window, SettingsScope::Project, KEY.into(), json).map(drop)
        });
        cx.spawn(async move |w, cx| {
            let result = task.await;
            w.update(cx, |w, cx| match result {
                Ok(()) => w.backend().emit(IdeEvent::SettingsChanged { key: KEY.into() }),
                Err(e) => w.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn a_file_of_the_project_is_named_relative_to_it() {
        assert_eq!(key_of(Path::new("/p/src/a.txt"), Path::new("/p")), "src/a.txt");
        assert_eq!(key_of(Path::new("/other/a.txt"), Path::new("/p")), "/other/a.txt");
    }
}
