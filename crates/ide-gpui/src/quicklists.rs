//! Quick Lists: popups of actions the user put together in Settings › Appearance & Behavior › Quick Lists. Each is an
//! action of its own, for Settings › Keymap and Search Everywhere.

use crate::ctxpop::Row;
use crate::keymap::keymap_actions;
use crate::workspace::Workspace;
use gpui_kit::*;
use ide_core::settings::QuickList;

/// The id of a quick list's action in the keymap: this and the list's own id.
pub const PREFIX: &str = "quickList.";
/// An entry that separates groups of actions.
pub const SEPARATOR: &str = "-";

#[derive(Clone, Debug, PartialEq, Action, serde::Serialize, serde::Deserialize)]
#[action(namespace = quicklists, no_json)]
pub struct ShowQuickList {
    pub id: String,
}

pub fn lists(cx: &App) -> Vec<QuickList> {
    crate::backend::Backend::settings(cx).map(|s| s.quick_lists).unwrap_or_default()
}

/// The id of a new list, unlike those of `lists`.
pub fn new_id(lists: &[QuickList]) -> String {
    (1..).map(|n| format!("list-{n}")).find(|id| lists.iter().all(|l| l.id != *id)).unwrap_or_default()
}

/// `rows` with separators only between actions; a list without any says so.
fn tidy(rows: Vec<Row>) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    for row in rows {
        if !matches!(row, Row::Sep) || out.last().is_some_and(|r| !matches!(r, Row::Sep)) {
            out.push(row);
        }
    }
    if matches!(out.last(), Some(Row::Sep)) {
        out.pop();
    }
    if out.is_empty() {
        out.push(Row::item(0, "No actions in this list").when(false));
    }
    out
}

/// The popup on screen.
pub struct Popup {
    rows: Vec<Row>,
    /// The action of each row that has one, by the row's id.
    actions: Vec<Box<dyn Action>>,
}

const WIDTH: f32 = 280.;

impl Workspace {
    /// Shows the list in the middle of the window. The focus stays where it was, so an action that cannot run there is
    /// dimmed and the picked one runs there.
    pub fn show_quick_list(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(list) = lists(cx).into_iter().find(|l| l.id == id) else { return };
        let ws = cx.weak_entity();
        // Which actions can run is not readable while one is dispatched.
        window.defer(cx, move |window, cx| {
            let known = keymap_actions();
            let mut popup = Popup { rows: Vec::new(), actions: Vec::new() };
            for name in &list.actions {
                if name == SEPARATOR {
                    popup.rows.push(Row::Sep);
                    continue;
                }
                let Some(entry) = known.iter().find(|a| a.id == name) else { continue };
                let can_run = window.is_action_available(entry.action.as_ref(), cx);
                let row = Row::item(popup.actions.len(), entry.label).when(can_run);
                popup.rows.push(match crate::ctxmenu::shortcut(window, entry.action.as_ref(), None) {
                    Some(keys) => row.hint(&keys),
                    None => row,
                });
                popup.actions.push(entry.action.boxed_clone());
            }
            popup.rows = tidy(std::mem::take(&mut popup.rows));
            ws.update(cx, |w, cx| {
                w.quick_list = Some(popup);
                cx.notify();
            })
            .ok();
        });
    }

    pub(crate) fn quick_list_popup(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let popup = self.quick_list.as_ref()?;
        let size = window.viewport_size();
        let at = point((size.width - px(WIDTH)) / 2., size.height / 4.);
        let ws = cx.weak_entity();
        let close = {
            let ws = ws.clone();
            move |_: &mut Window, cx: &mut App| {
                ws.update(cx, |w, cx| {
                    w.quick_list = None;
                    cx.notify();
                })
                .ok();
            }
        };
        let pick = |id: usize| -> crate::ctxpop::Pick {
            let (action, close) = (popup.actions.get(id).map(|a| a.boxed_clone()), close.clone());
            Box::new(move |_, window, cx| {
                close(window, cx);
                if let Some(action) = &action {
                    window.dispatch_action(action.boxed_clone(), cx);
                }
            })
        };
        Some(crate::ctxpop::menu("quick-list-popup", at, &popup.rows, pick, close.clone(), cx).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn separators_stand_only_between_actions() {
        let shape = |rows| {
            let mark = |r: &Row| match r {
                Row::Sep => '-',
                Row::Item { enabled: true, .. } => 'a',
                _ => '0',
            };
            tidy(rows).iter().map(mark).collect::<String>()
        };
        let item = |id| Row::item(id, "x");
        assert_eq!(shape(vec![Row::Sep, item(0), Row::Sep, Row::Sep, item(1), Row::Sep]), "a-a");
        assert_eq!(shape(vec![Row::Sep]), "0", "an empty list says so");
    }

    #[core::prelude::v1::test]
    fn a_new_list_gets_an_id_of_its_own() {
        let list = |id: &str| QuickList { id: id.into(), ..Default::default() };
        assert_eq!(new_id(&[]), "list-1");
        assert_eq!(new_id(&[list("list-1"), list("list-3")]), "list-2");
    }
}
