//! Inline watches at a stop: evaluated in the selected frame when they belong to its file, shown after the line's inline
//! values and above the watches in Variables.

use super::{DbgMenu, Debugger, Node};
use crate::breakpoints::InlineWatch;
use crate::dbgdata;
use crate::prompt::{Choice, Prompt};
use gpui_kit::component::input::RopeExt as _;
use gpui_kit::*;
use ide_core::DebugSessionId;
use ide_host::ops;
use std::collections::HashMap;
use std::path::PathBuf;

/// The values at one stop and frame, by expression; `None` while it is evaluated.
#[derive(Default)]
pub(super) struct Values {
    at: Option<(DebugSessionId, u64)>,
    of: HashMap<String, Option<String>>,
}

impl Debugger {
    /// The inline watches of the selected frame's file with their values, none while the program runs.
    pub fn inline_rows(&self, cx: &App) -> Vec<(InlineWatch, String)> {
        let Some((path, _)) = self.location() else { return Vec::new() };
        let watches = self.breakpoints.read(cx).inline_watches().iter().filter(|w| w.path == path);
        let at = self.current().map(|s| (s.id, s.epoch));
        let of = |w: &InlineWatch| self.inline.of.get(&w.expression).filter(|_| self.inline.at == at);
        let value = |w: &InlineWatch| of(w).cloned().flatten().unwrap_or_default();
        watches.map(|w| (w.clone(), value(w))).collect()
    }

    /// Adds the evaluated watches to the `values` shown at the line ends of the frame's file.
    pub(super) fn with_inline_watches(&self, mut values: Vec<(u32, String)>, cx: &App) -> Vec<(u32, String)> {
        for (watch, value) in self.inline_rows(cx) {
            if !matches!(self.inline.of.get(&watch.expression), Some(Some(_))) {
                continue;
            }
            let text = dbgdata::inline_watch(&watch.expression, &value);
            match values.iter_mut().find(|(line, _)| *line == watch.line) {
                Some((_, shown)) => shown.push_str(&text),
                None => values.push((watch.line, text)),
            }
        }
        values
    }

    /// Evaluates the watches of the frame's file: all of them after a stop, another frame or Set Value (`again`), else
    /// only the ones that have no value yet, as an expression can have side effects.
    pub(super) fn evaluate_inline(&mut self, again: bool, cx: &mut Context<Self>) {
        let at = self.current().filter(|s| !s.running).map(|s| (s.id, s.epoch));
        if again || at != self.inline.at {
            self.inline = Values { at, ..Values::default() };
        }
        let (Some((id, _)), Some(frame)) = (at, self.frame_id()) else { return self.sync_values(cx) };
        let mut asked: Vec<String> = self.inline_rows(cx).into_iter().map(|(w, _)| w.expression).collect();
        asked.retain(|e| !self.inline.of.contains_key(e) && self.inline.of.insert(e.clone(), None).is_none());
        self.sync_values(cx);
        if asked.is_empty() {
            return;
        }
        let context = self.eval_context(id);
        for expression in asked {
            let (request, context) = (expression.clone(), context.clone());
            let task = self.backend.call_trusted(cx, move |host, _| async move {
                ops::debug::debug_evaluate_in(&host, id, Some(frame), request, context).await
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    if this.inline.at != at {
                        return;
                    }
                    let value = match result {
                        Ok(v) => this.current().map_or_else(String::new, |s| s.labelled(&Node::from(v))),
                        Err(e) => e.message,
                    };
                    this.inline.of.insert(expression, Some(value));
                    this.sync_values(cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// Add as Inline Watch: on the line the selected frame stands at.
    pub(super) fn add_inline_at_stop(&mut self, expression: &str, cx: &mut Context<Self>) {
        if let Some((path, line)) = self.location() {
            self.breakpoints.update(cx, |b, cx| b.add_inline_watch(&path, line, expression, cx));
        }
    }

    pub fn remove_inline(&mut self, watch: &InlineWatch, cx: &mut Context<Self>) {
        self.breakpoints.update(cx, |b, cx| b.remove_inline_watch(watch, cx));
    }

    /// The selection, or the word at the caret, with the file and the line it ends on.
    fn inline_seed(&self, cx: &App) -> Option<(PathBuf, u32, String)> {
        let view = self.workspace.as_ref()?.read_with(cx, |w, cx| w.active_editor(cx)).ok().flatten()?;
        let view = view.read(cx);
        let state = view.state.read(cx);
        let (text, range) = (state.text(), state.selected_range());
        let selected = text.slice(range.clone()).to_string();
        // A line selected with its line break ends on the next one.
        let end = range.start + selected.trim_end().len();
        let word = || {
            let at = [Some(end), end.checked_sub(1)].into_iter().flatten();
            at.filter_map(|at| text.word_range(at)).find(|r| !r.is_empty()).map(|r| text.slice(r).to_string())
        };
        let expression = if range.is_empty() { word().unwrap_or_default() } else { selected.trim().to_owned() };
        Some((view.path.clone(), text.offset_to_point(end).row as u32, expression))
    }
}

/// Add Inline Watch on the active editor's line; asks for the expression when there is none at the caret.
pub(super) fn add(debugger: Entity<Debugger>, window: &mut Window, cx: &mut App) {
    let Some((path, line, expression)) = debugger.read(cx).inline_seed(cx) else { return };
    let breakpoints = debugger.read(cx).breakpoints.clone();
    if !expression.is_empty() {
        return breakpoints.update(cx, |b, cx| b.add_inline_watch(&path, line, &expression, cx));
    }
    ask(&debugger, "Add Inline Watch", String::new(), window, cx, move |text, cx| {
        breakpoints.update(cx, |b, cx| b.add_inline_watch(&path, line, &text, cx));
    });
}

pub(super) fn edit(debugger: &Entity<Debugger>, menu: Option<DbgMenu>, window: &mut Window, cx: &mut App) {
    let Some(DbgMenu::Inline(watch)) = menu else { return };
    let breakpoints = debugger.read(cx).breakpoints.clone();
    ask(debugger, "Edit Inline Watch", watch.expression.clone(), window, cx, move |text, cx| {
        breakpoints.update(cx, |b, cx| b.edit_inline_watch(&watch, &text, cx));
    });
}

fn ask(
    debugger: &Entity<Debugger>,
    title: &'static str,
    initial: String,
    window: &mut Window,
    cx: &mut App,
    done: impl Fn(String, &mut App) + 'static,
) {
    let Some(workspace) = debugger.read(cx).workspace.as_ref().and_then(|w| w.upgrade()) else { return };
    let overlay = workspace.read(cx).overlay().clone();
    let prompt = Prompt {
        title: title.into(),
        body: "Expression:".into(),
        input: Some(initial),
        choices: vec![
            Choice::new("OK", move |value, _, cx| done(value.unwrap_or_default(), cx)).primary(),
            Choice::cancel(),
        ],
    };
    overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
}
