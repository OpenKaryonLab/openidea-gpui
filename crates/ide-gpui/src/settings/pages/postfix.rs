//! Editor › General › Postfix Completion: the postfix templates by language, on or off, and the user's own with add,
//! edit and delete. The edits go to `postfix-templates.json` in the config directory, staged in the dialog's [`Draft`]
//! until Apply; the editor reads the file again at the next expansion.

use crate::locale::text as tr;
use crate::settings::{Draft, Opt, PageSpec, Section, groups};
use crate::templates::{self as t, CustomPostfix, Options};
use crate::theme::metrics;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("editor.postfixCompletion", groups::EDITOR, "Postfix Completion")
            .order(66)
            .keywords(&["postfix", "template", "expression", "expand", "dot"])
            .section(Section::plain(vec![Opt::custom(
                "Postfix templates",
                &["add postfix template", "edit postfix template", "expand postfix templates with tab"],
                |draft, _, window, cx| {
                    let draft = draft.clone();
                    window
                        .use_keyed_state("settings-postfix", cx, |window, cx| PostfixView::new(draft, window, cx))
                        .into_any_element()
                },
            )])),
    ]
}

pub struct PostfixView {
    draft: Entity<Draft>,
    /// Index in [`t::POSTFIX_GROUPS`].
    group: usize,
    key: Entity<InputState>,
    description: Entity<InputState>,
    body: Entity<TextareaState>,
    statement: bool,
    /// The id of the user's template the fields show; `None` while they describe a new one.
    selected: Option<String>,
    _subs: Vec<Subscription>,
}

impl PostfixView {
    pub fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let key = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Key")));
        let description = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Description")));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 12)
                .placeholder(tr("Template text, e.g. println!(\"{}\", $EXPR$);$END$"))
        });
        let mut subs = vec![cx.observe(&draft, |_, _, cx| cx.notify())];
        for state in [&key, &description] {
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
        Self { draft, group: 0, key, description, body, statement: false, selected: None, _subs: subs }
    }

    /// The options with the unapplied edits.
    pub fn options(&self, cx: &App) -> Options {
        Options::parse(self.draft.read(cx).file(t::POSTFIX_FILE).as_deref())
    }

    fn change(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut Options)) {
        let mut options = self.options(cx);
        f(&mut options);
        self.draft.update(cx, |d, cx| d.set_file(t::POSTFIX_FILE, options.text(), cx));
    }

    /// Shows the templates of the language group `id`.
    pub fn show_group(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.group = t::POSTFIX_GROUPS.iter().position(|(g, ..)| *g == id).unwrap_or(0);
        self.clear(window, cx);
    }

    /// Fills the fields: with a template of the user to edit it, with a built-in (no id) to start a new one from it.
    pub fn fill(&mut self, template: &CustomPostfix, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = (!template.id.is_empty()).then(|| template.id.clone());
        self.statement = template.statement;
        self.key.update(cx, |s, cx| s.set_value(template.key.clone(), window, cx));
        self.description.update(cx, |s, cx| s.set_value(template.description.clone(), window, cx));
        self.body.update(cx, |s, cx| s.set_value(template.body.clone(), window, cx));
        cx.notify();
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fill(&CustomPostfix::default(), window, cx);
    }

    fn key_text(&self, cx: &App) -> String {
        self.key.read(cx).value().trim().to_owned()
    }

    fn filled(&self, cx: &App) -> bool {
        t::is_postfix_key(&self.key_text(cx)) && !self.body.read(cx).value().trim().is_empty()
    }

    /// Stores what the fields describe: as a new template (`add`), or as the selected one.
    pub fn store(&mut self, add: bool, cx: &mut Context<Self>) {
        if !self.filled(cx) {
            return;
        }
        let base = self.options(cx).custom.into_iter().find(|c| !add && Some(&c.id) == self.selected.as_ref());
        if !add && base.is_none() {
            return;
        }
        let template = CustomPostfix {
            group: t::POSTFIX_GROUPS[self.group].0.to_owned(),
            key: self.key_text(cx),
            description: self.description.read(cx).value().trim().to_owned(),
            body: self.body.read(cx).value().to_string(),
            statement: self.statement,
            ..base.unwrap_or_default()
        };
        let mut id = None;
        self.change(cx, |o| id = Some(o.store(template)));
        self.selected = id;
        cx.notify();
    }

    pub fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else { return };
        self.change(cx, |o| o.remove(&id));
        self.clear(window, cx);
    }
}

impl Render for PostfixView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *crate::theme::palette(cx);
        let options = self.options(cx);
        let switch = |id: &'static str, label: &str, on: bool, set: fn(&mut Options, bool), cx: &mut Context<Self>| {
            Checkbox::new(id)
                .label(tr(label))
                .checked(on)
                .on_click(cx.listener(move |this, on: &bool, _, cx| this.change(cx, |o| set(o, *on))))
        };
        let switches = [
            switch("postfix-on", "Enable postfix completion", options.enabled, |o, on| o.enabled = on, cx),
            switch(
                "postfix-list",
                "Show postfix templates in the completion list",
                options.show_in_completion,
                |o, on| o.show_in_completion = on,
                cx,
            )
            .disabled(!options.enabled),
            switch(
                "postfix-tab",
                "Expand postfix templates with Tab",
                options.expand_with_tab,
                |o, on| o.expand_with_tab = on,
                cx,
            )
            .disabled(!options.enabled),
        ];
        let group = t::POSTFIX_GROUPS[self.group].0;
        let groups = div().flex().flex_wrap().gap_1().children(t::POSTFIX_GROUPS.iter().enumerate().map(
            |(i, (id, title, _))| {
                Button::new(("postfix-group", i))
                    .label(*title)
                    .small()
                    .ghost()
                    .selected(i == self.group)
                    .on_click(cx.listener(move |this, _, window, cx| this.show_group(id, window, cx)))
            },
        ));
        // A built-in fills the fields without its id, so it can be the start of a template of the user.
        let builtins = t::builtin_postfix(group).map(|b| {
            let copy = CustomPostfix {
                key: b.key.clone(),
                description: b.description.clone(),
                body: b.body.clone(),
                variables: b.variables.clone(),
                statement: b.statement,
                ..CustomPostfix::default()
            };
            (b.id.clone(), copy)
        });
        let own = options.custom.iter().filter(|c| c.group == group).map(|c| (c.id.clone(), c.clone()));
        let mut list = div()
            .id("postfix-list-rows")
            .flex()
            .flex_col()
            .w_full()
            .max_h(px(260.))
            .overflow_y_scroll()
            .border_1()
            .border_color(p.border)
            .rounded(px(6.));
        for (i, (id, template)) in own.chain(builtins).enumerate() {
            let chosen = self.selected.as_ref() == Some(&id);
            let on = !options.disabled.contains(&id);
            let picked = template.clone();
            list = list.child(
                div()
                    .id(("postfix-row", i))
                    .debug_selector(move || format!("postfix-row-{i}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_0p5()
                    .when(chosen, |d| d.bg(p.selected))
                    .when(!chosen, |d| d.hover(|d| d.bg(p.hover)))
                    .child(Checkbox::new(("postfix-row-on", i)).checked(on).on_click(cx.listener(
                        move |this, on: &bool, _, cx| {
                            cx.stop_propagation();
                            this.change(cx, |o| o.set_enabled(&id, *on))
                        },
                    )))
                    .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(template.key))
                    .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(template.description))
                    .on_click(cx.listener(move |this, _, window, cx| this.fill(&picked, window, cx))),
            );
        }
        let (filled, has_selection) = (self.filled(cx), self.selected.is_some());
        let fields = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().w(px(120.)).child(Input::new(&self.key).small()))
                    .child(div().flex_1().child(Input::new(&self.description).small())),
            )
            .child(Textarea::new(&self.body))
            .child(
                Checkbox::new("postfix-statement")
                    .label(tr("Only for an expression at the start of a statement"))
                    .checked(self.statement)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.statement = *on;
                        cx.notify();
                    })),
            )
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(tr(
                "$EXPR$ is the expression before the dot; $END$ is where the caret ends; any other $NAME$ is a variable the expansion asks for.",
            )));
        let buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                Button::new("postfix-add")
                    .label(tr("Add"))
                    .small()
                    .disabled(!filled)
                    .on_click(cx.listener(|this, _, _, cx| this.store(true, cx))),
            )
            .child(
                Button::new("postfix-save")
                    .label(tr("Save Template"))
                    .small()
                    .primary()
                    .disabled(!filled || !has_selection)
                    .on_click(cx.listener(|this, _, _, cx| this.store(false, cx))),
            )
            .child(
                Button::new("postfix-delete")
                    .label(tr("Delete"))
                    .small()
                    .disabled(!has_selection)
                    .on_click(cx.listener(|this, _, window, cx| this.delete(window, cx))),
            )
            .child(
                Button::new("postfix-new")
                    .label(tr("Clear"))
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| this.clear(window, cx))),
            );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .children(switches)
            .child(groups)
            .child(list)
            .child(fields)
            .child(buttons)
    }
}
