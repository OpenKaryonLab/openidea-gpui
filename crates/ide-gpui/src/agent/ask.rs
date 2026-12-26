//! What an agent asks the user (`QuestionForm.tsx`, `FormCard.tsx`): `AskUserQuestion` questions in a permission request
//! or a non-blocking `Question` entry, answered by picking options or typing; and an elicitation form with typed fields.

use super::{AgentPanel, SendPrompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{AgentEntry, AgentForm, AgentFormField, AgentFormFieldKind, AgentQuestion};
use ide_host::ops;
use serde_json::{Map, Value, json};

/// What the user has answered so far on an open card.
pub struct Draft {
    /// Per question: the labels picked; per form field: the values chosen (a text field's is its input).
    pub picked: Vec<Vec<String>>,
    /// Per form field: its text field.
    pub inputs: Vec<Option<Entity<InputState>>>,
    /// Per question: the "Other" answer while Other is chosen.
    pub other: Vec<Option<Entity<TextareaState>>>,
    pub focus: FocusHandle,
}

impl Draft {
    /// The "Other" answer being typed, if any.
    fn typing(&self, window: &Window, cx: &App) -> Option<&Entity<TextareaState>> {
        self.other.iter().flatten().find(|i| i.focus_handle(cx).is_focused(window))
    }
}

/// How an open card is answered.
#[derive(Clone)]
enum Asked {
    /// A permission request carrying questions (`agent_respond`).
    Permission(u32),
    /// A non-blocking question (`agent_answer_question`).
    Question(String),
}

/// The answer to `questions`: question (or its key) to the labels picked and the typed text.
pub fn question_reply(questions: &[AgentQuestion], picked: &[Vec<String>], typed: &[Option<String>]) -> String {
    let mut answers = Map::new();
    for (i, q) in questions.iter().enumerate() {
        let mut items: Vec<String> = picked.get(i).cloned().unwrap_or_default();
        if let Some(Some(text)) = typed.get(i)
            && !text.trim().is_empty()
        {
            items.push(text.trim().to_owned());
        }
        answers.insert(q.answer_key.clone().unwrap_or_else(|| q.question.clone()), json!(items));
    }
    Value::Object(answers).to_string()
}

/// Whether every question has an answer.
pub fn questions_answered(questions: &[AgentQuestion], picked: &[Vec<String>], typed: &[Option<String>]) -> bool {
    (0..questions.len()).all(|i| {
        picked.get(i).is_some_and(|p| !p.is_empty())
            || typed.get(i).is_some_and(|t| t.as_ref().is_some_and(|t| !t.trim().is_empty()))
    })
}

/// What is wrong with `values` (one list per field) as answers to `form`; `None` when it can be submitted.
pub fn form_problem(form: &AgentForm, values: &[Vec<String>]) -> Option<String> {
    for (field, given) in form.fields.iter().zip(values) {
        let given: Vec<&str> = given.iter().map(|v| v.trim()).filter(|v| !v.is_empty()).collect();
        if given.is_empty() {
            if field.required {
                return Some(format!("{} is required", field.title));
            }
            continue;
        }
        let first = given[0];
        let out_of = |n: f64| field.min.is_some_and(|m| n < m) || field.max.is_some_and(|m| n > m);
        match field.kind {
            AgentFormFieldKind::Number => match first.parse::<f64>() {
                Ok(n) if out_of(n) => return Some(format!("{} is out of range", field.title)),
                Ok(_) => {}
                Err(_) => return Some(format!("{} must be a number", field.title)),
            },
            AgentFormFieldKind::Integer => match first.parse::<i64>() {
                Ok(n) if out_of(n as f64) => return Some(format!("{} is out of range", field.title)),
                Ok(_) => {}
                Err(_) => return Some(format!("{} must be a whole number", field.title)),
            },
            AgentFormFieldKind::Text if out_of(first.chars().count() as f64) => {
                return Some(format!("{} has the wrong length", field.title));
            }
            AgentFormFieldKind::Choices if out_of(given.len() as f64) => {
                return Some(format!("{}: pick a different number", field.title));
            }
            _ => {}
        }
    }
    None
}

/// The answer to a form: field name to its values.
pub fn form_reply(form: &AgentForm, values: &[Vec<String>]) -> String {
    let mut out = Map::new();
    for (field, given) in form.fields.iter().zip(values) {
        let given: Vec<&str> = given.iter().map(|v| v.trim()).filter(|v| !v.is_empty()).collect();
        out.insert(field.name.clone(), json!(given));
    }
    Value::Object(out).to_string()
}

fn typed_field(field: &AgentFormField) -> bool {
    matches!(field.kind, AgentFormFieldKind::Text | AgentFormFieldKind::Number | AgentFormFieldKind::Integer)
}

impl AgentPanel {
    /// Makes the drafts (and their text fields) of the shown task's unanswered questions and forms.
    pub(super) fn prepare_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let Some(entries) = self.entries.get(&task) else { return };
        let mut wanted = Vec::new();
        for (i, entry) in entries.iter().enumerate() {
            match entry {
                AgentEntry::Permission { questions, form, chosen: None, .. }
                    if !questions.is_empty() || form.is_some() =>
                {
                    wanted.push((i, questions.clone(), form.clone()))
                }
                AgentEntry::Question { questions, chosen: None, .. } => wanted.push((i, questions.clone(), None)),
                _ => {}
            }
        }
        for (i, questions, form) in wanted {
            if self.drafts.contains_key(&(task.clone(), i)) {
                continue;
            }
            let draft = match form {
                Some(form) => Draft {
                    picked: form
                        .fields
                        .iter()
                        .map(|f| if typed_field(f) { Vec::new() } else { f.default.clone() })
                        .collect(),
                    inputs: form
                        .fields
                        .iter()
                        .map(|f| {
                            typed_field(f).then(|| {
                                let initial = f.default.first().cloned().unwrap_or_default();
                                cx.new(|cx| InputState::new(window, cx).default_value(initial))
                            })
                        })
                        .collect(),
                    other: Vec::new(),
                    focus: cx.focus_handle(),
                },
                None => Draft {
                    picked: vec![Vec::new(); questions.len()],
                    inputs: Vec::new(),
                    other: vec![None; questions.len()],
                    focus: cx.focus_handle(),
                },
            };
            self.drafts.insert((task.clone(), i), draft);
        }
    }

    fn draft_texts(&self, key: &(String, usize), cx: &App) -> Vec<Option<String>> {
        self.drafts
            .get(key)
            .map(|d| d.inputs.iter().map(|i| i.as_ref().map(|i| i.read(cx).value().to_string())).collect())
            .unwrap_or_default()
    }

    fn draft_others(&self, key: &(String, usize), cx: &App) -> Vec<Option<String>> {
        self.drafts
            .get(key)
            .map(|d| d.other.iter().map(|i| i.as_ref().map(|i| i.read(cx).value().to_string())).collect())
            .unwrap_or_default()
    }

    /// Picks (or, in a multi-select question, toggles) option `label` of question `q`.
    pub fn pick(&mut self, index: usize, q: usize, label: &str, multi: bool, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let Some(draft) = self.drafts.get_mut(&(task, index)) else { return };
        let Some(picked) = draft.picked.get_mut(q) else { return };
        if multi {
            match picked.iter().position(|p| p == label) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(label.to_owned()),
            }
        } else {
            *picked = vec![label.to_owned()];
            if let Some(input) = draft.other.get_mut(q) {
                *input = None;
            }
        }
        cx.notify();
    }

    /// Chooses (or drops) "Other" of question `q`: a text area to type the answer in, which grows with it.
    pub fn choose_other(&mut self, index: usize, q: usize, multi: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let Some(draft) = self.drafts.get_mut(&(task, index)) else { return };
        let Some(slot) = draft.other.get_mut(q) else { return };
        if slot.take().is_none() {
            let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 5).placeholder("Type your answer"));
            input.update(cx, |i, cx| i.focus(window, cx));
            *slot = Some(input);
            if !multi && let Some(picked) = draft.picked.get_mut(q) {
                picked.clear();
            }
        }
        cx.notify();
    }

    /// Submits the questions of entry `index` (`skip`: without answers).
    pub fn submit_questions(&mut self, index: usize, skip: bool, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let Some((asked, questions)) = self.entries.get(&task).and_then(|e| e.get(index)).and_then(|e| match e {
            AgentEntry::Permission { id, questions, .. } => Some((Asked::Permission(*id), questions.clone())),
            AgentEntry::Question { id, questions, .. } => Some((Asked::Question(id.clone()), questions.clone())),
            _ => None,
        }) else {
            return;
        };
        let key = (task.clone(), index);
        let typed = self.draft_others(&key, cx);
        let picked = self.drafts.get(&key).map(|d| d.picked.clone()).unwrap_or_default();
        if !skip && !questions_answered(&questions, &picked, &typed) {
            return;
        }
        let reply = (!skip).then(|| question_reply(&questions, &picked, &typed));
        match asked {
            Asked::Permission(id) => {
                self.respond(&task, id, Some(reply.unwrap_or_else(|| "reject".into())), cx);
                self.drafts.remove(&key);
            }
            Asked::Question(question) => {
                let call = self.backend.call_trusted(cx, move |host, w| async move {
                    ops::agent::agent_answer_question(&host, &w, task, question, reply).await
                });
                self.after(
                    call,
                    move |this, _, _| {
                        this.drafts.remove(&key);
                    },
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// Toggles value `value` of form field `f` (a boolean's is `true` / `false`).
    pub fn pick_value(&mut self, index: usize, f: usize, value: &str, multi: bool, cx: &mut Context<Self>) {
        self.pick(index, f, value, multi, cx);
    }

    /// The values of the form of entry `index` as the user has them.
    fn form_values(&self, index: usize, form: &AgentForm, cx: &App) -> Vec<Vec<String>> {
        let Some(task) = self.selected.clone() else { return Vec::new() };
        let key = (task, index);
        let typed = self.draft_texts(&key, cx);
        let picked = self.drafts.get(&key).map(|d| d.picked.clone()).unwrap_or_default();
        form.fields
            .iter()
            .enumerate()
            .map(|(i, f)| match (typed_field(f), typed.get(i)) {
                (true, Some(Some(text))) => vec![text.clone()],
                _ => picked.get(i).cloned().unwrap_or_default(),
            })
            .collect()
    }

    /// Answers the form of permission request `id` (entry `index`): `Some` submits or declines, `None` cancels.
    pub fn answer_form(&mut self, index: usize, id: u32, reply: Option<String>, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        self.respond(&task, id, reply, cx);
        self.drafts.remove(&(task, index));
        cx.notify();
    }

    pub fn submit_form(&mut self, index: usize, id: u32, form: &AgentForm, cx: &mut Context<Self>) {
        let values = self.form_values(index, form, cx);
        if form_problem(form, &values).is_none() {
            self.answer_form(index, id, Some(form_reply(form, &values)), cx);
        }
    }

    /// The card of `questions` (entry `index`), with options to pick, Other, Submit and Skip.
    pub(super) fn question_card(
        &self,
        index: usize,
        title: &str,
        questions: &[AgentQuestion],
        chosen: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let card = card(chosen.is_none(), &p).child(div().text_color(p.fg_strong).child(title.to_owned()));
        let Some(task) = self.selected.clone() else { return card.into_any_element() };
        let key = (task, index);
        let (Some(draft), None) = (self.drafts.get(&key), chosen) else {
            let answer = chosen.unwrap_or("Waiting\u{2026}");
            return card
                .children(questions.iter().map(|q| div().text_color(p.fg_secondary).child(q.question.clone())))
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!("Answered: {answer}")))
                .into_any_element();
        };
        let typed = self.draft_others(&key, cx);
        let complete = questions_answered(questions, &draft.picked, &typed);
        let mut number = 0;
        let mut numbered: Vec<(usize, usize, Option<String>)> = Vec::new();
        let blocks = questions.iter().enumerate().map(|(q, question)| {
            let multi = question.multi_select;
            let picked = draft.picked.get(q).cloned().unwrap_or_default();
            let other = draft.other.get(q).cloned().flatten();
            let options = question.options.iter().enumerate().map(|(o, option)| {
                number += 1;
                numbered.push((q, number, Some(option.label.clone())));
                let on = picked.contains(&option.label);
                let label = option.label.clone();
                choice_row(
                    format!("agent-question-{index}-{q}-{o}"),
                    number,
                    multi,
                    on,
                    &option.label,
                    &option.description,
                    &p,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.pick(index, q, &label, multi, cx)))
            });
            let options: Vec<_> = options.collect();
            number += 1;
            numbered.push((q, number, None));
            let other_row = choice_row(
                format!("agent-question-{index}-{q}-other"),
                number,
                multi,
                other.is_some(),
                "Other",
                "",
                &p,
            )
            .on_click(cx.listener(move |this, _, window, cx| this.choose_other(index, q, multi, window, cx)));
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .when(!question.header.is_empty(), |d| {
                    d.child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(question.header.clone()))
                })
                .child(div().text_color(p.fg).child(question.question.clone()))
                .children(options)
                .child(other_row)
                .children(other.map(|input| {
                    div()
                        .debug_selector(move || format!("agent-question-{index}-{q}-answer"))
                        .pl_6()
                        .child(Textarea::new(&input).small())
                }))
        });
        let blocks: Vec<_> = blocks.collect();
        let draft_key = key.clone();
        let multi: Vec<bool> = questions.iter().map(|q| q.multi_select).collect();
        card.id(SharedString::from(format!("agent-question-card-{index}")))
            .key_context("AgentQuestion")
            .track_focus(&draft.focus)
            .on_action(cx.listener(move |this, _: &SendPrompt, _, cx| this.submit_questions(index, false, cx)))
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                let key = e.keystroke.key.as_str();
                let typing = this.drafts.get(&draft_key).and_then(|d| d.typing(window, cx)).cloned();
                // Digits and Enter are the answer's own; Escape empties it before it skips the questions.
                if let Some(input) = typing
                    && !(key == "escape" && input.read(cx).value().is_empty())
                {
                    if key == "escape" {
                        input.update(cx, |i, cx| i.set_value("", window, cx));
                        cx.stop_propagation();
                    }
                    return;
                }
                match key {
                    "enter" => this.submit_questions(index, false, cx),
                    "escape" => this.submit_questions(index, true, cx),
                    _ => {
                        let Ok(n) = key.parse::<usize>() else { return };
                        match numbered.iter().find(|(_, k, _)| *k == n) {
                            Some((q, _, Some(label))) => this.pick(index, *q, label, multi[*q], cx),
                            Some((q, _, None)) => this.choose_other(index, *q, multi[*q], window, cx),
                            None => return,
                        }
                    }
                }
                cx.stop_propagation();
            }))
            .children(blocks)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        Button::new(SharedString::from(format!("agent-question-submit-{index}")))
                            .debug_selector(move || format!("agent-question-submit-{index}"))
                            .small()
                            .primary()
                            .label("Submit")
                            .disabled(!complete)
                            .on_click(cx.listener(move |this, _, _, cx| this.submit_questions(index, false, cx))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("agent-question-skip-{index}")))
                            .debug_selector(move || format!("agent-question-skip-{index}"))
                            .small()
                            .ghost()
                            .label("Skip")
                            .on_click(cx.listener(move |this, _, _, cx| this.submit_questions(index, true, cx))),
                    ),
            )
            .into_any_element()
    }

    /// The card of an elicitation form (permission request `id`, entry `index`).
    pub(super) fn form_card(
        &self,
        index: usize,
        id: u32,
        title: &str,
        form: &AgentForm,
        chosen: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let card = card(chosen.is_none(), &p).child(div().text_color(p.fg_strong).child(title.to_owned()));
        let Some(task) = self.selected.clone() else { return card.into_any_element() };
        let (Some(draft), None) = (self.drafts.get(&(task, index)), chosen) else {
            let answer = chosen.unwrap_or("Waiting\u{2026}");
            return card
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!("Answered: {answer}")))
                .into_any_element();
        };
        let values = self.form_values(index, form, cx);
        let problem = form_problem(form, &values);
        let fields = form.fields.iter().enumerate().map(|(f, field)| {
            let label = if field.required { format!("{} *", field.title) } else { field.title.clone() };
            let picked = draft.picked.get(f).cloned().unwrap_or_default();
            let control: AnyElement = match field.kind {
                AgentFormFieldKind::Text | AgentFormFieldKind::Number | AgentFormFieldKind::Integer => {
                    match draft.inputs.get(f).cloned().flatten() {
                        Some(input) => div()
                            .debug_selector(move || format!("agent-form-{index}-{f}"))
                            .child(Input::new(&input).small())
                            .into_any_element(),
                        None => div().into_any_element(),
                    }
                }
                AgentFormFieldKind::Boolean => {
                    let on = picked.first().is_some_and(|v| v == "true");
                    choice_row(format!("agent-form-{index}-{f}"), 0, true, on, "Yes", "", &p)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let next = if on { "false" } else { "true" };
                            this.pick_value(index, f, next, false, cx)
                        }))
                        .into_any_element()
                }
                AgentFormFieldKind::Choice | AgentFormFieldKind::Choices => {
                    let multi = field.kind == AgentFormFieldKind::Choices;
                    div()
                        .flex()
                        .flex_col()
                        .children(field.options.iter().map(|o| {
                            let value = o.value.clone();
                            choice_row(
                                format!("agent-form-{index}-{f}-{}", o.value),
                                0,
                                multi,
                                picked.contains(&o.value),
                                &o.label,
                                &o.description,
                                &p,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_value(index, f, &value, multi, cx)))
                        }))
                        .into_any_element()
                }
            };
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(div().text_color(p.fg).child(label))
                .when(!field.description.is_empty(), |d| {
                    d.child(
                        div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(field.description.clone()),
                    )
                })
                .child(control)
        });
        let submit_form = form.clone();
        card.children(fields)
            .children(
                problem.clone().map(|text| div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(text)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        Button::new(SharedString::from(format!("agent-form-submit-{index}")))
                            .debug_selector(move || format!("agent-form-submit-{index}"))
                            .small()
                            .primary()
                            .label("Submit")
                            .disabled(problem.is_some())
                            .on_click(cx.listener(move |this, _, _, cx| this.submit_form(index, id, &submit_form, cx))),
                    )
                    .child(
                        Button::new(SharedString::from(format!("agent-form-decline-{index}")))
                            .debug_selector(move || format!("agent-form-decline-{index}"))
                            .small()
                            .ghost()
                            .label("Decline")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.answer_form(index, id, Some("decline".into()), cx)
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("agent-form-cancel-{index}")))
                            .debug_selector(move || format!("agent-form-cancel-{index}"))
                            .small()
                            .ghost()
                            .label("Cancel")
                            .on_click(cx.listener(move |this, _, _, cx| this.answer_form(index, id, None, cx))),
                    ),
            )
            .into_any_element()
    }
}

fn card(pending: bool, p: &theme::Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .px_2()
        .py_1p5()
        .rounded(metrics::control_radius())
        .border_1()
        .border_color(if pending { p.feedback_warning_border } else { p.border })
        .when(pending, |d| d.bg(p.feedback_warning))
}

/// An option: a radio or check mark, its number (Alt-free keyboard pick), label and description.
fn choice_row(
    id: String,
    number: usize,
    multi: bool,
    on: bool,
    label: &str,
    description: &str,
    p: &theme::Palette,
) -> Stateful<Div> {
    let mark = match (multi, on) {
        (true, true) => "\u{2611}",
        (true, false) => "\u{2610}",
        (false, true) => "\u{25c9}",
        (false, false) => "\u{25cb}",
    };
    let selector = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || selector)
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px_1()
        .py_0p5()
        .rounded(metrics::control_radius())
        .cursor_pointer()
        .hover(|d| d.bg(p.hover))
        .child(div().flex_none().w(px(14.)).text_color(if on { p.accent } else { p.fg_muted }).child(mark))
        .when(number > 0 && number < 10, |d| {
            d.child(div().flex_none().text_size(metrics::fs_small()).text_color(p.fg_muted).child(number.to_string()))
        })
        .child(div().flex_none().text_color(p.fg).child(label.to_owned()))
        .when(!description.is_empty(), |d| {
            d.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(description.to_owned()),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn question(key: Option<&str>, text: &str) -> AgentQuestion {
        AgentQuestion {
            answer_key: key.map(Into::into),
            header: String::new(),
            question: text.into(),
            multi_select: false,
            options: vec![],
        }
    }

    #[test]
    fn question_replies_key_by_id_or_wording() {
        let qs = [question(Some("colour"), "Which colour?"), question(None, "Why?")];
        let reply = question_reply(&qs, &[vec!["Red".into()], vec![]], &[None, Some(" because ".into())]);
        assert_eq!(serde_json::from_str::<Value>(&reply).unwrap(), json!({"colour": ["Red"], "Why?": ["because"]}));
        assert!(questions_answered(&qs, &[vec!["Red".into()], vec![]], &[None, Some("x".into())]));
        assert!(!questions_answered(&qs, &[vec!["Red".into()], vec![]], &[None, Some("  ".into())]));
    }

    #[test]
    fn forms_check_required_fields_and_bounds() {
        let field = |name: &str, kind, required, min, max| AgentFormField {
            name: name.into(),
            title: name.into(),
            description: String::new(),
            required,
            kind,
            options: vec![],
            default: vec![],
            min,
            max,
        };
        let form = AgentForm {
            fields: vec![
                field("name", AgentFormFieldKind::Text, true, None, Some(5.)),
                field("count", AgentFormFieldKind::Integer, false, Some(1.), Some(3.)),
            ],
        };
        assert_eq!(form_problem(&form, &[vec![], vec![]]).as_deref(), Some("name is required"));
        assert_eq!(
            form_problem(&form, &[vec!["toolong".into()], vec![]]).as_deref(),
            Some("name has the wrong length")
        );
        assert_eq!(
            form_problem(&form, &[vec!["ok".into()], vec!["9".into()]]).as_deref(),
            Some("count is out of range")
        );
        assert_eq!(
            form_problem(&form, &[vec!["ok".into()], vec!["x".into()]]).as_deref(),
            Some("count must be a whole number")
        );
        assert_eq!(form_problem(&form, &[vec!["ok".into()], vec!["2".into()]]), None);
        assert_eq!(
            serde_json::from_str::<Value>(&form_reply(&form, &[vec!["ok".into()], vec![]])).unwrap(),
            json!({"name": ["ok"], "count": []})
        );
    }
}
