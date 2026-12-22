//! Go to Turn (`TurnRail.tsx`): the messages sent in the conversation as a list with a filter; picking one scrolls to it.

use super::{AgentPanel, AgentPanelEvent};
use gpui_kit::*;
use ide_agent::AgentEntry;

/// The entries that start a turn, with the first line of what was asked.
pub fn turns(entries: &[AgentEntry]) -> Vec<(usize, String)> {
    entries
        .iter()
        .enumerate()
        .filter_map(|(i, entry)| match entry {
            AgentEntry::User { text, attachments, recovery: None, .. } => {
                let line = text.lines().map(str::trim).find(|l| !l.is_empty());
                Some((i, line.map_or_else(|| attachments.join(", "), str::to_owned)))
            }
            _ => None,
        })
        .collect()
}

impl AgentPanel {
    fn turns(&self) -> Vec<(usize, String)> {
        self.selected.as_ref().and_then(|id| self.entries.get(id)).map(|e| turns(e)).unwrap_or_default()
    }

    /// Offers the conversation's turns to go to.
    pub fn pick_turn(&mut self, cx: &mut Context<Self>) {
        let (Some(task), turns) = (self.selected.clone(), self.turns()) else { return };
        if !turns.is_empty() {
            cx.emit(AgentPanelEvent::PickTurn { panel: cx.weak_entity(), task, turns });
        }
    }

    /// Scrolls entry `index` of `task` to the top of the conversation, unless another one is shown by now.
    pub fn show_turn(&mut self, task: &str, index: usize, cx: &mut Context<Self>) {
        if self.selected.as_deref() != Some(task) || self.entries.get(task).is_none_or(|e| index >= e.len()) {
            return;
        }
        self.sync_rows(cx);
        self.scroller.update(cx, |s, cx| {
            s.scroll_to_item(index, cx);
        });
        cx.notify();
    }

    pub(super) fn turns_button(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        (self.turns().len() > 1).then(|| {
            super::icon_button("agent-turns", "toolwindow-structure", "Go to Turn\u{2026}", cx)
                .on_click(cx.listener(|this, _, _, cx| this.pick_turn(cx)))
        })
    }
}
