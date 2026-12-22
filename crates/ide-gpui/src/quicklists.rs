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
            let (action, close) = (popup.actions[id].boxed_clone(), close.clone());
            Box::new(move |_, window, cx| {
                close(window, cx);
                window.dispatch_action(action.boxed_clone(), cx);
            })
        };
        Some(crate::ctxpop::menu("quick-list-popup", at, &popup.rows, pick, close.clone(), cx).into_any_element())
    }
}
