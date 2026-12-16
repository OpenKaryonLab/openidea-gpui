//! Change Signature and Extract Interface for Java and Kotlin, Extract Superclass for Kotlin (`ChangeSignatureDialog.tsx`, `ExtractInterfaceDialog.tsx`):
//! the host reads the method or class at the caret, a card over the editor edits what the web dialog edits, the host checks
//! the change and computes the edit, problems are confirmed first (`confirmation` token) and the edit is applied as one
//! change. Introduce Parameter and Introduce Property for Kotlin use a card of the same kind.

use crate::editor::DocView;
use crate::prompt::{Choice, Level, Prompt};
use crate::pullup::{conflicts, fatal};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::Range as PosRange;
use ide_lsp::types::{
    ExtractInterfaceInfo, KotlinIntroduceInfo, MethodSignature, ServerRefactored, SignatureParameter,
};

pub struct ParamRow {
    pub kind: Entity<InputState>,
    pub name: Entity<InputState>,
    pub default: Entity<InputState>,
    pub original: i32,
    pub up: FocusHandle,
    pub down: FocusHandle,
}

pub struct SignatureCard {
    pub info: MethodSignature,
    pub name: Entity<InputState>,
    pub returns: Entity<InputState>,
    pub params: Vec<ParamRow>,
    pub delegate: bool,
    /// A Kotlin function: the default column holds the declaration's default values, and there is no delegate.
    pub kotlin: bool,
    pub error: Option<String>,
    pub busy: bool,
    at: usize,
}

/// Introduce Parameter (`property` false) or Introduce Property for the selected Kotlin expression.
pub struct IntroduceCard {
    pub info: KotlinIntroduceInfo,
    pub property: bool,
    pub name: Entity<InputState>,
    pub kind: Entity<InputState>,
    pub error: Option<String>,
    pub busy: bool,
    range: PosRange,
}

/// Extract Interface, or Extract Superclass (Kotlin) when `superclass` is set: the members move to the new class.
pub struct InterfaceCard {
    pub info: ExtractInterfaceInfo,
    pub superclass: bool,
    pub name: Entity<InputState>,
    pub package: usize,
    pub checked: Vec<bool>,
    pub error: Option<String>,
    pub busy: bool,
    at: usize,
}

fn input(text: &str, window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx).default_value(text.to_owned()))
}

// Java sends a serialized destination object. Keep it intact for java/getRefactorEdit.
fn package_label(pkg: &str) -> String {
    let value = serde_json::from_str::<serde_json::Value>(pkg).unwrap_or_else(|_| pkg.into());
    ["displayName", "name"]
        .into_iter()
        .filter_map(|key| value.get(key)?.as_str())
        .chain(value.as_str())
        .find(|name| !name.trim().is_empty())
        .unwrap_or("(default package)")
        .to_owned()
}

fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

impl SignatureCard {
    pub fn new(info: MethodSignature, at: usize, window: &mut Window, cx: &mut App) -> Self {
        let params = info
            .parameters
            .iter()
            .map(|p| ParamRow {
                kind: input(&p.type_name, window, cx),
                name: input(&p.name, window, cx),
                default: input(&p.default_value, window, cx),
                original: p.original_index,
                up: cx.focus_handle(),
                down: cx.focus_handle(),
            })
            .collect();
        let name = input(&info.method_name, window, cx);
        name.update(cx, |s, cx| s.focus(window, cx));
        Self {
            name,
            returns: input(&info.return_type, window, cx),
            params,
            kotlin: info.method_identifier == "kotlin",
            info,
            delegate: false,
            error: None,
            busy: false,
            at,
        }
    }

    /// The signature as edited, or why it cannot be sent.
    pub fn signature(&self, cx: &App) -> Result<MethodSignature, String> {
        let text = |e: &Entity<InputState>| e.read(cx).value().trim().to_owned();
        let (name, returns) = (text(&self.name), text(&self.returns));
        if !is_name(&name) {
            return Err("Method name is not a valid identifier".into());
        }
        if returns.is_empty() {
            return Err("Return type is not specified".into());
        }
        let mut seen = std::collections::HashSet::new();
        let mut parameters = Vec::new();
        for p in &self.params {
            let (kind, pname, default) = (text(&p.kind), text(&p.name), text(&p.default));
            if kind.is_empty() {
                return Err("Parameter type is not specified".into());
            }
            if !is_name(&pname) {
                return Err("Parameter name is not a valid identifier".into());
            }
            if !seen.insert(pname.clone()) {
                return Err("Duplicate parameter name".into());
            }
            if p.original < 0 && default.is_empty() {
                return Err("Default value is not specified for a new parameter".into());
            }
            if self.kotlin && !balanced(&default) {
                return Err(format!("The default value of {pname} is not a complete expression"));
            }
            parameters.push(SignatureParameter {
                type_name: kind,
                name: pname,
                default_value: default,
                original_index: p.original,
            });
        }
        Ok(MethodSignature { method_name: name, return_type: returns, parameters, ..self.info.clone() })
    }

    /// The declaration as it will read: `fun total(qty: Int = 1): Int` in Kotlin, `int total(int qty)` in Java.
    pub fn preview(&self, cx: &App) -> String {
        let text = |e: &Entity<InputState>| e.read(cx).value().trim().to_owned();
        let params: Vec<String> = self
            .params
            .iter()
            .map(|p| {
                let (kind, name, default) = (text(&p.kind), text(&p.name), text(&p.default));
                match (self.kotlin, default.is_empty()) {
                    (true, true) => format!("{name}: {kind}"),
                    (true, false) => format!("{name}: {kind} = {default}"),
                    (false, _) => format!("{kind} {name}"),
                }
            })
            .collect();
        let (name, returns) = (text(&self.name), text(&self.returns));
        if self.kotlin {
            let returns = if returns.is_empty() || returns == "Unit" { String::new() } else { format!(": {returns}") };
            format!("fun {name}({}){returns}", params.join(", "))
        } else {
            format!("{returns} {name}({})", params.join(", "))
        }
    }

    /// Moves parameter `i` one place up (`up`) or down; false at either end.
    pub fn move_param(&mut self, i: usize, up: bool) -> bool {
        let j = if up { i.checked_sub(1) } else { Some(i + 1) };
        match j.filter(|j| *j < self.params.len() && i < self.params.len()) {
            Some(j) => {
                self.params.swap(i, j);
                true
            }
            None => false,
        }
    }
}

/// Whether brackets and quotes close in `s`, so a default value can be put in a call.
fn balanced(s: &str) -> bool {
    let mut stack = Vec::new();
    let mut quote = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(_), '\\') => {
                chars.next();
            }
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[' | '{') => stack.push(c),
            (None, ')') if stack.pop() != Some('(') => return false,
            (None, ']') if stack.pop() != Some('[') => return false,
            (None, '}') if stack.pop() != Some('{') => return false,
            _ => {}
        }
    }
    stack.is_empty() && quote.is_none()
}

impl IntroduceCard {
    pub fn new(info: KotlinIntroduceInfo, property: bool, range: PosRange, window: &mut Window, cx: &mut App) -> Self {
        let name = input(&info.suggested_name, window, cx);
        let kind = input(info.type_name.as_deref().unwrap_or(""), window, cx);
        name.update(cx, |s, cx| s.focus(window, cx));
        Self { info, property, name, kind, error: None, busy: false, range }
    }

    /// Why the expression cannot become what the card introduces.
    pub fn refused(&self) -> Option<&str> {
        if self.property { self.info.property_error.as_deref() } else { self.info.parameter_error.as_deref() }
    }
}

impl InterfaceCard {
    pub fn new(info: ExtractInterfaceInfo, at: usize, superclass: bool, window: &mut Window, cx: &mut App) -> Self {
        let name = if superclass { format!("Abstract{}", info.class_name) } else { format!("I{}", info.class_name) };
        let name = input(&name, window, cx);
        name.update(cx, |s, cx| s.focus(window, cx));
        Self {
            name,
            superclass,
            checked: vec![false; info.members.len()],
            package: 0,
            info,
            error: None,
            busy: false,
            at,
        }
    }
}

enum Next {
    Fail(String),
    Confirm(Vec<String>, String),
    Apply(ide_core::WorkspaceEdit),
}

fn next(refactored: ServerRefactored) -> Next {
    if let Some(text) = fatal(&refactored.problems) {
        return Next::Fail(text.to_owned());
    }
    // Kotlin's name-based caller search returns the edit only after the user confirms the warning.
    if let Some(token) = refactored.confirmation {
        let found = conflicts(&refactored.problems);
        if !found.is_empty() {
            return Next::Confirm(found, token);
        }
    }
    match refactored.edit {
        Some(edit) if !edit.files.is_empty() => Next::Apply(edit),
        _ => Next::Fail("Nothing to change".into()),
    }
}

impl DocView {
    pub(crate) fn start_signature(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        let at = self.state.read(cx).cursor();
        self.ask(
            |host, w, id, doc, pos| async move { ide_host::ops::lsp::lsp_signature_info(&host, &w, id, doc, pos).await },
            move |this, info, window, cx| {
                this.sig = Some(SignatureCard::new(info, at, window, cx));
                cx.notify();
            },
            window,
            cx,
        );
    }

    pub(crate) fn start_interface(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_extract(false, window, cx);
    }

    /// Extract Superclass of a Kotlin class: the Extract Interface card, whose members move to the superclass.
    pub(crate) fn start_superclass(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_extract(true, window, cx);
    }

    fn start_extract(&mut self, superclass: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        let at = self.state.read(cx).cursor();
        self.ask(
            move |host, w, id, doc, pos| async move {
                if superclass {
                    ide_host::ops::lsp::lsp_extract_superclass_info(&host, &w, doc, pos).await
                } else {
                    ide_host::ops::lsp::lsp_extract_interface_info(&host, &w, id, doc, pos).await
                }
            },
            move |this, info, window, cx| {
                this.iface = Some(InterfaceCard::new(info, at, superclass, window, cx));
                cx.notify();
            },
            window,
            cx,
        );
    }

    /// Moves row `i` and keeps the keyboard focus on that parameter's arrow, so the key can be pressed again.
    fn move_param(&mut self, i: usize, up: bool, keyboard: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.sig.as_mut().filter(|c| !c.busy) else { return };
        if !c.move_param(i, up) {
            return;
        }
        cx.notify();
        if !keyboard {
            return;
        }
        let j = if up { i - 1 } else { i + 1 };
        let row = &c.params[j];
        let (same, other, more) =
            if up { (&row.up, &row.down, j > 0) } else { (&row.down, &row.up, j + 1 < c.params.len()) };
        window.focus(if more { same } else { other }, cx);
    }

    fn card_failed(&mut self, text: String, cx: &mut Context<Self>) {
        if let Some(c) = self.sig.as_mut() {
            (c.busy, c.error) = (false, Some(text.clone()));
        }
        if let Some(c) = self.iface.as_mut() {
            (c.busy, c.error) = (false, Some(text.clone()));
        }
        if let Some(c) = self.intro.as_mut() {
            (c.busy, c.error) = (false, Some(text));
        }
        cx.notify();
    }

    /// Introduce Parameter (`property` false) or Introduce Property for the Kotlin expression the selection holds.
    pub(crate) fn start_introduce(&mut self, property: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return self.say(Level::Info, "Cannot perform refactoring. The file is read-only".into(), cx);
        }
        let state = self.state.read(cx);
        let selected = state.selected_range();
        if selected.is_empty() {
            let what = if property { "a property" } else { "a parameter" };
            return self.say(Level::Info, format!("Select the expression to introduce as {what}"), cx);
        }
        let range = PosRange {
            start: crate::lsp::pos_at(state.text(), selected.start),
            end: crate::lsp::pos_at(state.text(), selected.end),
        };
        self.ask(
            move |host, w, _, doc, _| async move {
                ide_host::ops::lsp::lsp_kotlin_introduce_info(&host, &w, doc, range).await
            },
            move |this, info, window, cx| {
                this.intro = Some(IntroduceCard::new(info, property, range, window, cx));
                cx.notify();
            },
            window,
            cx,
        );
    }

    pub(crate) fn introduce_submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.intro.as_mut().filter(|c| !c.busy) else { return };
        if let Some(why) = card.refused().map(str::to_owned) {
            return self.card_failed(why, cx);
        }
        let name = card.name.read(cx).value().trim().to_owned();
        let kind = card.kind.read(cx).value().trim().to_owned();
        if !is_name(&name) || name.contains('$') {
            return self.card_failed("The name is not a valid identifier".into(), cx);
        }
        (card.busy, card.error) = (true, None);
        let (range, property) = (card.range, card.property);
        self.ask(
            move |host, w, _, doc, _| async move {
                Ok(ide_host::ops::lsp::lsp_kotlin_introduce(&host, &w, doc, range, property, name, kind).await)
            },
            |this, edit, window, cx| {
                if this.intro.is_none() {
                    return;
                }
                match edit {
                    Ok(edit) => this.card_apply(edit, window, cx),
                    Err(e) => this.card_failed(e.message, cx),
                }
            },
            window,
            cx,
        );
    }

    fn signature_submit(&mut self, token: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.sig.as_mut().filter(|c| !c.busy) else { return };
        let signature = match card.signature(cx) {
            Ok(s) => s,
            Err(e) => return self.card_failed(e, cx),
        };
        let Some(card) = self.sig.as_mut() else { return };
        (card.busy, card.error) = (true, None);
        let (at, delegate) = (card.at, card.delegate);
        self.ask_at(
            Some(at),
            move |host, w, id, doc, pos| async move {
                Ok(ide_host::ops::lsp::lsp_change_signature(&host, &w, id, doc, pos, signature, delegate, token).await)
            },
            |this, refactored, window, cx| this.card_next(refactored, true, window, cx),
            window,
            cx,
        );
    }

    fn interface_submit(&mut self, token: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.iface.as_mut().filter(|c| !c.busy) else { return };
        let name = card.name.read(cx).value().trim().to_owned();
        let members: Vec<String> = card
            .info
            .members
            .iter()
            .zip(&card.checked)
            .filter(|(_, on)| **on)
            .map(|(m, _)| m.handle_identifier.clone())
            .collect();
        if !is_name(&name) || members.is_empty() {
            let what = if card.superclass { "a superclass" } else { "an interface" };
            return self.card_failed(format!("Choose {what} name and at least one member"), cx);
        }
        if card.superclass {
            (card.busy, card.error) = (true, None);
            let at = card.at;
            return self.ask_at(
                Some(at),
                move |host, w, _, doc, pos| async move {
                    Ok(ide_host::ops::lsp::lsp_extract_superclass(&host, &w, doc, pos, members, name).await)
                },
                |this, refactored, window, cx| this.card_next(refactored, false, window, cx),
                window,
                cx,
            );
        }
        let Some(destination) = card.info.packages.get(card.package).cloned() else {
            return self.card_failed("No package to put the interface in".into(), cx);
        };
        (card.busy, card.error) = (true, None);
        let at = card.at;
        self.ask_at(
            Some(at),
            move |host, w, id, doc, pos| async move {
                Ok(ide_host::ops::lsp::lsp_extract_interface(
                    &host,
                    &w,
                    id,
                    doc,
                    pos,
                    members,
                    name,
                    destination,
                    token,
                )
                .await)
            },
            |this, refactored, window, cx| this.card_next(refactored, false, window, cx),
            window,
            cx,
        );
    }

    fn card_next(
        &mut self,
        refactored: ide_core::IdeResult<ServerRefactored>,
        signature: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sig.is_none() && self.iface.is_none() {
            return;
        }
        let refactored = match refactored {
            Ok(r) => r,
            Err(e) => return self.card_failed(e.message, cx),
        };
        match next(refactored) {
            Next::Fail(text) => self.card_failed(text, cx),
            Next::Apply(edit) => self.card_apply(edit, window, cx),
            Next::Confirm(found, token) => {
                let (view, back) = (cx.entity(), cx.entity());
                let prompt = Prompt {
                    title: "Problems Detected".into(),
                    body: found.join("\n"),
                    input: None,
                    choices: vec![
                        Choice::new("Continue", move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                for card in this.sig.iter_mut() {
                                    card.busy = false;
                                }
                                for card in this.iface.iter_mut() {
                                    card.busy = false;
                                }
                                if signature {
                                    this.signature_submit(Some(token), window, cx)
                                } else {
                                    this.interface_submit(Some(token), window, cx)
                                }
                            })
                        })
                        .primary(),
                        Choice::new("Cancel", move |_, _, cx| {
                            back.update(cx, |this, cx| this.card_failed("Cancelled".into(), cx))
                        }),
                    ],
                };
                self.ask_prompt(prompt, window, cx);
            }
        }
    }

    fn card_apply(&mut self, edit: ide_core::WorkspaceEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.ask(
            move |host, w, _, _, _| async move { Ok(ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await) },
            |this, applied, _, cx| match applied {
                Ok(()) => {
                    (this.sig, this.iface, this.intro) = (None, None, None);
                    cx.notify();
                }
                Err(e) => this.card_failed(e.message, cx),
            },
            window,
            cx,
        );
    }

    pub(crate) fn java_card_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let shell = |id: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .occlude()
                .absolute()
                .top(metrics::titlebar())
                .left_0()
                .right_0()
                .mx_auto()
                .w(px(560.))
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
        };
        let buttons = |ok: &'static str, cancel: &'static str, ready: bool, cx: &mut Context<Self>| {
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(div().debug_selector(move || ok.to_owned()).child(
                    Button::new(ok).small().primary().label("Refactor").disabled(!ready).on_click(cx.listener(
                        move |this, _, window, cx| match ok {
                            "sig-ok" => this.signature_submit(None, window, cx),
                            "intro-ok" => this.introduce_submit(window, cx),
                            _ => this.interface_submit(None, window, cx),
                        },
                    )),
                ))
                .child(div().debug_selector(move || cancel.to_owned()).child(
                    Button::new(cancel).small().label("Cancel").on_click(cx.listener(|this, _, _, cx| {
                        (this.sig, this.iface, this.intro) = (None, None, None);
                        cx.notify();
                    })),
                ))
        };
        if let Some(c) = self.intro.as_ref() {
            let title = if c.property { "Introduce Property" } else { "Introduce Parameter" };
            let ready = !c.busy && c.refused().is_none();
            let target = if c.property {
                "a private property of the class".to_owned()
            } else {
                format!("a parameter of {} with the expression as its default value", c.info.function_name)
            };
            return Some(
                shell("intro-card")
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        div()
                            .text_color(p.fg_secondary)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(format!("{} becomes {target}", c.info.expression)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&c.name)))
                            .child(div().w(px(150.)).child(Input::new(&c.kind))),
                    )
                    .child(div().text_color(p.fg_secondary).child("Name and type; leave the type empty to infer it"))
                    .children(
                        c.refused().or(c.error.as_deref()).map(|e| div().text_color(p.danger).child(e.to_owned())),
                    )
                    .child(buttons("intro-ok", "intro-cancel", ready, cx))
                    .into_any_element(),
            );
        }
        if let Some(c) = self.sig.as_ref() {
            let count = c.params.len();
            let rows = c.params.iter().enumerate().map(|(i, r)| {
                let up = cx.listener(move |this, e: &ClickEvent, window, cx| {
                    this.move_param(i, true, e.is_keyboard(), window, cx)
                });
                let down = cx.listener(move |this, e: &ClickEvent, window, cx| {
                    this.move_param(i, false, e.is_keyboard(), window, cx)
                });
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(div().w(px(130.)).child(Input::new(&r.kind)))
                    .child(div().w(px(130.)).child(Input::new(&r.name)))
                    .child(div().w(px(110.)).child(Input::new(&r.default)))
                    .child(row_button(
                        ("sig-up", i),
                        format!("sig-up-{i}"),
                        "arrow-up",
                        "Move Up",
                        i > 0,
                        &r.up,
                        up,
                        cx,
                    ))
                    .child(row_button(
                        ("sig-down", i),
                        format!("sig-down-{i}"),
                        "arrow-down",
                        "Move Down",
                        i + 1 < count,
                        &r.down,
                        down,
                        cx,
                    ))
                    .child(div().debug_selector(move || format!("sig-remove-{i}")).child(
                        Button::new(("sig-remove", i)).small().label("\u{d7}").on_click(cx.listener(
                            move |this, _, _, cx| {
                                if let Some(c) = this.sig.as_mut().filter(|c| i < c.params.len()) {
                                    c.params.remove(i);
                                }
                                cx.notify();
                            },
                        )),
                    ))
            });
            let ready = !c.busy;
            return Some(
                shell("sig-card")
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("Change Signature of '{}'", c.info.method_name)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(div().w(px(150.)).child(Input::new(&c.returns)))
                            .child(div().flex_1().child(Input::new(&c.name))),
                    )
                    .child(div().text_color(p.fg_secondary).child(if c.kotlin {
                        "Parameters: type, name, default value"
                    } else {
                        "Parameters: type, name, default value for a new one"
                    }))
                    .child(div().id("sig-params").flex().flex_col().gap_1().overflow_y_scroll().children(rows))
                    .child(div().debug_selector(|| "sig-add".to_owned()).child(
                        Button::new("sig-add").small().label("Add parameter").on_click(cx.listener(
                            |this, _, window, cx| {
                                if let Some(c) = this.sig.as_mut() {
                                    c.params.push(ParamRow {
                                        kind: input("", window, cx),
                                        name: input("", window, cx),
                                        default: input("", window, cx),
                                        original: -1,
                                        up: cx.focus_handle(),
                                        down: cx.focus_handle(),
                                    });
                                }
                                cx.notify();
                            },
                        )),
                    ))
                    .child(
                        div()
                            .debug_selector(|| "sig-preview".to_owned())
                            .text_color(p.fg_secondary)
                            .font_family(theme::CODE_FONT)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(c.preview(cx)),
                    )
                    .when(!c.kotlin, |card| {
                        card.child(
                            div()
                                .debug_selector(|| "sig-delegate".to_owned())
                                .child(
                                    Checkbox::new("sig-delegate-box")
                                        .label("Delegate via overloading method")
                                        .checked(c.delegate),
                                )
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        if let Some(c) = this.sig.as_mut() {
                                            c.delegate = !c.delegate;
                                        }
                                        cx.notify();
                                    }),
                                ),
                        )
                    })
                    .children(c.error.clone().map(|e| div().text_color(p.danger).child(e)))
                    .child(buttons("sig-ok", "sig-cancel", ready, cx))
                    .into_any_element(),
            );
        }
        let c = self.iface.as_ref()?;
        let members = c.info.members.iter().enumerate().map(|(i, m)| {
            let label = match &m.parameters {
                Some(ps) => format!("{} {}({})", m.type_name, m.name, ps.join(", ")),
                None if m.type_name.is_empty() => m.name.clone(),
                None => format!("{} {}", m.type_name, m.name),
            };
            div()
                .id(("iface-member", i))
                .debug_selector(move || format!("iface-member-{i}"))
                .h(px(24.))
                .child(Checkbox::new(("iface-member-box", i)).label(label).checked(c.checked[i]))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(c) = this.iface.as_mut() {
                            c.checked[i] = !c.checked[i];
                        }
                        cx.notify();
                    }),
                )
        });
        let packages = c.info.packages.iter().enumerate().map(|(i, pkg)| {
            let name = package_label(pkg);
            div()
                .id(("iface-package", i))
                .debug_selector(move || format!("iface-package-{i}"))
                .h(px(24.))
                .px_2()
                .flex()
                .items_center()
                .cursor_pointer()
                .when(c.package == i, |r| r.bg(p.selected))
                .child(name)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(c) = this.iface.as_mut() {
                            c.package = i;
                        }
                        cx.notify();
                    }),
                )
        });
        let ready = !c.busy && c.checked.iter().any(|b| *b);
        let (title, members_label) = if c.superclass {
            ("Extract Superclass", "Members to move to the superclass:")
        } else {
            ("Extract Interface", "Members to declare in the interface:")
        };
        Some(
            shell("iface-card")
                .child(div().font_weight(FontWeight::SEMIBOLD).child(format!("{title} from '{}'", c.info.class_name)))
                .child(Input::new(&c.name))
                .when(!c.superclass, |d| {
                    d.child(div().text_color(p.fg_secondary).child("Package:"))
                        .child(div().flex().flex_col().max_h(px(90.)).overflow_hidden().children(packages))
                })
                .child(div().text_color(p.fg_secondary).child(members_label))
                .child(div().id("iface-members").flex().flex_col().overflow_y_scroll().children(members))
                .children(c.error.clone().map(|e| div().text_color(p.danger).child(e)))
                .child(buttons("iface-ok", "iface-cancel", ready, cx))
                .into_any_element(),
        )
    }
}

/// A small icon button of a card row, with its tooltip: a tab stop with a focus ring that Enter and Space press;
/// dimmed and inert when `enabled` is false.
#[allow(clippy::too_many_arguments)]
fn row_button(
    id: (&'static str, usize),
    selector: String,
    icon: &'static str,
    tip: &'static str,
    enabled: bool,
    focus: &FocusHandle,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    div().debug_selector(move || selector.clone()).flex_none().child(
        Button::new(id)
            .ghost()
            .small()
            .disabled(!enabled)
            .tooltip(tip)
            .accessibility_label(tip)
            .track_focus(focus)
            .child(crate::icons::icon(icon, metrics::ICON, cx))
            .on_click(on_click),
    )
}

#[cfg(test)]
mod tests {
    use super::{Next, next, package_label};
    use ide_lsp::types::{ProblemSeverity, RefactoringProblem, ServerRefactored};

    #[test]
    fn interface_shows_the_destination_label_without_its_uri() {
        let destination = r#"{"displayName":"demo","name":"fallback","uri":"file:///project/src/demo"}"#;
        assert_eq!(package_label(destination), "demo");
        assert_eq!(package_label(r#"{"displayName":"(default package)"}"#), "(default package)");
        assert_eq!(package_label(r#"{"name":"legacy"}"#), "legacy");
        assert_eq!(package_label(r#"{"displayName":"","name":"demo"}"#), "demo");
        assert_eq!(package_label(r#""as.string""#), "as.string");
        assert_eq!(package_label("plain.package"), "plain.package");
        assert_eq!(package_label(""), "(default package)");
        assert_eq!(package_label(r#"{"name":"","kotlin":true}"#), "(default package)");
    }

    #[test]
    fn kotlin_signature_warns_before_the_host_returns_an_edit() {
        let mut reply = ServerRefactored {
            problems: vec![RefactoringProblem {
                severity: ProblemSeverity::Warning,
                message: "Calls were found by name".into(),
            }],
            confirmation: Some("by-name".into()),
            edit: None,
        };
        let Next::Confirm(messages, token) = next(reply.clone()) else {
            panic!("the warning needs an explicit decision before applying changes");
        };
        assert_eq!(messages, ["Calls were found by name"]);
        assert_eq!(token, "by-name");

        reply
            .problems
            .push(RefactoringProblem { severity: ProblemSeverity::Fatal, message: "Invalid signature".into() });
        assert!(matches!(next(reply.clone()), Next::Fail(message) if message == "Invalid signature"));

        reply.problems.clear();
        reply.confirmation = None;
        assert!(matches!(next(reply), Next::Fail(message) if message == "Nothing to change"));
    }
}
