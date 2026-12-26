//! Inline watches: expressions shown with their values at the end of an editor line. They are kept with the breakpoints,
//! as they follow their lines through edits the same way.

use super::{Breakpoints, RowEdit, carried_rows, save_list, shift_by};
use gpui_kit::{Context, EventEmitter};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InlineWatch {
    pub path: PathBuf,
    /// 0-based.
    pub line: u32,
    pub expression: String,
}

/// The inline watches, or their lines, changed.
pub struct InlineChanged;

impl EventEmitter<InlineChanged> for Breakpoints {}

impl Breakpoints {
    pub fn inline_watches(&self) -> &[InlineWatch] {
        &self.inline
    }

    pub fn add_inline_watch(&mut self, path: &Path, line: u32, expression: &str, cx: &mut Context<Self>) {
        let watch = InlineWatch { path: path.to_owned(), line, expression: expression.trim().to_owned() };
        if !watch.expression.is_empty() && !self.inline.contains(&watch) {
            self.inline.push(watch);
            self.inline_changed(cx);
        }
    }

    pub fn edit_inline_watch(&mut self, watch: &InlineWatch, expression: &str, cx: &mut Context<Self>) {
        let expression = expression.trim();
        if let Some(watch) = self.inline.iter_mut().find(|w| *w == watch).filter(|_| !expression.is_empty()) {
            watch.expression = expression.to_owned();
            self.inline_changed(cx);
        }
    }

    pub fn remove_inline_watch(&mut self, watch: &InlineWatch, cx: &mut Context<Self>) {
        self.inline.retain(|w| w != watch);
        self.inline_changed(cx);
    }

    /// Unlike breakpoints, several watches can share a line, and one whose line goes away stays where the edit was.
    pub(super) fn shift_inline(&mut self, path: &Path, edit: RowEdit, cx: &mut Context<Self>) {
        self.move_inline(path, cx, |line| {
            let mut line = vec![line];
            shift_by(&mut line, edit, |line| line);
            line.first().copied().unwrap_or(edit.start.0 as u32)
        });
    }

    pub(super) fn replace_inline(&mut self, path: &Path, old: &str, new: &str, cx: &mut Context<Self>) {
        if old == new || !self.inline.iter().any(|w| w.path == path) {
            return;
        }
        let rows = carried_rows(old, new);
        let last = new.split('\n').count().saturating_sub(1) as u32;
        self.move_inline(path, cx, |line| rows.get(line as usize).copied().flatten().unwrap_or(line.min(last)));
    }

    fn move_inline(&mut self, path: &Path, cx: &mut Context<Self>, to: impl Fn(u32) -> u32) {
        let mut moved = false;
        for watch in self.inline.iter_mut().filter(|w| w.path == path) {
            let line = to(watch.line);
            moved |= line != watch.line;
            watch.line = line;
        }
        if moved {
            self.inline_changed(cx);
        }
    }

    fn inline_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(root) = &self.root
            && let Err(e) = save_list(&self.inline_store, root, &self.inline)
        {
            tracing::warn!("inline watches not saved: {e}");
        }
        cx.emit(InlineChanged);
        cx.notify();
    }
}
