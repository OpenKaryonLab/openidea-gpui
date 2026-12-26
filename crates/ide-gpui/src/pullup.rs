//! Pull Members Up and Push Members Down (`editor/refactor/hierarchy.ts`, `HierarchyDialog.tsx`): the language server lists
//! the members of the class at the caret and the classes they can move to, a card over the editor picks them, the server
//! checks the move and computes the edit, problems are confirmed first and the edit is applied as one change.

use crate::editor::DocView;
use crate::prompt::{Choice, Level, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_lsp::types::{
    HierarchyChoice, HierarchyMemberKind, HierarchyMembers, HierarchyRefactoring, ProblemSeverity, RefactoringProblem,
};

pub struct Dialog {
    /// Tells this dialog from the next one: a late answer is only for the dialog that asked.
    id: ide_core::RequestId,
    pub kind: HierarchyRefactoring,
    pub info: HierarchyMembers,
    pub checked: Vec<bool>,
    pub make_abstract: Vec<bool>,
    pub target: Option<usize>,
    pub error: Option<String>,
    pub busy: bool,
    /// The caret the members were asked at: it names the class.
    at: usize,
    focus: FocusHandle,
}

impl Dialog {
    pub fn new(
        kind: HierarchyRefactoring,
        info: HierarchyMembers,
        at: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let n = info.members.len();
        let checked = info.members.iter().map(|m| m.selected).collect();
        let target = (!info.targets.is_empty()).then_some(0);
        let id = ide_core::RequestId::next();
        Self { id, kind, info, checked, make_abstract: vec![false; n], target, error: None, busy: false, at, focus }
    }

    fn pull_up(&self) -> bool {
        self.kind == HierarchyRefactoring::PullUp
    }

    fn to_interface(&self) -> bool {
        self.pull_up() && self.target.and_then(|t| self.info.targets.get(t)).is_some_and(|t| t.interface)
    }

    /// A method pulled up to an interface is only declared there.
    fn forced(&self, i: usize) -> bool {
        self.to_interface() && self.info.members[i].kind == HierarchyMemberKind::Method
    }

    fn toggle(&mut self, i: usize) {
        self.checked[i] = !self.checked[i];
    }

    fn toggle_abstract(&mut self, i: usize) {
        self.make_abstract[i] ^= !self.forced(i);
    }

    /// The destination above (-1) or below (1) the chosen one.
    fn step_target(&mut self, by: isize) {
        let last = self.info.targets.len().saturating_sub(1);
        self.target = self.target.map(|t| t.saturating_add_signed(by).min(last));
    }

    pub fn choices(&self) -> Vec<HierarchyChoice> {
        (0..self.info.members.len())
            .filter(|i| self.checked[*i])
            .map(|i| HierarchyChoice {
                id: self.info.members[i].id.clone(),
                make_abstract: self.forced(i) || (self.info.members[i].abstractable && self.make_abstract[i]),
            })
            .collect()
    }

    pub fn ready(&self) -> bool {
        !self.busy && self.checked.iter().any(|c| *c) && (!self.pull_up() || self.target.is_some())
    }

    pub fn title(&self) -> &'static str {
        if self.pull_up() { "Pull Members Up" } else { "Push Members Down" }
    }
}

/// The first fatal problem: nothing can be done.
pub fn fatal(problems: &[RefactoringProblem]) -> Option<&str> {
    problems.iter().find(|p| p.severity == ProblemSeverity::Fatal).map(|p| p.message.as_str())
}

/// Problems the user confirms before the change is made.
pub fn conflicts(problems: &[RefactoringProblem]) -> Vec<String> {
    problems
        .iter()
        .filter(|p| matches!(p.severity, ProblemSeverity::Error | ProblemSeverity::Warning))
        .map(|p| p.message.clone())
        .collect()
}

/// Space on a focused checkbox of the dialog, and Enter there for the default button.
fn on_box_key(
    change: impl Fn(&mut Dialog) + 'static,
    cx: &Context<DocView>,
) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this, event: &KeyDownEvent, window, cx| {
        if event.keystroke.key == "enter" {
            cx.stop_propagation();
            this.hierarchy_submit(window, cx)
        } else if event.keystroke.key == "space"
            && let Some(d) = this.hier.as_mut()
        {
            change(d);
            cx.stop_propagation();
            cx.notify();
        }
    })
}

impl DocView {
    pub(crate) fn start_hierarchy(&mut self, kind: HierarchyRefactoring, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        let at = self.state.read(cx).cursor();
        self.ask(
            move |host, w, id, doc, pos| async move {
                ide_host::ops::lsp::lsp_hierarchy_members(&host, &w, id, doc, pos, kind).await
            },
            move |this, info, window, cx| {
                this.hier = Some(Dialog::new(kind, info, at, window, cx));
                cx.notify();
            },
            window,
            cx,
        );
    }

    fn hierarchy_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.hier.as_mut().filter(|d| d.ready()) else { return };
        d.busy = true;
        d.error = None;
        let (id, kind, at, choices) = (d.id, d.kind, d.at, d.choices());
        let target = d.target.filter(|_| d.pull_up()).and_then(|t| d.info.targets.get(t)).map(|t| t.id.clone());
        cx.notify();
        self.ask_at(
            Some(at),
            move |host, w, id, doc, pos| async move {
                Ok(ide_host::ops::lsp::lsp_hierarchy_refactor(&host, &w, id, doc, pos, kind, target, choices).await)
            },
            move |this, refactored, window, cx| {
                if !this.hierarchy_open(id) {
                    return;
                }
                let refactored = match refactored {
                    Ok(refactored) => refactored,
                    Err(e) => {
                        if let Some(d) = this.hier.as_mut() {
                            (d.busy, d.error) = (false, Some(e.message));
                        }
                        return cx.notify();
                    }
                };
                let fail = |this: &mut Self, text: String, cx: &mut Context<Self>| {
                    if let Some(d) = this.hier.as_mut() {
                        (d.busy, d.error) = (false, Some(text));
                    }
                    cx.notify();
                };
                if let Some(text) = fatal(&refactored.problems) {
                    return fail(this, text.to_owned(), cx);
                }
                let Some(edit) = refactored.edit.filter(|e| !e.files.is_empty()) else {
                    return fail(this, "Nothing to change".into(), cx);
                };
                let found = conflicts(&refactored.problems);
                if found.is_empty() {
                    return this.hierarchy_apply(id, edit, window, cx);
                }
                let (view, back) = (cx.entity(), cx.entity());
                let prompt = Prompt {
                    title: "Problems Detected".into(),
                    body: found.join("\n"),
                    input: None,
                    choices: vec![
                        Choice::new("Continue", move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                if this.hierarchy_open(id) {
                                    this.hierarchy_apply(id, edit, window, cx)
                                }
                            })
                        })
                        .primary(),
                        Choice::new("Cancel", move |_, _, cx| {
                            back.update(cx, |this, cx| {
                                if let Some(d) = this.hier.as_mut().filter(|d| d.id == id) {
                                    d.busy = false;
                                }
                                cx.notify();
                            })
                        }),
                    ],
                };
                this.ask_prompt(prompt, window, cx);
            },
            window,
            cx,
        );
    }

    fn hierarchy_open(&self, id: ide_core::RequestId) -> bool {
        self.hier.as_ref().is_some_and(|d| d.id == id)
    }

    fn hierarchy_apply(
        &mut self,
        id: ide_core::RequestId,
        edit: ide_core::WorkspaceEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ask(
            move |host, w, _, _, _| async move { Ok(ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await) },
            move |this, applied, window, cx| {
                // The edit of this file has closed the dialog already.
                if this.hier.is_some() && !this.hierarchy_open(id) {
                    return;
                }
                match applied {
                    Ok(()) => {
                        this.hier = None;
                        this.state.update(cx, |s, cx| s.focus(window, cx));
                    }
                    Err(e) => {
                        if let Some(d) = this.hier.as_mut() {
                            (d.busy, d.error) = (false, Some(e.message));
                        }
                    }
                }
                cx.notify();
            },
            window,
            cx,
        );
    }

    pub(crate) fn hierarchy_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let d = self.hier.as_ref()?;
        let p = *theme::palette(cx);
        let members = d.info.members.iter().enumerate().map(|(i, m)| {
            let (checked, forced) = (d.checked[i], d.forced(i));
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .h(px(24.))
                .child(
                    div()
                        .id(("hier-member", i))
                        .debug_selector(move || format!("hier-member-{i}"))
                        .flex_1()
                        .min_w_0()
                        .child(Checkbox::new(("hier-member-box", i)).label(m.label.clone()).checked(checked))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if let Some(d) = this.hier.as_mut() {
                                    d.toggle(i);
                                }
                                cx.notify();
                            }),
                        )
                        .on_key_down(on_box_key(move |d| d.toggle(i), cx)),
                )
                .when(m.abstractable || forced, |row| {
                    row.child(
                        div()
                            .id(("hier-abstract", i))
                            .debug_selector(move || format!("hier-abstract-{i}"))
                            .child(
                                Checkbox::new(("hier-abstract-box", i))
                                    .label("Make abstract")
                                    .checked(forced || d.make_abstract[i]),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    if let Some(d) = this.hier.as_mut() {
                                        d.toggle_abstract(i);
                                    }
                                    cx.notify();
                                }),
                            )
                            .on_key_down(on_box_key(move |d| d.toggle_abstract(i), cx)),
                    )
                })
        });
        let targets = d.pull_up().then(|| {
            div().flex().flex_col().child(div().text_color(p.fg_secondary).child("Pull members up to:")).children(
                d.info.targets.iter().enumerate().map(|(i, t)| {
                    div()
                        .id(("hier-target", i))
                        .debug_selector(move || format!("hier-target-{i}"))
                        .h(px(24.))
                        .px_2()
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .when(d.target == Some(i), |r| r.bg(p.selected))
                        .child(format!("{}{}", t.qualified_name, if t.interface { " (interface)" } else { "" }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if let Some(d) = this.hier.as_mut() {
                                    d.target = Some(i);
                                }
                                cx.notify();
                            }),
                        )
                }),
            )
        });
        let ready = d.ready();
        Some(
            div()
                .id("hier-dialog")
                .debug_selector(|| "hier-dialog".to_owned())
                .track_focus(&d.focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    let Some(d) = this.hier.as_mut().filter(|d| d.focus.is_focused(window)) else { return };
                    match event.keystroke.key.as_str() {
                        "enter" => this.hierarchy_submit(window, cx),
                        "up" => d.step_target(-1),
                        "down" => d.step_target(1),
                        _ => return,
                    }
                    cx.stop_propagation();
                    cx.notify();
                }))
                .occlude()
                .absolute()
                .top(metrics::titlebar())
                .left_0()
                .right_0()
                .mx_auto()
                .w(px(520.))
                .max_h(px(480.))
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .bg(p.island)
                .text_size(metrics::fs_ui())
                .shadow_md()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                    "{} from '{}'",
                    d.title(),
                    d.info.class_name
                )))
                .children(targets)
                .child(div().id("hier-members").flex().flex_col().overflow_y_scroll().children(members))
                .children(d.error.clone().map(|e| div().text_color(p.danger).child(e)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .gap_2()
                        .child(
                            div().debug_selector(|| "hier-ok".to_owned()).child(
                                Button::new("hier-ok")
                                    .small()
                                    .primary()
                                    .label("Refactor")
                                    .disabled(!ready)
                                    .on_click(cx.listener(|this, _, window, cx| this.hierarchy_submit(window, cx))),
                            ),
                        )
                        .child(
                            div().debug_selector(|| "hier-cancel".to_owned()).child(
                                Button::new("hier-cancel")
                                    .small()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, window, cx| this.close_card(window, cx))),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }
}
