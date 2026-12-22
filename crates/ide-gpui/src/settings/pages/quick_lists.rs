//! Appearance & Behavior › Quick Lists: the lists on the left, the name and actions of the selected one on the right.
//! Staged in the dialog's [`Draft`] until Apply; the shortcut of a list is set in Keymap.

use crate::keymap::keymap_actions;
use crate::locale::text as tr;
use crate::quicklists::{SEPARATOR, new_id};
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use crate::theme::metrics;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::*;
use ide_core::settings::QuickList;

const KEY: &str = "quickLists";
/// Actions offered below the filter at once.
const OFFERED: usize = 8;

pub(super) fn page() -> PageSpec {
    PageSpec::new("quickLists", groups::APPEARANCE, "Quick Lists")
        .order(20)
        .keywords(&["popup", "actions", "custom menu"])
        .section(Section::plain(vec![Opt::custom(
            "Quick Lists",
            &["add quick list", "actions of the list"],
            |draft, _, window, cx| {
                let draft = draft.clone();
                window
                    .use_keyed_state("settings-quick-lists", cx, |window, cx| QuickListsView::new(draft, window, cx))
                    .into_any_element()
            },
        )]))
}

pub struct QuickListsView {
    draft: Entity<Draft>,
    name: Entity<InputState>,
    filter: Entity<InputState>,
    selected: Option<String>,
    _subs: Vec<Subscription>,
}

impl QuickListsView {
    pub fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Name")));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Find an action to add")));
        let subs = vec![
            cx.observe(&draft, |_, _, cx| cx.notify()),
            cx.subscribe(&name, |this, input, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    let name = input.read(cx).value().trim().to_owned();
                    this.edit(|l| l.name = name, cx);
                }
            }),
            cx.subscribe(&filter, |_, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        let mut view = Self { draft, name, filter, selected: None, _subs: subs };
        if let Some(first) = view.lists(cx).first() {
            view.select(&first.id.clone(), window, cx);
        }
        view
    }

    /// The lists with the unapplied edits.
    pub fn lists(&self, cx: &App) -> Vec<QuickList> {
        serde_json::from_value(self.draft.read(cx).get(KEY, PageScope::Global)).unwrap_or_default()
    }

    fn store(&self, lists: &[QuickList], cx: &mut Context<Self>) {
        let value = serde_json::to_value(lists).unwrap_or_default();
        self.draft.update(cx, |d, cx| d.set(KEY, value, PageScope::Global, cx));
    }

    fn edit(&mut self, change: impl FnOnce(&mut QuickList), cx: &mut Context<Self>) {
        let mut lists = self.lists(cx);
        let Some(list) = lists.iter_mut().find(|l| Some(&l.id) == self.selected.as_ref()) else { return };
        let before = list.clone();
        change(list);
        if *list != before {
            self.store(&lists, cx);
        }
    }

    pub fn select(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(list) = self.lists(cx).into_iter().find(|l| l.id == id) else { return };
        self.selected = Some(list.id);
        self.name.update(cx, |s, cx| s.set_value(list.name, window, cx));
        cx.notify();
    }

    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut lists = self.lists(cx);
        let id = new_id(&lists);
        lists.push(QuickList { id: id.clone(), name: tr("Unnamed").to_string(), ..Default::default() });
        self.store(&lists, cx);
        self.select(&id, window, cx);
    }

    pub fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut lists = self.lists(cx);
        let Some(at) = lists.iter().position(|l| Some(&l.id) == self.selected.as_ref()) else { return };
        lists.remove(at);
        self.selected = None;
        self.store(&lists, cx);
        match lists.get(at.min(lists.len().saturating_sub(1))) {
            Some(next) => self.select(&next.id.clone(), window, cx),
            None => self.name.update(cx, |s, cx| s.set_value("", window, cx)),
        }
    }

    pub fn add_action(&mut self, action: &str, cx: &mut Context<Self>) {
        self.edit(|l| l.actions.push(action.to_owned()), cx);
    }

    pub fn move_action(&mut self, at: usize, by: isize, cx: &mut Context<Self>) {
        self.edit(
            |l| {
                if let Some(to) = at.checked_add_signed(by).filter(|to| *to < l.actions.len()) {
                    l.actions.swap(at, to);
                }
            },
            cx,
        );
    }

    pub fn remove_action(&mut self, at: usize, cx: &mut Context<Self>) {
        self.edit(
            |l| {
                if at < l.actions.len() {
                    l.actions.remove(at);
                }
            },
            cx,
        );
    }
}

impl Render for QuickListsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = crate::theme::palette(cx).fg_muted;
        let lists = self.lists(cx);
        let known = keymap_actions();
        let selected = lists.iter().find(|l| Some(&l.id) == self.selected.as_ref());
        let small = |id: &'static str, i: usize, label: &'static str| {
            Button::new((id, i)).label(tr(label)).xsmall().debug_selector(move || format!("{id}-{i}"))
        };
        let names = lists.iter().enumerate().map(|(i, list)| {
            let id = list.id.clone();
            Button::new(("quick-list", i))
                .label(list.name.clone())
                .small()
                .selected(Some(&list.id) == self.selected.as_ref())
                .on_click(cx.listener(move |this, _, window, cx| this.select(&id, window, cx)))
        });
        let top = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .children(names)
            .child(
                Button::new("quick-list-add")
                    .label(tr("Add"))
                    .small()
                    .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
            )
            .child(
                Button::new("quick-list-remove")
                    .label(tr("Remove"))
                    .small()
                    .disabled(selected.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
            );
        let body = selected.map(|list| {
            let last = list.actions.len().saturating_sub(1);
            let rows = list.actions.iter().enumerate().map(|(i, id)| {
                let label: SharedString = match known.iter().find(|a| a.id == id) {
                    Some(action) => tr(action.label),
                    None if id == SEPARATOR => tr("Separator"),
                    None => id.clone().into(),
                };
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(
                        small("quick-list-up", i, "Up")
                            .disabled(i == 0)
                            .on_click(cx.listener(move |this, _, _, cx| this.move_action(i, -1, cx))),
                    )
                    .child(
                        small("quick-list-down", i, "Down")
                            .disabled(i == last)
                            .on_click(cx.listener(move |this, _, _, cx| this.move_action(i, 1, cx))),
                    )
                    .child(
                        small("quick-list-drop", i, "Remove")
                            .on_click(cx.listener(move |this, _, _, cx| this.remove_action(i, cx))),
                    )
            });
            let needle = self.filter.read(cx).value().trim().to_lowercase();
            let found = known
                .iter()
                .filter(|a| !needle.is_empty() && tr(a.label).to_lowercase().contains(&needle))
                .take(OFFERED)
                .enumerate()
                .map(|(i, a)| {
                    let id = a.id;
                    Button::new(("quick-list-offer", i))
                        .label(tr(a.label))
                        .xsmall()
                        .on_click(cx.listener(move |this, _, _, cx| this.add_action(id, cx)))
                });
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(Input::new(&self.name).small())
                .children(rows)
                .child(
                    div().flex().gap_1().child(div().flex_1().child(Input::new(&self.filter).small())).child(
                        Button::new("quick-list-separator")
                            .label(tr("Add Separator"))
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| this.add_action(SEPARATOR, cx))),
                    ),
                )
                .child(div().flex().flex_wrap().gap_1().children(found))
        });
        div().flex().flex_col().gap_2().w_full().child(top).children(body).child(
            div()
                .text_size(metrics::fs_small())
                .text_color(muted)
                .child(tr("A quick list opens from Search Everywhere, or with the shortcut you give it in Keymap.")),
        )
    }
}
