//! Refactor › Move (F6) in a Python file: a card over the editor picks the module's top-level functions, classes and
//! variables and the file they go to, the host (`python_move`) computes the edit for the whole project. Its warnings are
//! confirmed first; Preview lists the changed lines.

use crate::editor::DocView;
use crate::javadlg::{Next, Preview, card_shell, next, preview_files, preview_list};
use crate::prompt::{Choice, Level, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, RopeExt as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use ide_core::{IdeResult, WorkspaceEdit};
use ide_host::ops::lsp;
use serde::Deserialize;

const KIND: &str = "python";

/// A name the module defines at its top level, as the host lists it.
#[derive(Clone, Debug, Deserialize)]
pub struct Movable {
    pub name: String,
    pub kind: String,
    /// The caret is in it.
    pub selected: bool,
}

pub struct MoveCard {
    /// The source file, relative to the project.
    pub file: String,
    /// The folder a typed destination is relative to.
    root: String,
    /// The elements are the requests of an `.http` file.
    requests: bool,
    pub symbols: Vec<Movable>,
    pub target: Entity<InputState>,
    pub preview: Option<Preview>,
    pub error: Option<String>,
    pub busy: bool,
    focus: FocusHandle,
    _enter: Subscription,
}

/// Why the move cannot be submitted yet.
pub fn problem(source: &str, target: &str, chosen: usize) -> Option<&'static str> {
    if chosen == 0 {
        Some("Select the elements to move")
    } else if !target.ends_with(".py") {
        Some("The destination must be a .py file")
    } else if target == source {
        Some("The destination is the file itself")
    } else {
        None
    }
}

impl MoveCard {
    fn chosen(&self) -> Vec<String> {
        self.symbols.iter().filter(|s| s.selected).map(|s| s.name.clone()).collect()
    }

    fn target(&self, cx: &App) -> String {
        self.target.read(cx).value().trim().to_owned()
    }

    fn problem(&self, cx: &App) -> Option<&'static str> {
        if self.requests {
            return crate::httpmove::problem(&self.root, &self.file, &self.target(cx), self.chosen().len());
        }
        problem(&self.file, &self.target(cx), self.chosen().len())
    }
}

impl DocView {
    pub(crate) fn start_python_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        self.ask(
            |host, w, id, doc, pos| async move {
                let args = serde_json::json!({ "line": pos.line }).to_string();
                let found = lsp::lsp_java_move_destinations(&host, &w, id, doc, KIND.into(), args).await?;
                Ok(found.iter().filter_map(|json| serde_json::from_str(json).ok()).collect::<Vec<Movable>>())
            },
            |this, symbols, window, cx| {
                if symbols.is_empty() {
                    return this.say(Level::Info, "The file has no top-level elements to move".into(), cx);
                }
                this.show_move_card(symbols, false, window, cx)
            },
            window,
            cx,
        );
    }

    pub(crate) fn start_request_move(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        self.ask(
            |host, w, _, doc, _| async move { crate::httpmove::list(&host, &w, doc).await },
            |this, blocks, window, cx| {
                if blocks.is_empty() {
                    return this.say(Level::Info, crate::locale::text("The file has no requests").to_string(), cx);
                }
                let rows = {
                    let s = this.state.read(cx);
                    let range = s.selected_range();
                    let (from, to) = (s.text().offset_to_point(range.start), s.text().offset_to_point(range.end));
                    // Whole selected lines end at the start of the next one.
                    from.row..=(to.row - usize::from(to.row > from.row && to.column == 0))
                };
                let requests = blocks.iter().map(|b| Movable {
                    name: b.written.clone(),
                    kind: "request".into(),
                    selected: b.touches(&rows),
                });
                this.show_move_card(requests.collect(), true, window, cx)
            },
            window,
            cx,
        );
    }

    fn show_move_card(&mut self, symbols: Vec<Movable>, requests: bool, window: &mut Window, cx: &mut Context<Self>) {
        let inside = self.root.as_deref().and_then(|root| self.path.strip_prefix(root).ok()).unwrap_or(&self.path);
        let file = inside.to_string_lossy().replace('\\', "/");
        let target = cx.new(|cx| InputState::new(window, cx).default_value(file.clone()));
        let enter = cx.subscribe_in(&target, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => this.move_submit(false, None, window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        });
        target.update(cx, |s, cx| s.focus(window, cx));
        let root = self.root.as_deref().map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default();
        self.moving = Some(MoveCard {
            file,
            root,
            requests,
            symbols,
            target,
            preview: None,
            error: None,
            busy: false,
            focus: cx.focus_handle(),
            _enter: enter,
        });
        cx.notify();
    }

    /// Closes the card, cancelling a move still being checked, and gives the keyboard back to the editor.
    pub(crate) fn close_move_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.moving.as_ref().is_none_or(|c| c.busy && c.preview.is_some()) {
            return;
        }
        self.moving = None;
        if let Some(provider) = &self.provider {
            provider.cancel_action();
        }
        self.state.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    fn move_failed(&mut self, text: Option<String>, cx: &mut Context<Self>) {
        if let Some(c) = self.moving.as_mut() {
            (c.busy, c.error, c.preview) = (false, text, None);
        }
        cx.notify();
    }

    fn move_submit(&mut self, preview: bool, token: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.moving.as_ref().filter(|c| !c.busy && c.problem(cx).is_none()) else { return };
        let (names, file, target, requests) = (card.chosen(), card.file.clone(), card.target(cx), card.requests);
        let places = card.symbols.iter().enumerate().filter(|(_, s)| s.selected).map(|(i, _)| i).collect();
        if let Some(card) = self.moving.as_mut() {
            (card.busy, card.error) = (true, None);
        }
        if requests {
            self.ask(
                move |host, w, _, doc, _| async move {
                    Ok(crate::httpmove::submit(&host, &w, doc, file, places, target, token).await)
                },
                move |this, answer, window, cx| this.move_answer(answer, preview, window, cx),
                window,
                cx,
            );
            return cx.notify();
        }
        let args = serde_json::json!({ "names": names, "file": target }).to_string();
        self.ask(
            move |host, w, id, doc, _| async move {
                Ok(lsp::lsp_java_move(&host, &w, id, doc, KIND.into(), args, token).await.map(next))
            },
            move |this, answer, window, cx| this.move_answer(answer, preview, window, cx),
            window,
            cx,
        );
        cx.notify();
    }

    fn move_answer(&mut self, answer: IdeResult<Next>, preview: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.moving.is_none() {
            return;
        }
        let answer = match answer {
            Ok(answer) => answer,
            Err(e) => return self.move_failed(Some(e.message), cx),
        };
        match answer {
            Next::Fail(text) => self.move_failed(Some(text), cx),
            Next::Apply(edit) if preview => self.move_preview(edit, window, cx),
            Next::Apply(edit) => self.move_apply(edit, window, cx),
            Next::Confirm(found, token) => {
                let (view, back) = (cx.entity(), cx.entity());
                let prompt = Prompt {
                    title: "Problems Detected".into(),
                    body: found.join("\n"),
                    input: None,
                    choices: vec![
                        Choice::new("Continue", move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                this.move_failed(None, cx);
                                this.move_submit(preview, Some(token), window, cx)
                            })
                        })
                        .primary(),
                        Choice::new("Cancel", move |_, _, cx| back.update(cx, |this, cx| this.move_failed(None, cx))),
                    ],
                };
                self.ask_prompt(prompt, window, cx);
            }
        }
    }

    fn move_preview(&mut self, edit: WorkspaceEdit, window: &mut Window, cx: &mut Context<Self>) {
        let shown = edit.clone();
        self.ask(
            move |host, w, _, _, _| async move { Ok(preview_files(&host, &w, &shown).await) },
            move |this, listed, window, cx| match listed {
                Ok((files, more)) => {
                    if let Some(card) = this.moving.as_mut() {
                        card.busy = false;
                        card.preview = Some(Preview { edit, files, notes: Vec::new(), more });
                        window.focus(&card.focus, cx);
                    }
                    cx.notify();
                }
                Err(e) => this.move_failed(Some(e.message), cx),
            },
            window,
            cx,
        );
    }

    fn move_apply(&mut self, edit: WorkspaceEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(
            move |host, w, _, _, _| async move { Ok(lsp::apply_workspace_edit(&host, &w, edit).await) },
            |this, applied, window, cx| match applied {
                Ok(()) => {
                    this.moving = None;
                    this.state.update(cx, |s, cx| s.focus(window, cx));
                    cx.notify();
                }
                Err(e) => this.move_failed(Some(e.message), cx),
            },
            window,
            cx,
        );
    }

    fn preview_move_apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.moving.as_mut().filter(|c| !c.busy) else { return };
        let Some(edit) = card.preview.as_ref().map(|v| v.edit.clone()) else { return };
        card.busy = true;
        self.move_apply(edit, window, cx);
        cx.notify();
    }

    pub(crate) fn move_card_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.moving.as_ref()?;
        let p = *theme::palette(cx);
        let button = |id: &'static str, button: Button| div().debug_selector(move || id.to_owned()).child(button);
        let cancel = button(
            "move-cancel",
            Button::new("move-cancel")
                .small()
                .label("Cancel")
                .disabled(c.busy && c.preview.is_some())
                .on_click(cx.listener(|this, _, window, cx| this.close_move_card(window, cx))),
        );
        let title = div().font_weight(FontWeight::SEMIBOLD).child("Move");
        let row = || div().flex().flex_row().items_center().justify_end().gap_2();
        if let Some(v) = &c.preview {
            let apply = button(
                "move-apply",
                Button::new("move-apply")
                    .small()
                    .primary()
                    .label("Refactor")
                    .disabled(c.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.preview_move_apply(window, cx))),
            );
            let back = button(
                "move-back",
                Button::new("move-back").small().label("Back").disabled(c.busy).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.move_failed(None, cx);
                        if let Some(c) = &this.moving {
                            c.target.clone().update(cx, |s, cx| s.focus(window, cx));
                        }
                    },
                )),
            );
            return Some(
                card_shell("move-card", &p)
                    .track_focus(&c.focus)
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        let own = this.moving.as_ref().is_some_and(|c| c.focus.is_focused(window));
                        if own && event.keystroke.key == "enter" {
                            this.preview_move_apply(window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(title)
                    .children(preview_list(v, &p))
                    .child(row().child(apply).child(back).child(cancel))
                    .into_any_element(),
            );
        }
        let chosen = c.chosen().len();
        let all = chosen == c.symbols.len();
        let rows = c.symbols.iter().enumerate().map(|(i, s)| {
            let icon = match s.kind.as_str() {
                "class" => "symbol-class",
                "function" => "symbol-function",
                "request" => "file-http",
                _ => "symbol-variable",
            };
            div().debug_selector(move || format!("move-element-{i}")).child(
                Checkbox::new(("move-element", i))
                    .checked(s.selected)
                    .accessibility_label(s.name.clone())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(crate::icons::icon(icon, metrics::ICON, cx))
                            .child(s.name.clone()),
                    )
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        if let Some(s) = this.moving.as_mut().and_then(|c| c.symbols.get_mut(i)) {
                            s.selected = *on;
                        }
                        cx.notify();
                    })),
            )
        });
        let problem = c.problem(cx);
        let ready = !c.busy && problem.is_none();
        // Before the destination is edited the card asks for nothing.
        let hint = problem.filter(|_| c.target(cx) != c.file).map(str::to_owned);
        let error = c.error.clone().or(hint).map(|e| div().debug_selector(|| "move-error".into()).child(e));
        let field = |label: &'static str| div().w(px(70.)).flex_none().text_color(p.fg_secondary).child(label);
        let refactor = button(
            "move-ok",
            Button::new("move-ok")
                .small()
                .primary()
                .label("Refactor")
                .disabled(!ready)
                .on_click(cx.listener(|this, _, window, cx| this.move_submit(false, None, window, cx))),
        );
        let preview = button(
            "move-preview",
            Button::new("move-preview")
                .small()
                .label("Preview")
                .disabled(!ready)
                .on_click(cx.listener(|this, _, window, cx| this.move_submit(true, None, window, cx))),
        );
        Some(
            card_shell("move-card", &p)
                .child(title)
                .child(row().child(field("From file:")).child(div().flex_1().truncate().child(c.file.clone())))
                .child(row().child(field("To file:")).child(div().flex_1().child(Input::new(&c.target))))
                .child(
                    div().debug_selector(|| "move-all".into()).child(
                        Checkbox::new("move-all")
                            .label(if c.requests { "Requests to Move" } else { "Elements to Move" })
                            .checked(all)
                            .indeterminate(chosen > 0 && !all)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                for s in this.moving.iter_mut().flat_map(|c| &mut c.symbols) {
                                    s.selected = *on;
                                }
                                cx.notify();
                            })),
                    ),
                )
                .child(
                    div()
                        .id("move-elements")
                        .flex()
                        .flex_col()
                        .gap_1()
                        .pl_2()
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .children(rows),
                )
                .children(error.map(|e| e.text_color(p.danger)))
                .child(
                    row()
                        .children(
                            c.busy.then(|| {
                                div().flex_1().text_color(p.fg_secondary).child("Checking for conflicts\u{2026}")
                            }),
                        )
                        .child(refactor)
                        .child(preview)
                        .child(cancel),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::problem;
    use core::prelude::v1::test;

    #[test]
    fn a_move_needs_elements_and_another_python_file() {
        assert_eq!(problem("a.py", "b.py", 0), Some("Select the elements to move"));
        assert_eq!(problem("a.py", "b.txt", 1), Some("The destination must be a .py file"));
        assert_eq!(problem("a.py", "a.py", 1), Some("The destination is the file itself"));
        assert_eq!(problem("a.py", "pkg/b.py", 1), None);
    }
}
