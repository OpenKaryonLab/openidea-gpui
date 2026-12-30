//! The WHERE and ORDER BY fields above a table's rows, with the conditions used before for the same table.

use super::*;
use crate::ctxpop::{self, Row as MenuRow};
use serde::{Deserialize, Serialize};

const KEY: &str = "db-filter-history";
/// Conditions remembered per field of a table, and tables remembered.
const CONDITIONS: usize = 20;
const TABLES: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Where,
    OrderBy,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct History {
    table: String,
    filter: Vec<String>,
    order: Vec<String>,
}

impl History {
    fn of(&mut self, field: Field) -> &mut Vec<String> {
        match field {
            Field::Where => &mut self.filter,
            Field::OrderBy => &mut self.order,
        }
    }
}

/// Puts `text` in front of `list`, which keeps the newest [`CONDITIONS`] without repeats.
fn remember(list: &mut Vec<String>, text: &str) {
    if text.is_empty() {
        return;
    }
    list.retain(|t| t != text);
    list.insert(0, text.to_owned());
    list.truncate(CONDITIONS);
}

pub(super) struct Filter {
    filter: Entity<InputState>,
    order: Entity<InputState>,
    /// The condition and the order the rows are read with.
    pub(super) applied: (String, Vec<ide_db::SortKey>),
    history: History,
    menu: Option<(Field, Point<Pixels>)>,
    /// The applied fields join the history once the database accepted them.
    fresh: bool,
}

impl Filter {
    /// `table` names the table across projects.
    pub(super) fn new(backend: &Backend, table: String, window: &mut Window, cx: &mut Context<TableView>) -> Self {
        let stored: Vec<History> = crate::session::ui_load(&backend.dirs.data, KEY).unwrap_or_default();
        let history =
            stored.into_iter().find(|h| h.table == table).unwrap_or_else(|| History { table, ..Default::default() });
        let mut field = |hint: &'static str| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(hint));
            cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.apply_filter(cx);
                }
            })
            .detach();
            input
        };
        let filter = field("id > 10 AND name LIKE 'A%'");
        let order = field("name, id DESC");
        Self { filter, order, applied: Default::default(), history, menu: None, fresh: false }
    }

    fn input(&self, field: Field) -> &Entity<InputState> {
        match field {
            Field::Where => &self.filter,
            Field::OrderBy => &self.order,
        }
    }
}

impl TableView {
    fn text_of(&self, field: Field, cx: &App) -> String {
        self.filter.input(field).read(cx).value().trim().to_owned()
    }

    /// Reads the rows again with what the two fields hold.
    pub fn apply_filter(&mut self, cx: &mut Context<Self>) {
        if self.nav.current.is_some() || self.keep_drafts(cx) {
            return;
        }
        match ide_db::assist::order_by(&self.text_of(Field::OrderBy, cx), self.source.driver) {
            Ok(sort) => {
                self.filter.applied = (self.text_of(Field::Where, cx), sort);
                self.filter.fresh = true;
                self.reload(cx);
            }
            Err(e) => self.error = Some(locale::text(&e).into()),
        }
        cx.notify();
    }

    /// The database accepted the fields: they become the newest of their histories.
    pub(super) fn remember_filter(&mut self, cx: &App) {
        if !std::mem::take(&mut self.filter.fresh) {
            return;
        }
        let texts = [Field::Where, Field::OrderBy].map(|f| (f, self.text_of(f, cx)));
        for (field, text) in &texts {
            remember(self.filter.history.of(*field), text);
        }
        if texts.iter().any(|(_, t)| !t.is_empty()) {
            self.store_history();
        }
    }

    fn store_history(&self) {
        let data = &self.backend.dirs.data;
        let mut all: Vec<History> = crate::session::ui_load(data, KEY).unwrap_or_default();
        all.retain(|h| h.table != self.filter.history.table);
        all.insert(0, self.filter.history.clone());
        all.truncate(TABLES);
        crate::session::ui_store(data, KEY, &all);
    }

    pub fn set_filter(&mut self, field: Field, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.input(field).update(cx, |i, cx| i.set_value(text.to_owned(), window, cx));
        self.apply_filter(cx);
    }

    /// Edit Filter Criteria and Edit Ordering: the field takes the focus with its text selected.
    pub(super) fn edit_field(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        if self.nav.current.is_none() && !self.nav.diagram {
            self.filter.input(field).update(cx, |i, cx| {
                i.focus(window, cx);
                let end = i.value().len();
                i.set_selected_range(0..end, cx);
            });
        }
    }

    pub(super) fn filter_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let part =
            |field: Field, label: &'static str, id: &'static str, button: &'static str, cx: &mut Context<Self>| {
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(div().flex_none().text_color(p.fg_secondary).child(label))
                    .child(
                        div()
                            .debug_selector(move || id.into())
                            .flex_1()
                            .min_w_0()
                            .font_family(theme::CODE_FONT)
                            .child(Input::new(self.filter.input(field)).small().aria_label(label)),
                    )
                    .child(grid::tool_button(button, "clock", "Show History", cx).on_click(cx.listener(
                        move |this, e: &ClickEvent, _, cx| {
                            this.filter.menu = Some((field, e.position()));
                            cx.notify();
                        },
                    )))
            };
        div()
            .debug_selector(|| "db-filter".into())
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .text_size(metrics::fs_ui())
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" {
                    this.grid.update(cx, |g, cx| g.focus(window, cx));
                    cx.stop_propagation();
                }
            }))
            .child(part(Field::Where, "WHERE", "db-where", "db-where-history", cx))
            .child(part(Field::OrderBy, "ORDER BY", "db-order", "db-order-history", cx))
            .into_any_element()
    }

    pub(super) fn history_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (field, at) = self.filter.menu?;
        let list = match field {
            Field::Where => self.filter.history.filter.clone(),
            Field::OrderBy => self.filter.history.order.clone(),
        };
        let mut rows: Vec<MenuRow> =
            list.iter().enumerate().map(|(i, t)| MenuRow::data(i, t.replace('\n', " "))).collect();
        if rows.is_empty() {
            rows.push(MenuRow::item(0, "No history").when(false));
        } else {
            rows.extend([MenuRow::Sep, MenuRow::item(list.len(), "Clear History")]);
        }
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = ctxpop::menu(
            "db-history",
            at,
            &rows,
            move |i| {
                let (view, text) = (pick.clone(), list.get(i).cloned());
                Box::new(move |_, window, cx| {
                    view.update(cx, |this, cx| {
                        this.filter.menu = None;
                        match &text {
                            Some(text) => {
                                this.set_filter(field, text, window, cx);
                                this.edit_field(field, window, cx);
                            }
                            None => {
                                this.filter.history.of(field).clear();
                                this.store_history();
                            }
                        }
                        cx.notify();
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.filter.menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_newest_conditions_come_first_without_repeats() {
        let mut list = Vec::new();
        for i in 0..25 {
            remember(&mut list, &format!("id = {i}"));
        }
        assert_eq!((list.len(), list[0].as_str()), (CONDITIONS, "id = 24"));
        remember(&mut list, "id = 10");
        remember(&mut list, "");
        assert_eq!((list.len(), list[0].as_str(), list[1].as_str()), (CONDITIONS, "id = 10", "id = 24"));
    }
}
