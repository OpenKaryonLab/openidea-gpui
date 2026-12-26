//! A task's changes (`ChangesTab.tsx`): the files it changed in its last turn, since it started, or by commit for a
//! worktree task; each opens in a read-only diff, selected ones (or all) roll back, and a worktree task's changes are
//! accepted into the project's checkout.

use super::{AgentPanel, AgentPanelEvent};
use crate::prompt::{Choice, Level, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{AgentChange, AgentChangesView, AgentCommit, Isolation};
use ide_core::IpcPath;
use ide_host::ops;
use ide_vcs::ChangeKind;
use std::collections::BTreeSet;

/// The Changes view of the shown task.
pub struct ChangesState {
    pub task: String,
    pub view: AgentChangesView,
    /// The files listed: the turn's or the task's, or (by commit) the uncommitted ones.
    pub files: Vec<AgentChange>,
    /// By commit: the commits made since the task started, newest first.
    pub commits: Vec<AgentCommit>,
    pub loading: bool,
    /// Selected files, by relative path.
    pub selected: BTreeSet<String>,
    pub cursor: Option<usize>,
    /// What the last Accept did.
    pub outcome: Option<String>,
    focus: FocusHandle,
    generation: u64,
}

/// `A`, `M`, `D`, `R` and so on, for a change kind.
pub fn kind_letter(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added => "A",
        ChangeKind::Modified => "M",
        ChangeKind::Deleted => "D",
        ChangeKind::Renamed => "R",
        ChangeKind::Untracked => "U",
        ChangeKind::Ignored => "I",
        ChangeKind::Conflicted => "C",
    }
}

/// The names of a diff's sides, by what the view compares.
pub fn side_names(view: AgentChangesView) -> (String, String) {
    let before = match view {
        AgentChangesView::LastTurn => "Before the turn",
        AgentChangesView::SinceStart => "Task start",
        AgentChangesView::Group => "HEAD",
    };
    (before.to_owned(), "Now".to_owned())
}

/// What Accept into Project did: `Accepted 2 files.` and the files left alone, with why.
pub fn accept_text(accepted: usize, skipped: &[(String, String)]) -> String {
    let mut out = match accepted {
        1 => "Accepted 1 file into the project.".to_owned(),
        n => format!("Accepted {n} files into the project."),
    };
    for (path, reason) in skipped {
        out.push_str(&format!("\nSkipped {path}: {reason}"));
    }
    out
}

impl AgentPanel {
    /// Shows the shown task's changes instead of its conversation, or the conversation again.
    pub fn toggle_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.changes.take().is_some() {
            cx.notify();
            return;
        }
        self.review_changes(AgentChangesView::SinceStart, window, cx);
    }

    /// Shows the shown task's changes, compared as `view` does.
    pub fn review_changes(&mut self, view: AgentChangesView, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.changes = Some(ChangesState {
            task,
            view,
            files: Vec::new(),
            commits: Vec::new(),
            loading: true,
            selected: BTreeSet::new(),
            cursor: None,
            outcome: None,
            focus,
            generation: 0,
        });
        self.load_changes(cx);
    }

    pub fn set_changes_view(&mut self, view: AgentChangesView, cx: &mut Context<Self>) {
        let Some(state) = self.changes.as_mut() else { return };
        if state.view != view {
            state.view = view;
            state.selected.clear();
            state.cursor = None;
            self.load_changes(cx);
        }
    }

    /// Reads the changes again.
    pub fn load_changes(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.changes.as_mut() else { return };
        state.generation += 1;
        state.loading = true;
        let (task, view, generation) = (state.task.clone(), state.view, state.generation);
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            match view {
                AgentChangesView::Group => {
                    let grouped = ops::agent::agent_grouped_changes(&host, &w, task).await?;
                    Ok((grouped.uncommitted, grouped.commits))
                }
                _ => Ok((ops::agent::agent_changes(&host, &w, task, Some(view)).await?, Vec::new())),
            }
        });
        self.after(
            call,
            move |this, (files, commits): (Vec<AgentChange>, Vec<AgentCommit>), _| {
                let Some(state) = this.changes.as_mut().filter(|s| s.generation == generation) else { return };
                state.selected.retain(|rel| files.iter().any(|f| &f.rel_path == rel));
                state.cursor = state.cursor.filter(|&c| c < files.len()).or((!files.is_empty()).then_some(0));
                state.files = files;
                state.commits = commits;
                state.loading = false;
            },
            cx,
        );
        cx.notify();
    }

    /// Opens file `index` of the list in a diff: as the view compares it on the left, as it is now on the right.
    pub fn open_change(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(state) = self.changes.as_mut() else { return };
        let Some(file) = state.files.get(index).cloned() else { return };
        state.cursor = Some(index);
        let view = state.view;
        self.open_file_diff(&file, view, cx);
        cx.notify();
    }

    /// Opens a changed file of the shown task in a diff, its left side as `view` compares it.
    pub fn open_file_diff(&mut self, file: &AgentChange, view: AgentChangesView, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let path = file.path.0.clone();
        let base = base_path(file);
        let deleted = file.kind == ChangeKind::Deleted;
        let read = path.clone();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            let before = ops::agent::agent_base_text(&host, &w, task, IpcPath(base), Some(view)).await?;
            let after = if deleted { None } else { ops::fs::fs_read_text(&host, &w, read).await.ok() };
            Ok((before.unwrap_or_default(), after.unwrap_or_default()))
        });
        self.after(
            call,
            move |_, sides, cx| cx.emit(AgentPanelEvent::OpenDiff { path, sides, names: side_names(view) }),
            cx,
        );
    }

    /// Selects file `index` alone, or with `add` adds it to (or takes it from) the selection.
    pub fn select_change(&mut self, index: usize, add: bool, cx: &mut Context<Self>) {
        let Some(state) = self.changes.as_mut() else { return };
        let Some(rel) = state.files.get(index).map(|f| f.rel_path.clone()) else { return };
        state.cursor = Some(index);
        if add {
            if !state.selected.remove(&rel) {
                state.selected.insert(rel);
            }
        } else {
            state.selected = BTreeSet::from([rel]);
        }
        cx.notify();
    }

    fn move_change_cursor(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(state) = self.changes.as_mut() else { return };
        if state.files.is_empty() {
            return;
        }
        let last = state.files.len() - 1;
        let at = match (state.cursor, down) {
            (None, _) => 0,
            (Some(c), true) => (c + 1).min(last),
            (Some(c), false) => c.saturating_sub(1),
        };
        self.select_change(at, false, cx);
    }

    /// The selected files, or `None` for all of them.
    fn chosen_changes(&self) -> Option<Vec<String>> {
        let state = self.changes.as_ref()?;
        (!state.selected.is_empty()).then(|| state.selected.iter().cloned().collect())
    }

    /// Asks, then puts the selected files (all without a selection) back as the view compares them.
    pub fn roll_back_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.changes.as_ref() else { return };
        // While another view loads, the list is not what a confirmation would describe.
        if state.files.is_empty() || state.loading {
            return;
        }
        // The files the confirmation counts, by name: never "all", which the host would read in the view it has then.
        let paths = rollback_paths(&state.files, &state.selected);
        self.ask_roll_back(state.task.clone(), state.view, paths, window, cx);
    }

    /// Asks, then puts the files `paths` of `task` back as `view` compares them.
    pub(super) fn ask_roll_back(
        &mut self,
        task: String,
        view: AgentChangesView,
        paths: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = paths.len();
        if count == 0 {
            return;
        }
        let paths = Some(paths);
        let since = match view {
            AgentChangesView::LastTurn => "before the last turn",
            AgentChangesView::SinceStart => "when the task started",
            AgentChangesView::Group => "in the last commit",
        };
        let files = if count == 1 {
            crate::locale::text("1 file goes").to_string()
        } else {
            crate::locale::message("{count} files go", "count", &count.to_string())
        };
        let panel = cx.entity();
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            panel.update(cx, |this, cx| {
                let call = this.backend.call_trusted(cx, move |host, w| async move {
                    ops::agent::agent_rollback_changes(&host, &w, task, paths, Some(view)).await
                });
                this.after(
                    call,
                    |this, _, cx| {
                        this.load_changes(cx);
                        this.load_strip(cx);
                    },
                    cx,
                );
            })
        };
        let prompt = Prompt {
            title: "Roll Back Changes".into(),
            body: crate::locale::messages(
                if count == 1 {
                    "{files} back to how it was {since}."
                } else {
                    "{files} back to how they were {since}."
                },
                &[("files", &files), ("since", &crate::locale::text(since))],
            ),
            input: None,
            choices: vec![Choice::new("Roll Back", run).danger().primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Copies the selected files (all listed ones without a selection) of a worktree task into the project's checkout.
    pub fn accept_changes(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self.changes.as_ref() else { return };
        let task = state.task.clone();
        let listed: Vec<String> = state.files.iter().map(|f| f.rel_path.clone()).collect();
        if listed.is_empty() {
            return;
        }
        let paths = self.chosen_changes().unwrap_or(listed);
        self.accept_files(task, paths, cx);
    }

    /// Copies the files `paths` of the worktree task `task` into the project's checkout, and says what came of it.
    pub(super) fn accept_files(&mut self, task: String, paths: Vec<String>, cx: &mut Context<Self>) {
        let paths = Some(paths);
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_accept_changes(&host, &w, task, paths).await
        });
        self.after(
            call,
            |this, outcome, cx| {
                let skipped: Vec<(String, String)> =
                    outcome.skipped.iter().map(|s| (s.path.clone(), s.reason.clone())).collect();
                let text = accept_text(outcome.accepted.len(), &skipped);
                let level = if skipped.is_empty() { Level::Info } else { Level::Warning };
                this.overlay.update(cx, |o, cx| o.notify_with(level, text.clone(), Vec::new(), cx));
                if let Some(state) = this.changes.as_mut() {
                    state.outcome = Some(text);
                }
            },
            cx,
        );
    }

    fn change_row(&self, index: usize, file: &AgentChange, openable: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = *theme::palette(cx);
        let state = self.changes.as_ref();
        let selected = state.is_some_and(|s| s.selected.contains(&file.rel_path));
        let cursor = openable && state.is_some_and(|s| s.cursor == Some(index));
        let color = match file.kind {
            ChangeKind::Added | ChangeKind::Untracked => p.vcs_added,
            ChangeKind::Deleted => p.vcs_deleted,
            _ => p.vcs_modified,
        };
        let selector = format!("agent-change-{}", file.rel_path);
        let path = file.path.0.clone();
        let name = file
            .old_path
            .as_ref()
            .map_or_else(|| file.rel_path.clone(), |old| format!("{old} \u{2192} {}", file.rel_path));
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_0p5()
            .when(selected, |d| d.bg(p.selected))
            .when(cursor && !selected, |d| d.bg(p.hover))
            .hover(|d| d.bg(p.hover))
            .child(div().flex_none().w(px(12.)).text_color(color).child(kind_letter(file.kind)))
            .child(div().flex_1().min_w_0().truncate().text_color(color).child(name))
            .child(
                div()
                    .flex_none()
                    .text_size(metrics::fs_small())
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(div().text_color(p.vcs_added).child(format!("+{}", file.added)))
                    .child(div().text_color(p.vcs_deleted).child(format!("\u{2212}{}", file.removed))),
            )
            .when(openable, |d| {
                d.on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    if e.click_count() >= 2 {
                        this.open_change(index, cx);
                    } else {
                        let add = e.modifiers().platform || e.modifiers().control;
                        this.select_change(index, add, cx);
                    }
                }))
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_file_menu(path.clone(), e.position, cx)
                }),
            )
    }

    /// The Changes view, in place of the conversation.
    pub(super) fn changes_view(&self, worktree: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let state = self.changes.as_ref()?;
        let p = *theme::palette(cx);
        let mut views = vec![
            (AgentChangesView::LastTurn, "Last Turn", "last"),
            (AgentChangesView::SinceStart, "Since Start", "start"),
        ];
        if worktree {
            views.push((AgentChangesView::Group, "By Commit", "commits"));
        }
        let segments = views.into_iter().map(|(view, label, id)| {
            let on = state.view == view;
            Button::new(SharedString::from(format!("agent-changes-{id}")))
                .debug_selector(move || format!("agent-changes-{id}"))
                .small()
                .when(on, |b| b.primary())
                .when(!on, |b| b.ghost())
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| this.set_changes_view(view, cx)))
        });
        let empty = state.files.is_empty() && state.commits.is_empty();
        let count = if state.selected.is_empty() { state.files.len() } else { state.selected.len() };
        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .children(segments)
            .child(div().flex_1())
            .child(
                Button::new("agent-changes-refresh")
                    .debug_selector(|| "agent-changes-refresh".into())
                    .small()
                    .ghost()
                    .label("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.load_changes(cx))),
            )
            .child(
                Button::new("agent-changes-rollback")
                    .debug_selector(|| "agent-changes-rollback".into())
                    .small()
                    .ghost()
                    .label(if state.selected.is_empty() { "Roll Back All\u{2026}" } else { "Roll Back\u{2026}" })
                    .disabled(state.files.is_empty() || state.loading)
                    .on_click(cx.listener(|this, _, window, cx| this.roll_back_changes(window, cx))),
            )
            .when(worktree, |d| {
                d.child(
                    Button::new("agent-changes-accept")
                        .debug_selector(|| "agent-changes-accept".into())
                        .small()
                        .primary()
                        .label("Accept into Project")
                        .disabled(state.files.is_empty())
                        .tooltip(format!("Copy {count} changed files into the project's checkout, uncommitted"))
                        .on_click(cx.listener(|this, _, _, cx| this.accept_changes(cx))),
                )
            });
        let files: Vec<AnyElement> =
            state.files.iter().enumerate().map(|(i, f)| self.change_row(i, f, true, cx).into_any_element()).collect();
        let commits: Vec<AnyElement> = state
            .commits
            .iter()
            .flat_map(|commit| {
                let head = div()
                    .px_3()
                    .pt_1()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_size(metrics::fs_small())
                    .child(div().text_color(p.fg_muted).child(commit.short_id.clone()))
                    .child(div().min_w_0().truncate().text_color(p.fg_secondary).child(commit.summary.clone()))
                    .into_any_element();
                std::iter::once(head)
                    .chain(commit.files.iter().map(|f| self.change_row(usize::MAX, f, false, cx).into_any_element()))
                    .collect::<Vec<_>>()
            })
            .collect();
        let grouped = state.view == AgentChangesView::Group;
        let note = |text: String| div().px_3().py_2().text_color(p.fg_muted).child(text).into_any_element();
        Some(
            div()
                .id("agent-changes")
                .debug_selector(|| "agent-changes".into())
                .key_context("AgentChanges")
                .track_focus(&state.focus)
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                    let index = this.changes.as_ref().and_then(|s| s.cursor);
                    match e.keystroke.key.as_str() {
                        "up" => this.move_change_cursor(false, cx),
                        "down" => this.move_change_cursor(true, cx),
                        "enter" => {
                            if let Some(i) = index {
                                this.open_change(i, cx)
                            }
                        }
                        "space" => {
                            if let Some(i) = index {
                                this.select_change(i, true, cx)
                            }
                        }
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(toolbar)
                .children(self.file_menu(cx))
                .child(
                    div()
                        .id("agent-changes-list")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .when(state.loading && empty, |d| d.child(note("Loading\u{2026}".into())))
                        .when(!state.loading && empty, |d| d.child(note("No changes.".into())))
                        .when(grouped && !state.files.is_empty(), |d| {
                            d.child(
                                div()
                                    .px_3()
                                    .pt_1()
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_muted)
                                    .child("Uncommitted"),
                            )
                        })
                        .children(files)
                        .children(commits),
                )
                .children(state.outcome.clone().map(|text| {
                    div()
                        .debug_selector(|| "agent-changes-outcome".into())
                        .px_3()
                        .py_1()
                        .border_t_1()
                        .border_color(p.border)
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_secondary)
                        .child(text)
                }))
                .into_any_element(),
        )
    }

    /// Whether the shown task works in its own worktree.
    pub(super) fn worktree_task(&self) -> bool {
        self.selected.as_deref().and_then(|id| self.task(id)).is_some_and(|t| t.isolation == Isolation::Worktree)
    }
}

/// The files a Roll Back acts on: the selected ones, else every listed one.
pub fn rollback_paths(files: &[AgentChange], selected: &BTreeSet<String>) -> Vec<String> {
    if selected.is_empty() {
        files.iter().map(|f| f.rel_path.clone()).collect()
    } else {
        selected.iter().cloned().collect()
    }
}

/// Where the left side of a change's diff reads: a renamed file's old path, in the repository it is in.
pub fn base_path(file: &AgentChange) -> std::path::PathBuf {
    let Some(old) = &file.old_path else { return file.path.0.clone() };
    let root = file.repo.as_ref().map(|r| r.0.clone()).unwrap_or_else(|| {
        let depth = std::path::Path::new(&file.rel_path).components().count();
        file.path.0.ancestors().nth(depth).map(std::path::Path::to_path_buf).unwrap_or_default()
    });
    root.join(old)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn change(path: &str, rel: &str, old: Option<&str>, repo: Option<&str>) -> AgentChange {
        AgentChange {
            path: IpcPath(path.into()),
            rel_path: rel.into(),
            kind: ChangeKind::Renamed,
            added: 0,
            removed: 0,
            old_path: old.map(Into::into),
            repo: repo.map(|r| IpcPath(r.into())),
        }
    }

    #[test]
    fn a_renamed_file_is_compared_with_its_old_path() {
        let renamed = change("/p/src/new.rs", "src/new.rs", Some("src/old.rs"), None);
        assert_eq!(base_path(&renamed), std::path::Path::new("/p/src/old.rs"));
        let nested = change("/p/lib/src/new.rs", "lib/src/new.rs", Some("src/old.rs"), Some("/p/lib"));
        assert_eq!(base_path(&nested), std::path::Path::new("/p/lib/src/old.rs"));
        let edited = change("/p/a.rs", "a.rs", None, None);
        assert_eq!(base_path(&edited), std::path::Path::new("/p/a.rs"));
    }

    #[test]
    fn roll_back_all_names_the_files_it_confirmed() {
        let files = [change("/p/a.rs", "a.rs", None, None), change("/p/b.rs", "b.rs", None, None)];
        assert_eq!(rollback_paths(&files, &BTreeSet::new()), ["a.rs", "b.rs"]);
        assert_eq!(rollback_paths(&files, &BTreeSet::from(["b.rs".to_owned()])), ["b.rs"]);
    }

    #[test]
    fn accept_reports_what_it_skipped() {
        assert_eq!(accept_text(1, &[]), "Accepted 1 file into the project.");
        assert_eq!(
            accept_text(2, &[("a.txt".into(), "changed in the project".into())]),
            "Accepted 2 files into the project.\nSkipped a.txt: changed in the project"
        );
        assert_eq!(side_names(AgentChangesView::LastTurn).0, "Before the turn");
    }
}
