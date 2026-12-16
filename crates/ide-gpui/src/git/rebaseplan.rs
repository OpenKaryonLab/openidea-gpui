//! Interactively Rebase from Here (`RebasePlanDialog.tsx`): the commits from the chosen one to HEAD, oldest first,
//! each with pick, edit, reword, squash, fixup or drop; rows move with drag and drop or Alt+Up/Down; a squash group
//! and a reworded commit get their message here; Autosquash puts `fixup!`, `squash!` and `amend!` commits after
//! their targets. A rebase that stops (Edit, a conflict) is continued, skipped or aborted from the Commit window.

use super::Git;
use super::rewrite::{Prepared, autosquash_target, combined_message};
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::RequestId;
use ide_host::ops::Channel;
use ide_host::ops::vcs::commands::{self as vcs, GitOperation};
use ide_vcs::{Commit, RebaseAction, RebaseEntry};
use std::collections::HashMap;
use std::ops::Range;

/// A row of the plan: the commit, what happens to it and its full message.
#[derive(Clone, Debug)]
pub struct PlanRow {
    pub commit: Commit,
    pub action: RebaseAction,
    pub message: String,
}

pub fn action_name(action: RebaseAction) -> &'static str {
    match action {
        RebaseAction::Pick => "Pick",
        RebaseAction::Reword => "Reword",
        RebaseAction::Edit => "Edit",
        RebaseAction::Squash => "Squash",
        RebaseAction::Fixup => "Fixup",
        RebaseAction::Drop => "Drop",
    }
}

fn joins(action: RebaseAction) -> bool {
    matches!(action, RebaseAction::Squash | RebaseAction::Fixup)
}

/// The rows of `prep`'s range, every commit picked.
pub fn plan_rows(commits: &[Commit], messages: &[String]) -> Vec<PlanRow> {
    commits
        .iter()
        .enumerate()
        .map(|(i, c)| PlanRow {
            commit: c.clone(),
            action: RebaseAction::Pick,
            message: messages.get(i).cloned().unwrap_or_else(|| c.message.clone()),
        })
        .collect()
}

/// `git rebase --autosquash`: each `fixup! x`, `amend! x` or `squash! x` moves after the group of the earlier commit
/// whose subject is `x` (else the first that starts with it) and becomes a fixup or a squash; an `amend!` also
/// rewords its target with its own message; one without a target stays.
pub fn autosquash(rows: &[PlanRow]) -> Vec<PlanRow> {
    let mut out: Vec<PlanRow> = Vec::with_capacity(rows.len());
    for row in rows {
        let subject = row.commit.summary.as_str();
        let target = autosquash_target(subject).and_then(|t| {
            let kept = |r: &PlanRow| autosquash_target(&r.commit.summary).is_none();
            out.iter()
                .position(|r| kept(r) && r.commit.summary == t)
                .or_else(|| out.iter().position(|r| kept(r) && r.commit.summary.starts_with(t)))
        });
        let Some(target) = target else {
            out.push(row.clone());
            continue;
        };
        let mut at = target + 1;
        while out.get(at).is_some_and(|r| joins(r.action)) {
            at += 1;
        }
        let action = if subject.starts_with("squash! ") { RebaseAction::Squash } else { RebaseAction::Fixup };
        if subject.starts_with("amend! ")
            && let Some((_, body)) = row.message.split_once('\n')
            && !body.trim().is_empty()
            && out[target].action != RebaseAction::Drop
        {
            out[target].action = RebaseAction::Reword;
            out[target].message = body.trim_start_matches('\n').to_owned();
        }
        out.insert(at, PlanRow { action, ..row.clone() });
    }
    out
}

/// The groups of the plan: a commit that is kept and the squash, fixup and dropped rows after it.
pub fn groups(rows: &[PlanRow]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        let head = r.action != RebaseAction::Drop && !joins(r.action);
        match out.last_mut() {
            Some(g) if !head => g.end = i + 1,
            _ if r.action == RebaseAction::Drop => {}
            _ => out.push(i..i + 1),
        }
    }
    out
}

/// Whether the group asks for a message: its commit is reworded or something is squashed into it.
fn needs_message(rows: &[PlanRow], group: &Range<usize>) -> bool {
    rows[group.start].action == RebaseAction::Reword
        || rows[group.clone()].iter().any(|r| r.action == RebaseAction::Squash)
}

/// The message a group starts with: the commit's own, plus those of the commits squashed into it.
pub fn default_message(rows: &[PlanRow], group: &Range<usize>) -> String {
    let messages: Vec<String> = rows[group.clone()]
        .iter()
        .enumerate()
        .filter(|(i, r)| *i == 0 || r.action == RebaseAction::Squash)
        .map(|(_, r)| r.message.clone())
        .collect();
    combined_message(&messages)
}

/// The plan for `vcs_operation`: a group's message goes on its last kept row, as git asks for it there.
pub fn plan_entries(rows: &[PlanRow], custom: &HashMap<String, String>) -> Vec<RebaseEntry> {
    let mut entries: Vec<RebaseEntry> =
        rows.iter().map(|r| RebaseEntry { commit: r.commit.id.clone(), action: r.action, message: None }).collect();
    for group in groups(rows) {
        if !needs_message(rows, &group) {
            continue;
        }
        let head = &rows[group.start].commit.id;
        let message = custom.get(head).cloned().unwrap_or_else(|| default_message(rows, &group));
        if let Some(last) = group.clone().rev().find(|&i| rows[i].action != RebaseAction::Drop) {
            entries[last].message = Some(message);
        }
    }
    entries
}

/// Why the plan cannot start. Dropping every row is refused: it would silently move the branch to the range's base.
pub fn plan_problem(rows: &[PlanRow], custom: &HashMap<String, String>) -> Option<&'static str> {
    let first = rows.iter().find(|r| r.action != RebaseAction::Drop);
    match first {
        None => return Some("At least one commit must be kept"),
        Some(r) if joins(r.action) => return Some("The first commit cannot be squashed or fixed up"),
        _ => {}
    }
    let empty = groups(rows).into_iter().filter(|g| needs_message(rows, g)).any(|g| {
        custom.get(&rows[g.start].commit.id).is_some_and(|m| m.trim().is_empty())
            || default_message(rows, &g).trim().is_empty() && !custom.contains_key(&rows[g.start].commit.id)
    });
    empty.then_some("Enter a commit message")
}

impl Git {
    /// Whether a rebase stopped (on a conflict or to edit) and waits.
    pub fn rebasing(&self) -> bool {
        self.info.as_ref().is_some_and(|i| i.operation.as_deref() == Some("rebase"))
    }

    pub(super) fn run_interactive(&mut self, prep: Prepared, plan: Vec<RebaseEntry>, cx: &mut Context<Self>) {
        let count = plan.len();
        let notice = crate::locale::message(
            if count == 1 { "Rebased {count} commit" } else { "Rebased {count} commits" },
            "count",
            &count.to_string(),
        );
        self.after_saving(move |this, cx| this.start_plan(prep, plan, "Rebasing\u{2026}", notice, cx), cx);
    }

    /// Skip or Abort ask first, bound to the rebase the banner shows; Continue runs at once.
    pub fn confirm_rebase_step(&mut self, op: GitOperation, window: &mut Window, cx: &mut Context<Self>) {
        let (title, body, label) = match op {
            GitOperation::Skip => (
                "Skip this commit?",
                "The commit is left out and the changes of the working tree are discarded.",
                "Skip Commit",
            ),
            GitOperation::Abort { .. } => (
                "Abort the rebase?",
                "The branch goes back to where it was before the rebase and the changes of the working tree are discarded.",
                "Abort Rebase",
            ),
            _ => return self.rebase_step(op, cx),
        };
        let op = match op {
            GitOperation::Abort { expected, .. } => {
                GitOperation::Abort { expected, expected_rebase: self.info.as_ref().and_then(|i| i.rebase.clone()) }
            }
            op => op,
        };
        let git = cx.entity();
        let prompt = Prompt {
            title: title.into(),
            body: crate::locale::message(
                "{body}\nUnsaved edits stay in their editors.",
                "body",
                &crate::locale::text(body),
            ),
            input: None,
            choices: vec![
                Choice::new(label, move |_, _, cx| git.update(cx, |g, cx| g.rebase_step(op, cx))).danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    /// Continue, Skip or Abort the rebase that stopped; only Continue saves the editors first.
    pub fn rebase_step(&mut self, op: GitOperation, cx: &mut Context<Self>) {
        let (label, notice) = match op {
            GitOperation::Continue => ("Continuing the rebase\u{2026}", "Rebase continued"),
            GitOperation::Skip => ("Skipping the commit\u{2026}", "Commit skipped"),
            _ => ("Aborting the rebase\u{2026}", "Rebase aborted"),
        };
        let saves = matches!(op, GitOperation::Continue);
        let run = move |this: &mut Self, cx: &mut Context<Self>| {
            if this.busy.is_some() {
                return;
            }
            let task = this.backend.call_trusted(cx, move |host, w| async move {
                let sink = Channel::new(|_: String| {});
                vcs::vcs_operation(&host, &w, None, RequestId::next(), op, sink).await.map(|_| ())
            });
            this.exec(label, task, cx, move |this, (), cx| {
                let finished = notice != "Rebase continued" || !this.rebasing();
                this.done(if finished { notice.to_owned() } else { "Rebase stopped again".into() }, cx)
            });
        };
        if saves {
            self.after_saving(run, cx);
        } else {
            run(self, cx);
        }
    }
}

/// What a row carries while it is dragged.
#[derive(Clone)]
struct DraggedRow {
    from: usize,
    label: SharedString,
}

impl Render for DraggedRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div().px_2().py(px(3.)).rounded(metrics::TAB_RADIUS).bg(p.selected).child(self.label.clone())
    }
}

pub struct RebasePlanDialog {
    git: Entity<Git>,
    prep: Prepared,
    original: Vec<PlanRow>,
    rows: Vec<PlanRow>,
    selected: usize,
    /// Messages typed for a group, by the id of its first commit.
    custom: HashMap<String, String>,
    editor: Entity<TextareaState>,
    /// The group whose message the editor shows.
    editing: Option<String>,
    autosquash: bool,
    focus: FocusHandle,
    _editor: Subscription,
}

pub(super) fn open_rebase_plan(
    git: Entity<Git>,
    prep: Prepared,
    window: &mut Window,
    cx: &mut App,
) -> Entity<RebasePlanDialog> {
    let dialog = cx.new(|cx| RebasePlanDialog::new(git.clone(), prep, window, cx));
    git.update(cx, |g, _| g.rebase_plan = Some(dialog.downgrade()));
    let body = dialog.clone();
    window.open_dialog(cx, move |d, _, _| {
        d.title(crate::locale::text("Interactive Rebase")).w(px(720.)).child(body.clone())
    });
    let focus = dialog.read(cx).focus.clone();
    window.defer(cx, move |window, cx| window.focus(&focus, cx));
    dialog
}

impl RebasePlanDialog {
    fn new(git: Entity<Git>, prep: Prepared, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rows = plan_rows(&prep.range.commits, &prep.messages);
        let editor = cx.new(|cx| TextareaState::new(window, cx));
        let sub = cx.subscribe(&editor, |this, editor, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(head) = this.editing.clone()
            {
                this.custom.insert(head, editor.read(cx).value().to_string());
                cx.notify();
            }
        });
        Self {
            git,
            prep,
            original: rows.clone(),
            rows,
            selected: 0,
            custom: HashMap::new(),
            editor,
            editing: None,
            autosquash: false,
            focus: cx.focus_handle(),
            _editor: sub,
        }
    }

    pub fn rows(&self) -> &[PlanRow] {
        &self.rows
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn problem(&self) -> Option<&'static str> {
        plan_problem(&self.rows, &self.custom)
    }

    /// The message the editor shows, if the selected row's group asks for one.
    pub fn message(&self, cx: &App) -> Option<String> {
        self.editing.as_ref().map(|_| self.editor.read(cx).value().to_string())
    }

    pub fn entries(&self) -> Vec<RebaseEntry> {
        plan_entries(&self.rows, &self.custom)
    }

    /// Points the message editor at the group of the selected row.
    fn sync_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let group = groups(&self.rows)
            .into_iter()
            .find(|g| g.contains(&self.selected))
            .filter(|g| needs_message(&self.rows, g));
        let head = group.as_ref().map(|g| self.rows[g.start].commit.id.clone());
        if head != self.editing {
            self.editing = head.clone();
            if let (Some(head), Some(group)) = (head, group) {
                let text = self.custom.get(&head).cloned().unwrap_or_else(|| default_message(&self.rows, &group));
                self.editor.update(cx, |s, cx| s.set_value(text, window, cx));
            }
        }
        cx.notify();
    }

    pub fn select(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i < self.rows.len() {
            self.selected = i;
            self.sync_editor(window, cx);
        }
    }

    pub fn set_action(&mut self, action: RebaseAction, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get_mut(self.selected) {
            row.action = action;
            self.editing = None;
            self.sync_editor(window, cx);
        }
    }

    /// Moves row `from` to index `to` (the row there and below move down) and keeps it selected.
    pub fn move_row(&mut self, from: usize, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        if from >= self.rows.len() || to >= self.rows.len() || from == to {
            return;
        }
        let row = self.rows.remove(from);
        self.rows.insert(to, row);
        self.selected = to;
        self.editing = None;
        self.sync_editor(window, cx);
    }

    /// Types `text` as the message of the selected row's group.
    pub fn set_message(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(head) = self.editing.clone() {
            self.custom.insert(head, text.to_owned());
            self.editor.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx));
            cx.notify();
        }
    }

    pub fn set_autosquash(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.autosquash = on;
        self.rows = if on { autosquash(&self.original) } else { self.original.clone() };
        self.selected = 0;
        self.editing = None;
        self.sync_editor(window, cx);
    }

    pub fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.problem().is_some() {
            return;
        }
        let (plan, prep) = (self.entries(), self.prep.clone());
        window.close_dialog(cx);
        self.git.update(cx, |g, cx| g.run_interactive(prep, plan, cx));
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &event.keystroke;
        let i = self.selected;
        let action = match k.key.as_str() {
            "up" if k.modifiers.alt => return self.move_row(i, i.saturating_sub(1), window, cx),
            "down" if k.modifiers.alt => return self.move_row(i, i + 1, window, cx),
            "up" => return self.select(i.saturating_sub(1), window, cx),
            "down" => return self.select(i + 1, window, cx),
            "p" => RebaseAction::Pick,
            "e" => RebaseAction::Edit,
            "r" => RebaseAction::Reword,
            "s" => RebaseAction::Squash,
            "f" => RebaseAction::Fixup,
            "d" | "delete" | "backspace" => RebaseAction::Drop,
            _ => return,
        };
        if !k.modifiers.modified() {
            self.set_action(action, window, cx);
            cx.stop_propagation();
        }
    }
}

const ACTIONS: [(RebaseAction, &str); 6] = [
    (RebaseAction::Pick, "P"),
    (RebaseAction::Edit, "E"),
    (RebaseAction::Reword, "R"),
    (RebaseAction::Squash, "S"),
    (RebaseAction::Fixup, "F"),
    (RebaseAction::Drop, "D"),
];

impl Render for RebasePlanDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let problem = self.problem();
        let row = || div().flex().flex_row().items_center().gap_2();
        let base = self
            .prep
            .range
            .base
            .as_deref()
            .map_or_else(|| crate::locale::text("the root").to_string(), |b| b.chars().take(8).collect());
        let mut toolbar = row().gap_1();
        for (n, (action, key)) in ACTIONS.into_iter().enumerate() {
            let on = self.rows.get(self.selected).is_some_and(|r| r.action == action);
            toolbar = toolbar.child(
                Button::new(("plan-action", n))
                    .small()
                    .ghost()
                    .selected(on)
                    .label(crate::locale::text_in_context("rebase action", action_name(action)))
                    .tooltip(format!(
                        "{} ({key})",
                        crate::locale::text_in_context("rebase action", action_name(action))
                    ))
                    .on_click(cx.listener(move |this, _, window, cx| this.set_action(action, window, cx))),
            );
        }
        let last = self.rows.len().saturating_sub(1);
        toolbar = toolbar
            .child(div().w(px(1.)).h(px(16.)).bg(p.border))
            .child(
                Button::new("plan-up")
                    .small()
                    .ghost()
                    .label(crate::locale::text("Move Up"))
                    .tooltip(crate::locale::text("Move Up (Alt+\u{2191})"))
                    .disabled(self.selected == 0)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let i = this.selected;
                        this.move_row(i, i.saturating_sub(1), window, cx)
                    })),
            )
            .child(
                Button::new("plan-down")
                    .small()
                    .ghost()
                    .label(crate::locale::text("Move Down"))
                    .tooltip(crate::locale::text("Move Down (Alt+\u{2193})"))
                    .disabled(self.selected >= last)
                    .on_click(cx.listener(|this, _, window, cx| {
                        let i = this.selected;
                        this.move_row(i, i + 1, window, cx)
                    })),
            );
        let list = div()
            .id("plan-rows")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| this.key(e, window, cx)))
            .max_h(px(280.))
            .overflow_y_scroll()
            .border_1()
            .border_color(p.border)
            .rounded(metrics::control_radius())
            .children(self.rows.iter().enumerate().map(|(i, r)| {
                let dropped = r.action == RebaseAction::Drop;
                let label: SharedString = format!("{} {}", r.commit.short_id, r.commit.summary).into();
                let ghost = DraggedRow { from: i, label };
                div()
                    .id(("plan-row", i))
                    .debug_selector(move || format!("plan-row-{i}"))
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .when(i == self.selected, |d| d.bg(p.selected))
                    .when(i != self.selected, |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        window.focus(&this.focus, cx);
                        this.select(i, window, cx)
                    }))
                    .on_drag(ghost, |d, _, _, cx| cx.new(|_| d.clone()))
                    .drag_over::<DraggedRow>(move |d, _, _, _| d.border_t_2().border_color(p.accent))
                    .on_drop(cx.listener(move |this, d: &DraggedRow, window, cx| this.move_row(d.from, i, window, cx)))
                    .child(
                        div()
                            .w(px(64.))
                            .flex_none()
                            .text_color(if dropped { p.danger } else { p.fg_secondary })
                            .child(action_name(r.action)),
                    )
                    .child(
                        div()
                            .w(px(72.))
                            .flex_none()
                            .font_family(theme::CODE_FONT)
                            .text_color(p.fg_muted)
                            .child(r.commit.short_id.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .when(joins(r.action), |d| d.pl_4())
                            .when(dropped, |d| d.line_through().text_color(p.fg_muted))
                            .child(r.commit.summary.clone()),
                    )
            }));
        let editor = self.editing.as_ref().map(|_| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(p.fg_secondary).child(crate::locale::text("Commit message:")))
                .child(Textarea::new(&self.editor).h(px(96.)))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().text_color(p.fg_secondary).child(crate::locale::messages(
                if self.rows.len() == 1 {
                    "Rebasing {count} commit of '{branch}' onto {base}"
                } else {
                    "Rebasing {count} commits of '{branch}' onto {base}"
                },
                &[
                    ("count", &self.rows.len().to_string()),
                    ("branch", self.git.read(cx).branch_name().unwrap_or("HEAD")),
                    ("base", &base),
                ],
            )))
            .child(toolbar)
            .child(list)
            .children(editor)
            .child(
                Checkbox::new("plan-autosquash")
                    .label(crate::locale::text("Autosquash: fixup!, squash! and amend! commits go after their targets"))
                    .checked(self.autosquash)
                    .on_click(cx.listener(|this, on: &bool, window, cx| this.set_autosquash(*on, window, cx))),
            )
            .child(
                div()
                    .min_h(px(20.))
                    .text_size(metrics::fs_small())
                    .children(problem.map(|text| div().text_color(p.danger).child(crate::locale::text(text)))),
            )
            .child(
                row()
                    .justify_end()
                    .child(
                        Button::new("plan-cancel")
                            .small()
                            .label(crate::locale::text("Cancel"))
                            .on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx))),
                    )
                    .child(
                        Button::new("plan-start")
                            .small()
                            .primary()
                            .label(crate::locale::text("Start Rebasing"))
                            .disabled(problem.is_some())
                            .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{PlanRow, action_name, autosquash, groups, plan_entries, plan_problem, plan_rows};
    use ide_vcs::{Commit, RebaseAction};
    use std::collections::HashMap;

    fn commit(id: &str, summary: &str) -> Commit {
        Commit {
            id: id.into(),
            short_id: id.into(),
            summary: summary.into(),
            message: summary.into(),
            ..serde_json::from_value(serde_json::json!({
                "id": "", "shortId": "", "parents": [], "author": "", "email": "", "timeMs": 0.0,
                "summary": "", "message": "", "refs": []
            }))
            .unwrap()
        }
    }

    fn rows(list: &[(&str, &str)]) -> Vec<PlanRow> {
        let commits: Vec<Commit> = list.iter().map(|(id, s)| commit(id, s)).collect();
        plan_rows(&commits, &commits.iter().map(|c| c.message.clone()).collect::<Vec<_>>())
    }

    fn shape(rows: &[PlanRow]) -> Vec<(String, &'static str)> {
        rows.iter().map(|r| (r.commit.id.clone(), action_name(r.action))).collect()
    }

    #[test]
    fn autosquash_moves_fixups_after_their_targets() {
        let plan = autosquash(&rows(&[
            ("a", "feat"),
            ("b", "other"),
            ("c", "fixup! feat"),
            ("d", "squash! feat"),
            ("e", "amend! other"),
            ("f", "fixup! missing"),
        ]));
        let expected = [("a", "Pick"), ("c", "Fixup"), ("d", "Squash"), ("b", "Pick"), ("e", "Fixup"), ("f", "Pick")];
        assert_eq!(shape(&plan), expected.map(|(a, b)| (a.to_owned(), b)));
    }

    #[test]
    fn autosquash_prefers_the_exact_subject_over_a_prefix() {
        let plan = autosquash(&rows(&[("a", "UI tests"), ("b", "UI"), ("c", "fixup! UI")]));
        assert_eq!(shape(&plan), [("a", "Pick"), ("b", "Pick"), ("c", "Fixup")].map(|(a, b)| (a.to_owned(), b)));
        let plan = autosquash(&rows(&[("a", "UI tests"), ("c", "fixup! UI")]));
        assert_eq!(shape(&plan), [("a", "Pick"), ("c", "Fixup")].map(|(a, b)| (a.to_owned(), b)));
    }

    #[test]
    fn an_amend_commit_gives_its_target_the_new_message() {
        let mut list = rows(&[("a", "feat"), ("b", "amend! feat")]);
        list[1].message = "amend! feat\n\nfeat, better\n\ndetails".into();
        let plan = autosquash(&list);
        assert_eq!(shape(&plan), [("a", "Reword"), ("b", "Fixup")].map(|(a, b)| (a.to_owned(), b)));
        let entries = plan_entries(&plan, &HashMap::new());
        assert_eq!(entries[1].message.as_deref(), Some("feat, better\n\ndetails"));
    }

    #[test]
    fn a_later_amend_overwrites_the_message_of_an_earlier_one() {
        let mut list = rows(&[("a", "feat"), ("b", "amend! feat"), ("c", "amend! feat")]);
        list[1].message = "amend! feat\n\nfirst".into();
        list[2].message = "amend! feat\n\nsecond".into();
        let plan = autosquash(&list);
        assert_eq!(plan_entries(&plan, &HashMap::new())[2].message.as_deref(), Some("second"));
    }

    #[test]
    fn group_messages_go_on_the_last_kept_row() {
        let mut plan = rows(&[("a", "one"), ("b", "two"), ("c", "three"), ("d", "four")]);
        plan[1].action = RebaseAction::Squash;
        plan[2].action = RebaseAction::Drop;
        plan[3].action = RebaseAction::Reword;
        assert_eq!(groups(&plan), [0..3, 3..4]);
        let entries = plan_entries(&plan, &HashMap::from([("d".to_owned(), "new four".to_owned())]));
        let messages: Vec<Option<&str>> = entries.iter().map(|e| e.message.as_deref()).collect();
        assert_eq!(messages, [None, Some("one\n\n\ntwo"), None, Some("new four")]);
        assert_eq!(plan_problem(&plan, &HashMap::new()), None);
    }

    #[test]
    fn problems_of_a_plan() {
        let mut plan = rows(&[("a", "one"), ("b", "two")]);
        plan[0].action = RebaseAction::Fixup;
        assert_eq!(plan_problem(&plan, &HashMap::new()), Some("The first commit cannot be squashed or fixed up"));
        plan[0].action = RebaseAction::Drop;
        plan[1].action = RebaseAction::Drop;
        assert_eq!(plan_problem(&plan, &HashMap::new()), Some("At least one commit must be kept"));
        plan[0].action = RebaseAction::Reword;
        let typed = HashMap::from([("a".to_owned(), "  ".to_owned())]);
        assert_eq!(plan_problem(&plan, &typed), Some("Enter a commit message"));
    }
}
