//! The Surround With popup (web `editor.ts` `surroundWith`, chooser `popup/Chooser.tsx`): the rows of
//! `templates::surround_entries` at the caret, picked by the mouse or the menu's keys.

use crate::ctxpop::{self, Row};
use crate::editor::DocView;
use crate::templates::Entry;
use gpui_kit::*;
use std::ops::Range;

pub struct Surround {
    pub at: Point<Pixels>,
    pub entries: Vec<Entry>,
    pub range: Range<usize>,
    pub selection: String,
    pub indent: String,
    /// The expansions of the "Expressions" chooser, one per entry; empty for Surround With.
    pub postfix: Vec<crate::templates::Row>,
    /// The document revision the entries were made for; a pick after an edit does nothing.
    pub rev: Option<u64>,
}

pub fn view(popup: &Surround, me: &Entity<DocView>, cx: &App) -> AnyElement {
    let rows: Vec<Row> = popup
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let label = match e.mnemonic {
                Some((m, _)) => format!("{m}  {}", e.label),
                None => format!("   {}", e.label),
            };
            let row = Row::item(i, label);
            if e.description.is_empty() { row } else { row.hint(&e.description) }
        })
        .collect();
    let (pick, close) = (me.clone(), me.clone());
    ctxpop::menu(
        "surround-menu",
        popup.at,
        &rows,
        move |id| {
            let view = pick.clone();
            Box::new(move |_, window, cx| {
                view.update(cx, |v, cx| v.surround_pick(id, window, cx));
            })
        },
        move |_, cx| {
            close.update(cx, |v, cx| {
                v.surround = None;
                cx.notify()
            })
        },
        cx,
    )
    .into_any_element()
}
