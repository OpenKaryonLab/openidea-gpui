//! Provider metadata, SDK and dependency inputs of File › New Project.
use super::*;
use crate::settings::pages::{detected, sdk_label};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use ide_scaffold::DependencyGroup;
use ide_sdk::{Sdk, SdkKind};

impl Drop for NewProjectDialog {
    fn drop(&mut self) {
        if let Some(id) = self.options_request.take() {
            self.backend.host.cancel_request(id);
        }
    }
}

fn sdk_value(sdk: &Sdk, version: bool, min: Option<&str>) -> Option<String> {
    if let Some(min) = min
        && !ide_scaffold::version_at_least(sdk.version.as_deref()?, min)
    {
        return None;
    }
    if version {
        sdk.version.clone()
    } else {
        Some(sdk.home.as_ref().unwrap_or(&sdk.path).to_string_lossy().into_owned())
    }
}

impl NewProjectDialog {
    pub(super) fn load_options(&mut self, debounce: bool, cx: &mut Context<Self>) {
        if let Some(id) = self.options_request.take() {
            self.backend.host.cancel_request(id);
        }
        self.options_task = None;
        self.options_error = None;
        for old in self.provider_fields.drain(..) {
            self.values.remove(&old.id);
        }
        cx.notify();
        if !self.generator().dynamic {
            return;
        }
        let id = RequestId::next();
        self.options_request = Some(id);
        let generator = self.generator().id.clone();
        let values = self.collect(cx);
        self.options_task = Some(cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor().timer(std::time::Duration::from_millis(350)).await;
            }
            let Ok(task) = this.update(cx, |this, cx| {
                this.backend.call(cx, move |host, _| async move {
                    ops::scaffold::scaffold_options(&host, generator, values, id).await
                })
            }) else {
                return;
            };
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.options_request != Some(id) {
                    return;
                }
                this.options_request = None;
                match result {
                    Ok(fields) => {
                        for field in &fields {
                            this.values.insert(field.id.clone(), initial(field));
                        }
                        this.provider_fields = fields;
                    }
                    Err(e) => this.options_error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub(super) fn sdk_picker(
        &self,
        field: &Field,
        sdk: &str,
        version: bool,
        min: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind = match sdk {
            "jdk" => SdkKind::Jdk,
            "dotnet" => SdkKind::Dotnet,
            _ => return div().child(crate::locale::text("Automatic")).into_any_element(),
        };
        let mut choices = vec![(crate::locale::text("Automatic").to_string(), String::new())];
        let found = detected(kind, None, cx);
        for sdk in found.iter().flatten() {
            if let Some(value) = sdk_value(sdk, version, min) {
                choices.push((sdk_label(sdk), value));
            }
        }
        let key = field.id.clone();
        let current = self.values.get(&key).cloned().unwrap_or_default();
        let shown =
            choices.iter().find(|(_, v)| *v == current).map(|(l, _)| l.clone()).unwrap_or_else(|| current.clone());
        let view = cx.weak_entity();
        let selector = format!("np-sdk-{key}");
        Button::new(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .label(shown)
            .small()
            .outline()
            .dropdown_caret(true)
            .disabled(found.is_none())
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for (label, value) in choices.clone() {
                    let (view, key) = (view.clone(), key.clone());
                    menu = menu.item(PopupMenuItem::new(label).checked(value == current).on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| {
                            this.values.insert(key.clone(), value.clone());
                            cx.notify();
                        })
                        .ok();
                    }));
                }
                menu
            })
            .into_any_element()
    }

    pub(super) fn dependencies(&self, field: &Field, groups: &[DependencyGroup], cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let query = self.dependency_filter.read(cx).value().trim().to_lowercase();
        let selected = self.values.get(&field.id).map(String::as_str).unwrap_or_default();
        let mut items = Vec::new();
        for group in groups {
            let mut header = false;
            for dep in &group.items {
                if dep.id.is_empty()
                    || dep.id.contains(',')
                    || (!query.is_empty()
                        && ![&group.name, &dep.name, &dep.id, &dep.description]
                            .iter()
                            .any(|s| s.to_lowercase().contains(&query)))
                {
                    continue;
                }
                if !header {
                    items.push(
                        div()
                            .text_color(p.fg_muted)
                            .text_size(metrics::fs_small())
                            .child(group.name.clone())
                            .into_any_element(),
                    );
                    header = true;
                }
                let id = dep.id.clone();
                let key = field.id.clone();
                let selector = format!("np-dependency-{id}");
                items.push(
                    div()
                        .debug_selector(move || selector.clone())
                        .child(
                            Checkbox::new(SharedString::from(format!("np-dep-{id}")))
                                .w_full()
                                .label(dep.name.clone())
                                .checked(selected.split(',').any(|d| d == id))
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    let value = this.values.entry(key.clone()).or_default();
                                    let mut ids: Vec<_> =
                                        value.split(',').filter(|s| !s.is_empty() && *s != id).collect();
                                    if *checked {
                                        ids.push(&id);
                                    }
                                    *value = ids.join(",");
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                );
            }
        }
        if items.is_empty() {
            items.push(
                div().text_color(p.fg_muted).child(crate::locale::text("No matching dependencies")).into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .debug_selector(|| "np-dependency-filter".into())
                    .child(Input::new(&self.dependency_filter).small()),
            )
            .child(div().id("np-dependencies").h(px(160.)).overflow_y_scroll().children(items))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn sdk_fields_use_the_installation_home_or_a_pinned_version_and_exclude_old_sdks() {
        let sdk = Sdk {
            path: "/jdk/bin/java".into(),
            name: "OpenJDK".into(),
            version: Some("21.0.2".into()),
            source: "system".into(),
            home: Some("/jdk".into()),
            extra: None,
        };
        assert_eq!(sdk_value(&sdk, false, Some("21")).as_deref(), Some("/jdk"));
        assert_eq!(sdk_value(&sdk, true, None).as_deref(), Some("21.0.2"));
        assert!(sdk_value(&sdk, false, Some("22")).is_none());
    }
}
