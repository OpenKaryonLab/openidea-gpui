//! Editor › Live Templates (web: `features/templates/LiveTemplatesPage.tsx`): the templates by group,
//! with add, edit, delete and restore. The edits go to `live-templates.json` in the config directory,
//! staged in the dialog's [`Draft`] until Apply like every other option; the editor reads the file
//! again at the next expansion.

use crate::locale::text as tr;
use crate::settings::{Draft, Opt, PageSpec, Section, groups};
use crate::templates::{self as t, Live};
use crate::theme::metrics;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Rows of the list drawn; the filter narrows it down.
const MAX_ROWS: usize = 300;

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("editor.liveTemplates", groups::EDITOR, "Live Templates")
            .order(65)
            .keywords(&["live template", "snippet", "abbreviation", "template text", "expand"])
            .section(Section::plain(vec![Opt::custom(
                "Templates",
                &["add template", "edit template", "template group", "contexts"],
                |draft, _, window, cx| {
                    let draft = draft.clone();
                    window
                        .use_keyed_state("settings-live-templates", cx, |window, cx| {
                            LiveTemplatesView::new(draft, window, cx)
                        })
                        .into_any_element()
                },
            )])),
    ]
}

pub struct LiveTemplatesView {
    draft: Entity<Draft>,
    filter: Entity<InputState>,
    abbrev: Entity<InputState>,
    group: Entity<InputState>,
    description: Entity<InputState>,
    contexts: Entity<InputState>,
    body: Entity<TextareaState>,
    /// The id of the template the fields show; `None` while they describe a new one.
    selected: Option<String>,
    /// The groups folded in this window; the filter shows its matches inside them too.
    folded: std::collections::BTreeSet<String>,
    _subs: Vec<Subscription>,
}

impl LiveTemplatesView {
    pub fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |hint: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(tr(hint)))
        };
        let filter = input("Filter templates", window, cx);
        let abbrev = input("Abbreviation", window, cx);
        let group = input("Group, e.g. Rust", window, cx);
        let description = input("Description", window, cx);
        let contexts = input("Contexts: language ids, e.g. rust, or any", window, cx);
        let body = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(3, 12).placeholder(tr("Template text, e.g. println!(\"$END$\");"))
        });
        let mut subs = vec![cx.observe(&draft, |_, _, cx| cx.notify())];
        for state in [&filter, &abbrev, &group, &description, &contexts] {
            subs.push(cx.subscribe(state, |_, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify();
                }
            }));
        }
        subs.push(cx.subscribe(&body, |_, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                cx.notify();
            }
        }));
        Self {
            draft,
            filter,
            abbrev,
            group,
            description,
            contexts,
            body,
            selected: None,
            folded: Default::default(),
            _subs: subs,
        }
    }

    /// Folds or unfolds the templates of `group`.
    pub fn toggle_group(&mut self, group: &str, cx: &mut Context<Self>) {
        if !self.folded.remove(group) {
            self.folded.insert(group.to_owned());
        }
        cx.notify();
    }

    fn text(&self, cx: &App) -> Option<String> {
        self.draft.read(cx).file(t::LIVE_FILE)
    }

    /// The templates with the unapplied edits.
    pub fn templates(&self, cx: &App) -> Vec<Live> {
        t::listed(self.text(cx).as_deref())
    }

    fn stage(&self, text: String, cx: &mut App) {
        self.draft.update(cx, |d, cx| d.set_file(t::LIVE_FILE, text, cx));
    }

    /// Shows `template` in the fields, for editing.
    pub fn select(&mut self, template: &Live, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(template.id.clone());
        let fields = [
            (&self.abbrev, template.abbrev.clone()),
            (&self.group, template.group.clone()),
            (&self.description, template.description.clone()),
            (&self.contexts, template.contexts.join(", ")),
        ];
        for (state, value) in fields {
            state.update(cx, |s, cx| s.set_value(value, window, cx));
        }
        let body = template.body.clone();
        self.body.update(cx, |s, cx| s.set_value(body, window, cx));
        cx.notify();
    }

    /// Types `text` as the template text.
    pub fn set_body(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.to_owned();
        self.body.update(cx, |s, cx| s.set_value(text, window, cx));
    }

    /// Empties the fields for a new template.
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        for state in [&self.abbrev, &self.group, &self.description, &self.contexts] {
            state.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.body.update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    fn field(state: &Entity<InputState>, cx: &App) -> String {
        state.read(cx).value().trim().to_owned()
    }

    fn filled(&self, cx: &App) -> bool {
        !Self::field(&self.abbrev, cx).is_empty() && !self.body.read(cx).value().trim().is_empty()
    }

    /// The template the fields describe, on top of `base` (the selected one, or a new one).
    fn template_of_fields(&self, base: Live, cx: &App) -> Live {
        let contexts: Vec<String> =
            Self::field(&self.contexts, cx).split(',').map(|c| c.trim().to_owned()).filter(|c| !c.is_empty()).collect();
        Live {
            abbrev: Self::field(&self.abbrev, cx),
            group: Self::field(&self.group, cx),
            description: Self::field(&self.description, cx),
            contexts: if contexts.is_empty() { vec!["any".into()] } else { contexts },
            body: self.body.read(cx).value().to_string(),
            ..base
        }
    }

    /// Adds the template the fields describe as a new one, and selects it.
    pub fn add(&mut self, cx: &mut Context<Self>) {
        if !self.filled(cx) {
            return;
        }
        let all = self.templates(cx);
        let mut template = self.template_of_fields(Live::default(), cx);
        template.id = t::new_id(&template.group, &template.abbrev, &all);
        self.selected = Some(template.id.clone());
        self.folded.remove(&template.group);
        self.stage(t::with_template(self.text(cx).as_deref(), template), cx);
    }

    /// Stores the fields as the selected template.
    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else { return };
        let Some(base) = self.templates(cx).into_iter().find(|t| t.id == id) else { return };
        if !self.filled(cx) {
            return;
        }
        let template = self.template_of_fields(base, cx);
        self.folded.remove(&template.group);
        self.stage(t::with_template(self.text(cx).as_deref(), template), cx);
    }

    pub fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else { return };
        self.stage(t::without_template(self.text(cx).as_deref(), &id), cx);
        self.clear(window, cx);
    }

    fn set_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let Some(mut template) = self.templates(cx).into_iter().find(|t| t.id == id) else { return };
        template.enabled = (!enabled).then_some(false);
        self.stage(t::with_template(self.text(cx).as_deref(), template), cx);
    }

    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stage(t::restored_builtins(self.text(cx).as_deref()), cx);
        self.clear(window, cx);
    }
}

impl Render for LiveTemplatesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *crate::theme::palette(cx);
        let (border, muted, selected_bg, hover) = (p.border, p.fg_muted, p.selected, p.hover);
        let needle = self.filter.read(cx).value().to_lowercase();
        let all = self.templates(cx);
        let shown: Vec<&Live> = all
            .iter()
            .filter(|t| {
                needle.is_empty()
                    || [&t.abbrev, &t.description, &t.group].iter().any(|s| s.to_lowercase().contains(&needle))
            })
            .collect();
        let mut list = div()
            .id("live-templates-list")
            .flex()
            .flex_col()
            .w_full()
            .max_h(px(260.))
            .overflow_y_scroll()
            .border_1()
            .border_color(border)
            .rounded(px(6.));
        let mut group = None;
        let mut rows = 0;
        for (i, template) in shown.into_iter().enumerate() {
            let folded = needle.is_empty() && self.folded.contains(&template.group);
            if group != Some(template.group.as_str()) {
                group = Some(template.group.as_str());
                let (name, key) = (template.group.clone(), format!("live-template-group-{}", template.group));
                list = list.child(
                    div().flex().px_1().pt_1().child(
                        Button::new(SharedString::from(key.clone()))
                            .debug_selector(move || key.clone())
                            .ghost()
                            .xsmall()
                            .child(crate::icons::icon(
                                if folded { "chevron-right" } else { "chevron-down" },
                                px(12.),
                                cx,
                            ))
                            .child(template.group.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_group(&name, cx))),
                    ),
                );
            }
            if folded || rows == MAX_ROWS {
                continue;
            }
            rows += 1;
            let (id, chosen) = (template.id.clone(), self.selected.as_deref() == Some(template.id.as_str()));
            let enabled = template.enabled != Some(false);
            let picked = template.clone();
            list = list.child(
                div()
                    .id(("live-template", i))
                    .debug_selector(move || format!("live-template-{i}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_0p5()
                    .when(chosen, |d| d.bg(selected_bg))
                    .when(!chosen, |d| d.hover(|d| d.bg(hover)))
                    .child(
                        Checkbox::new(("live-template-on", i))
                            .checked(enabled)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| this.set_enabled(&id, *on, cx))),
                    )
                    .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(template.abbrev.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_color(muted).child(template.description.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| this.select(&picked, window, cx))),
            );
        }
        let filled = self.filled(cx);
        let has_selection = self.selected.is_some();
        let fields = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().w(px(120.)).child(Input::new(&self.abbrev).small()))
                    .child(div().flex_1().child(Input::new(&self.description).small())),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().w(px(120.)).child(Input::new(&self.group).small()))
                    .child(div().flex_1().child(Input::new(&self.contexts).small())),
            )
            .child(Textarea::new(&self.body))
            .child(
                div().text_size(metrics::fs_small()).text_color(muted).child(tr(
                    "$NAME$ is a variable the expansion asks for; $END$ is where the caret ends; $SELECTION$ is the surrounded text.",
                )),
            );
        let buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                Button::new("live-template-add")
                    .label(tr("Add"))
                    .small()
                    .disabled(!filled)
                    .on_click(cx.listener(|this, _, _, cx| this.add(cx))),
            )
            .child(
                Button::new("live-template-save")
                    .label(tr("Save Template"))
                    .small()
                    .primary()
                    .disabled(!filled || !has_selection)
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            )
            .child(
                Button::new("live-template-delete")
                    .label(tr("Delete"))
                    .small()
                    .disabled(!has_selection)
                    .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
            )
            .child(
                Button::new("live-template-new")
                    .label(tr("Clear"))
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| this.clear(window, cx))),
            )
            .child(
                Button::new("live-template-restore")
                    .label(tr("Restore Built-in Templates"))
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| this.restore(window, cx))),
            );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(Input::new(&self.filter).small())
            .child(list)
            .child(fields)
            .child(buttons)
    }
}
