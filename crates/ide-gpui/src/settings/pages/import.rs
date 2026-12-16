//! A settings.zip preview lives in this view until Import Selected. Only Apply writes the draft.
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use crate::templates::{self, Live, Var};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use ide_host::ops::settings_import::{Preview, preview};
use serde_json::{Value as Json, json};

pub(super) fn page() -> PageSpec {
    PageSpec::new("tools.importJetBrains", groups::TOOLS, "Import JetBrains Settings")
        .order(95)
        .keywords(&["IntelliJ", "settings.zip", "shortcuts", "live templates", "font"])
        .section(Section::plain(vec![Opt::custom("Import Settings", &["preview"], |draft, _, window, cx| {
            let draft = draft.clone();
            window
                .use_keyed_state("settings-import-jetbrains", cx, move |_, _| Import {
                    draft,
                    preview: None,
                    selected: [true; 3],
                    status: String::new(),
                    loading: false,
                })
                .into_any_element()
        })]))
}

struct Import {
    draft: Entity<Draft>,
    preview: Option<Preview>,
    selected: [bool; 3],
    status: String,
    loading: bool,
}

fn merge_templates(text: Option<&str>, preview: &Preview) -> Result<String, &'static str> {
    let invalid = "Fix live-templates.json before importing templates.";
    let mut doc = match text {
        Some(text) => serde_json::from_str::<Json>(text).map_err(|_| invalid)?,
        None => json!({"templates": {}, "deleted": []}),
    };
    if !doc.is_object()
        || doc.get("templates").is_some_and(|v| !v.is_object())
        || doc.get("deleted").is_some_and(|v| !v.is_array())
    {
        return Err(invalid);
    }
    for (id, t) in &preview.templates {
        let live = Live {
            id: id.clone(),
            abbrev: t.abbrev.clone(),
            group: t.group.clone(),
            description: t.description.clone(),
            body: t.body.clone(),
            contexts: t.contexts.clone(),
            variables: t
                .variables
                .iter()
                .map(|v| Var {
                    name: v.name.clone(),
                    expression: Some(v.expression.clone()).filter(|s| !s.is_empty()),
                    default_value: Some(v.default_value.clone()).filter(|s| !s.is_empty()),
                    skip_if_defined: Some(v.skip_if_defined),
                })
                .collect(),
            ..Live::default()
        };
        doc["templates"][id] = json!(live);
    }
    if let Some(deleted) = doc.get_mut("deleted").and_then(Json::as_array_mut) {
        deleted.retain(|id| !id.as_str().is_some_and(|id| preview.templates.contains_key(id)));
    }
    serde_json::to_string_pretty(&doc).map_err(|_| invalid)
}

fn merge_shortcuts(overrides: &mut Json, preview: &Preview) {
    for (id, shortcuts) in &preview.shortcuts {
        overrides[id] = json!(shortcuts);
    }
}

impl Import {
    fn choose(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(crate::locale::text("Preview settings.zip")),
        });
        self.loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                Some(cx.background_executor().spawn(async move { preview(&path) }).await)
            } else {
                None
            };
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Some(Ok(plan)) => {
                        this.selected =
                            [!plan.shortcuts.is_empty(), !plan.editor.is_empty(), !plan.templates.is_empty()];
                        this.preview = Some(plan);
                        this.status.clear();
                    }
                    Some(Err(e)) => {
                        this.preview = None;
                        this.status = crate::locale::text(&e.message).to_string();
                    }
                    None => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn stage(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self.preview.as_ref() else { return };
        let [shortcuts, editor, live] = self.selected;
        let scope = PageScope::Global;
        let result = self.draft.update(cx, |d, cx| {
            let text = if live { Some(merge_templates(d.file(templates::LIVE_FILE).as_deref(), plan)?) } else { None };
            if shortcuts {
                let id = d.get("keymap", scope);
                let id = id.as_str().unwrap_or_default();
                let mut custom = d.get("customKeymaps", scope);
                if custom.get(id).is_some_and(Json::is_object) {
                    merge_shortcuts(&mut custom[id]["overrides"], plan);
                    d.set("customKeymaps", custom, scope, cx);
                } else {
                    let mut overrides = d.get("keymapOverrides", scope);
                    merge_shortcuts(&mut overrides, plan);
                    d.set("keymapOverrides", overrides, scope, cx);
                }
            }
            if editor {
                for (key, value) in &plan.editor {
                    d.set(key, value.clone(), scope, cx);
                }
            }
            if let Some(text) = text {
                d.set_file(templates::LIVE_FILE, text, cx);
            }
            Ok::<_, &'static str>(())
        });
        match result {
            Ok(()) => {
                self.preview = None;
                self.status =
                    crate::locale::text("Selected changes are ready. Apply to save or Cancel to discard.").to_string();
            }
            Err(e) => self.status = crate::locale::text(e).to_string(),
        }
        cx.notify();
    }
}

impl Render for Import {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut view = div()
            .flex()
            .flex_col()
            .gap_2()
            .min_w_0()
            .child(
                div().child(
                    Button::new("import-zip")
                        .small()
                        .label(crate::locale::text("Choose settings.zip…"))
                        .disabled(self.loading)
                        .on_click(cx.listener(|this, _, _, cx| this.choose(cx))),
                ),
            )
            .child(self.status.clone());
        if let Some(p) = &self.preview {
            let rows = [
                (
                    "Shortcuts",
                    p.shortcuts.iter().map(|(id, keys)| format!("{id} · {}", keys.join(", "))).collect::<Vec<_>>(),
                ),
                ("Editor", p.editor.iter().map(|(key, value)| format!("{key} · {value}")).collect()),
                (
                    "Live Templates",
                    p.templates.values().map(|t| format!("{} · {} · {}", t.group, t.abbrev, t.description)).collect(),
                ),
                ("Skipped", p.skipped.clone()),
            ];
            for (i, (label, items)) in rows.into_iter().enumerate() {
                if items.is_empty() {
                    continue;
                }
                let title = format!("{} ({})", crate::locale::text(label), items.len());
                if i < self.selected.len() {
                    view = view.child(
                        Checkbox::new(("import-category", i)).label(title).checked(self.selected[i]).on_click(
                            cx.listener(move |this, on: &bool, _, cx| {
                                this.selected[i] = *on;
                                cx.notify();
                            }),
                        ),
                    );
                } else {
                    view = view.child(title);
                }
                view = view.child(
                    div()
                        .id(("import-summary", i))
                        .max_h(px(130.))
                        .overflow_y_scroll()
                        .children(items.into_iter().map(|s| div().child(s))),
                );
            }
            view = view.child(
                div()
                    .flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("import-selected")
                            .small()
                            .primary()
                            .label(crate::locale::text("Import Selected"))
                            .disabled(self.loading || !self.selected.contains(&true))
                            .on_click(cx.listener(|this, _, _, cx| this.stage(cx))),
                    )
                    .child(Button::new("cancel-import").small().label(crate::locale::text("Cancel")).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.preview = None;
                            this.status.clear();
                            cx.notify();
                        }),
                    )),
            );
        }
        view
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn reimport_preserves_unrelated_entries_and_updates_one_stable_template() {
        let mut plan = Preview::default();
        plan.templates.insert(
            "jetbrains-1".into(),
            ide_host::ops::settings_import::Template {
                abbrev: "out".into(),
                body: "hello".into(),
                ..Default::default()
            },
        );
        plan.shortcuts.insert("file.save".into(), vec!["Ctrl+S".into()]);
        let before = r#"{"templates":{"local":{"body":"original"}},"deleted":["local2","jetbrains-1"]}"#;
        let once = merge_templates(Some(before), &plan).unwrap();
        assert_eq!(once, merge_templates(Some(&once), &plan).unwrap());
        let doc = serde_json::from_str::<Json>(&once).unwrap();
        assert_eq!(doc["templates"]["local"]["body"], "original");
        assert_eq!(doc["deleted"], json!(["local2"]));
        assert!(merge_templates(Some("corrupt"), &plan).is_err());
        let old = merge_templates(Some(r#"{"templates":{}}"#), &plan).unwrap();
        assert!(templates::listed(Some(&old)).iter().any(|t| t.id == "jetbrains-1"));
        let mut keys = json!({"code.reformat":["Ctrl+L"]});
        merge_shortcuts(&mut keys, &plan);
        assert_eq!(keys, json!({"code.reformat":["Ctrl+L"], "file.save":["Ctrl+S"]}));
    }
}
