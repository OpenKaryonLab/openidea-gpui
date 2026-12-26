//! The task list of the Agent window (`AgentsView.tsx`, `taskActions.ts`): a search box, the tasks in status sections
//! (archived ones folded), a context menu per task, and the keyboard.

use super::organize::{self, Group};
use super::{AgentPanel, AgentPanelEvent, status_label};
use crate::ctxpop;
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{AgentStatus, AgentTask, Isolation};
use ide_host::ops;

const OPEN: usize = 0;
const RENAME: usize = 1;
const FORK: usize = 2;
const READ: usize = 3;
const ARCHIVE: usize = 4;
const UNARCHIVE: usize = 5;
const DELETE: usize = 6;
const IN_EDITOR: usize = 7;
const AUTOMATION: usize = 8;
const TOGGLE_SCHEDULE: usize = 9;
const COPY_SESSION: usize = 10;
const EXPORT: usize = 11;

impl AgentPanel {
    /// Whether `task` has a reply the user hasn't seen, or was marked so.
    pub fn is_unread(&self, task: &AgentTask) -> bool {
        task.unread || self.marked_unread.contains(&task.id)
    }

    pub fn list_focus(&self) -> &FocusHandle {
        &self.list_focus
    }

    /// Tasks that need input or have a reply not seen yet: the number on the Agent stripe button.
    pub fn badge_count(&self) -> usize {
        self.tasks
            .iter()
            .filter(|t| t.status != AgentStatus::Archived)
            .filter(|t| t.status == AgentStatus::NeedsInput || self.is_unread(t))
            .count()
    }

    /// Tasks that wait for the user (input or an interrupted turn) and tasks that run: the status bar item.
    pub fn activity(&self) -> (usize, usize) {
        let waiting = self
            .tasks
            .iter()
            .filter(|t| matches!(organize::group_of(t), Group::NeedsInput | Group::Interrupted))
            .count();
        let running = self.tasks.iter().filter(|t| organize::group_of(t) == Group::Running).count();
        (waiting, running)
    }

    /// The task the status bar item opens: one that waits for input, else one interrupted, unread, then running.
    pub fn attention_target(&self) -> Option<String> {
        let first = |want: &dyn Fn(&AgentTask) -> bool| self.tasks.iter().find(|t| want(t)).map(|t| t.id.clone());
        first(&|t| t.status == AgentStatus::NeedsInput)
            .or_else(|| first(&|t| organize::group_of(t) == Group::Interrupted))
            .or_else(|| first(&|t| t.status != AgentStatus::Archived && self.is_unread(t)))
            .or_else(|| first(&|t| organize::group_of(t) == Group::Running))
    }

    /// Tells the workspace when the badge or the status bar item would change.
    pub(super) fn update_counts(&mut self, cx: &mut Context<Self>) {
        if self.pinned.is_some() {
            return;
        }
        let counts = (self.badge_count(), self.activity());
        if counts != self.counts {
            self.counts = counts;
            cx.emit(AgentPanelEvent::Counts);
        }
    }

    /// The tasks in list order, as the keyboard walks them (archived ones only while their section is open).
    pub fn listed(&self, cx: &App) -> Vec<String> {
        let query = self.search.read(cx).value().to_string();
        organize::sections(&self.tasks, &query)
            .into_iter()
            .filter(|(group, _)| *group != Group::Archived || self.show_archived)
            .flat_map(|(_, tasks)| tasks.into_iter().map(|t| t.id.clone()))
            .collect()
    }

    pub fn move_cursor(&mut self, down: bool, cx: &mut Context<Self>) {
        let listed = self.listed(cx);
        if listed.is_empty() {
            return;
        }
        let at = self.cursor.as_ref().and_then(|c| listed.iter().position(|id| id == c));
        let next = match (at, down) {
            (None, true) => 0,
            (None, false) => listed.len() - 1,
            (Some(i), true) => (i + 1).min(listed.len() - 1),
            (Some(i), false) => i.saturating_sub(1),
        };
        self.cursor = Some(listed[next].clone());
        cx.notify();
    }

    /// Opens a new task's composer with the focus in it.
    pub fn new_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.select(None, cx);
        self.composer.update(cx, |c, cx| c.focus(window, cx));
    }

    pub fn rename(&mut self, task: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.task(task).map(|t| t.title.clone()) else { return };
        let (panel, id) = (cx.entity(), task.to_owned());
        let prompt = Prompt {
            title: "Rename Agent Task".into(),
            body: "Name. Empty: the automatic title.".into(),
            input: Some(title),
            choices: vec![
                Choice::new("Rename", move |value, _, cx| {
                    let title = value.unwrap_or_default().trim().to_owned();
                    // Without a name the task goes back to its automatic title.
                    panel.update(cx, |this, cx| {
                        let call = this
                            .backend
                            .call(cx, move |host, w| async move { ops::agent::agent_rename(&host, &w, id, title) });
                        this.after(call, |_, _, _| {}, cx);
                    })
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Starts a new task from the whole conversation of `task`, and shows it.
    pub fn fork(&mut self, task: &str, cx: &mut Context<Self>) {
        self.fork_turns(task, None, cx);
    }

    /// Copies `task`'s conversation up to its first `turns` turns (all without) into a new task and shows it.
    pub fn fork_turns(&mut self, task: &str, turns: Option<u32>, cx: &mut Context<Self>) {
        let task = task.to_owned();
        let call = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::agent::agent_fork(&host, &w, task, turns).await });
        self.after(
            call,
            |this, task, cx| {
                let id = task.id.clone();
                if this.task(&id).is_none() {
                    this.tasks.insert(0, task);
                }
                this.select(Some(id), cx);
            },
            cx,
        );
    }

    pub fn unarchive(&mut self, task: &str, cx: &mut Context<Self>) {
        let task = task.to_owned();
        let call = self.backend.call(cx, move |host, w| async move { ops::agent::agent_unarchive(&host, &w, task) });
        self.after(call, |_, _, _| {}, cx);
    }

    /// Asks, then deletes `task`; a worktree task can take its worktree folder with it.
    pub fn delete(&mut self, task: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(t) = self.task(task) else { return };
        if t.isolation != Isolation::Worktree {
            return self.confirm_delete(task, None, Vec::new(), window, cx);
        }
        let id = task.to_owned();
        let call = self.backend.call(cx, move |host, w| async move {
            let files = ops::agent::agent_worktree_removal_preview(&host, &w, id.clone()).await?;
            let commits = ops::agent::agent_worktree_commits(&host, &w, id).await.unwrap_or_default();
            Ok((files, commits))
        });
        let (found, unavailable) = (task.to_owned(), task.to_owned());
        self.after_or(
            call,
            move |this, (files, commits), window, cx| this.confirm_delete(&found, Some(files), commits, window, cx),
            move |this, window, cx| this.confirm_delete(&unavailable, None, Vec::new(), window, cx),
            window,
            cx,
        );
    }

    fn confirm_delete(
        &mut self,
        task: &str,
        files: Option<Vec<String>>,
        commits: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlay.read(cx).is_open() {
            return;
        }
        let Some(t) = self.task(task).cloned() else { return };
        let worktree = t.isolation == Isolation::Worktree;
        // Removal sends the listed files back: the host refuses it when they changed meanwhile.
        let can_remove =
            worktree && files.is_some() && (t.comparison.is_none() || (!super::busy(&t) && t.background.is_empty()));
        let body = if worktree {
            let mut text = crate::locale::messages(
                "Delete \u{201c}{name}\u{201d}? Delete keeps the branch {branch} and the worktree folder.",
                &[("name", &t.title), ("branch", &t.branch.clone().unwrap_or_default())],
            );
            if t.comparison.is_some() && files.is_some() && !can_remove {
                text.push_str(&format!(
                    "\n\n{}",
                    crate::locale::text("Stop this attempt before removing its worktree folder.")
                ));
            } else if let Some(files) = files.clone() {
                text.push_str(&format!(
                    "\n\n{}",
                    crate::locale::text("Delete with Worktree removes the entire folder, including ignored files.")
                ));
                if !commits.is_empty() {
                    text.push_str(&format!("\n\n{}", crate::locale::text("Commits that stay on the branch")));
                    for commit in &commits {
                        text.push_str("\n• ");
                        text.push_str(&commit.replace(['\r', '\n'], " "));
                    }
                }
                if !files.is_empty() {
                    text.push_str(&format!(
                        "\n\n{}",
                        crate::locale::text("Uncommitted, untracked and ignored files that will be lost")
                    ));
                    for file in files {
                        text.push_str("\n• ");
                        text.push_str(&file.replace(['\r', '\n'], " "));
                    }
                }
            } else {
                text.push_str(&format!(
                    "\n\n{}",
                    crate::locale::text("Could not check the worktree for changes. Its folder will be kept.")
                ));
            }
            text
        } else {
            crate::locale::message("Delete \u{201c}{name}\u{201d}? Files it changed are kept.", "name", &t.title)
        };
        let provider = self.providers.iter().find(|p| p.id == t.provider).and_then(|p| p.base.as_deref());
        let records = matches!(provider.unwrap_or(&t.provider), "claude" | "codex" | "copilot");
        let delete_session = std::rc::Rc::new(std::cell::Cell::new(false));
        let run = |remove_worktree: bool| {
            let delete_session = delete_session.clone();
            let (panel, id) = (cx.entity(), t.id.clone());
            let listed = files.clone().filter(|_| remove_worktree);
            move |_: Option<String>, _: &mut Window, cx: &mut App| {
                let delete_session = delete_session.get();
                panel.update(cx, |this, cx| {
                    let call = this.backend.call(cx, move |host, w| async move {
                        ops::agent::agent_delete(&host, &w, id, listed, delete_session).await
                    });
                    this.after(call, |_, _, _| {}, cx);
                })
            }
        };
        let mut choices: Vec<Choice> = delete_choices(worktree)
            .into_iter()
            .filter(|(_, remove, _)| !remove || can_remove)
            .map(|(label, remove, primary)| Choice::new(label, run(remove)).danger().primary_if(primary))
            .collect();
        choices.push(Choice::cancel());
        let prompt = Prompt { title: "Delete Agent Task".into(), body, input: None, choices };
        self.overlay.update(cx, |o, cx| {
            if records {
                let label = "Also move the agent's own session history to the Trash";
                o.ask_with_option(prompt, label, delete_session, window, cx)
            } else {
                o.ask(prompt, window, cx)
            }
        });
    }

    /// Copies the agent's own id of `task`'s session, which its CLI resumes it by.
    pub fn copy_session_id(&mut self, task: &str, cx: &mut Context<Self>) {
        let task = task.to_owned();
        let call = self.backend.call(cx, move |host, w| async move { ops::agent::agent_session_id(&host, &w, task) });
        self.after(
            call,
            |this, id, cx| {
                let text = match id {
                    Some(id) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(id.clone()));
                        crate::locale::message("Copied {text}", "text", &id)
                    }
                    None => crate::locale::text("The agent has not started this session yet").to_string(),
                };
                this.overlay.update(cx, |o, cx| o.notify_with(crate::prompt::Level::Info, text, Vec::new(), cx));
            },
            cx,
        );
    }

    /// Marks `task` unread, or read when it is.
    pub fn toggle_read(&mut self, task: &str, cx: &mut Context<Self>) {
        let Some(t) = self.task(task).cloned() else { return };
        if self.is_unread(&t) {
            self.marked_unread.remove(task);
            if t.unread {
                let id = t.id.clone();
                self.backend
                    .call(cx, move |host, w| async move { ops::agent::agent_mark_read(&host, &w, id).await })
                    .detach();
            }
        } else {
            self.marked_unread.insert(t.id);
        }
        self.update_counts(cx);
        cx.notify();
    }

    /// Runs the menu item `item` on `task`.
    pub fn task_command(&mut self, task: &str, item: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        match item {
            OPEN => self.select(Some(task.to_owned()), cx),
            RENAME => self.rename(task, window, cx),
            FORK => self.fork(task, cx),
            READ => self.toggle_read(task, cx),
            ARCHIVE => self.archive(task, cx),
            UNARCHIVE => self.unarchive(task, cx),
            DELETE => self.delete(task, window, cx),
            COPY_SESSION => self.copy_session_id(task, cx),
            EXPORT => self.export_markdown(task, cx),
            IN_EDITOR => cx.emit(AgentPanelEvent::OpenInEditor { task: task.to_owned() }),
            AUTOMATION | TOGGLE_SCHEDULE => {
                let Some(id) = self.task(task).and_then(|t| t.automation.as_ref()).map(|a| a.automation_id.clone())
                else {
                    return;
                };
                match self.automation_active(&id) {
                    Some(active) if item == TOGGLE_SCHEDULE => self.automation_set_enabled(&id, !active, cx),
                    Some(_) => self.automation_show(&id, window, cx),
                    None => {}
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn menu_rows(&self, task: &AgentTask) -> Vec<ctxpop::Row> {
        let archived = task.status == AgentStatus::Archived;
        let idle = !matches!(task.status, AgentStatus::Starting | AgentStatus::Running | AgentStatus::NeedsInput);
        let mut rows = vec![
            ctxpop::Row::item(OPEN, "Open"),
            ctxpop::Row::item(IN_EDITOR, "Open in Editor").when(!archived),
            ctxpop::Row::item(RENAME, "Rename\u{2026}").hint("F2"),
            ctxpop::Row::item(COPY_SESSION, "Copy Session ID"),
            ctxpop::Row::item(EXPORT, "Export as Markdown\u{2026}"),
            ctxpop::Row::item(FORK, "Fork").when(!archived),
            ctxpop::Row::item(READ, if self.is_unread(task) { "Mark as Read" } else { "Mark as Unread" }),
            ctxpop::Row::Sep,
            if archived {
                ctxpop::Row::item(UNARCHIVE, "Unarchive")
            } else {
                ctxpop::Row::item(ARCHIVE, "Archive").when(idle)
            },
            ctxpop::Row::item(DELETE, "Delete\u{2026}").hint("Delete").when(idle),
        ];
        // The automation this run belongs to, while it exists.
        if let Some(active) = task.automation.as_ref().and_then(|a| self.automation_active(&a.automation_id)) {
            let toggle = if active { "Pause Schedule" } else { "Resume Schedule" };
            let own = [
                ctxpop::Row::item(AUTOMATION, "Open Automation"),
                ctxpop::Row::item(TOGGLE_SCHEDULE, toggle),
                ctxpop::Row::Sep,
            ];
            rows.splice(2..2, own);
        }
        rows
    }

    fn task_row(&self, task: &AgentTask, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let id = task.id.clone();
        let selector = format!("agent-task-{}", task.id);
        let status_color = match task.status {
            AgentStatus::Failed | AgentStatus::Limited => p.danger,
            AgentStatus::NeedsInput => p.warning,
            AgentStatus::Running | AgentStatus::Starting => p.accent,
            _ => p.fg_muted,
        };
        let provider =
            self.providers.iter().find(|pr| pr.id == task.provider).map_or(task.provider.as_str(), |pr| &pr.name);
        let folder = task.branch.clone().or_else(|| {
            let root = task.project_root.as_ref().unwrap_or(&task.cwd);
            root.0.file_name().map(|n| n.to_string_lossy().into_owned())
        });
        let current = self.cursor.as_deref() == Some(&task.id);
        let unread = self.is_unread(task);
        let menu_id = task.id.clone();
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .gap_0p5()
            .px_3()
            .py_1p5()
            .cursor_pointer()
            .when(current, |d| d.bg(p.selected_inactive))
            .hover(|d| d.bg(p.hover))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(p.fg_strong)
                            .child(organize::display_title(task).to_owned()),
                    )
                    .when_some(task.automation.as_ref(), |d, meta| {
                        let marker = format!("agent-task-automation-{}", task.id);
                        // The snapshot is read on its own: until then nothing is known to be deleted.
                        let detached = matches!(self.automation_snapshot, Some(Ok(_)))
                            && self.automation_active(&meta.automation_id).is_none();
                        let named = organize::display_title(task) != meta.automation_name;
                        let run = if named {
                            format!("{} #{}", meta.automation_name, meta.run_number)
                        } else {
                            format!("#{}", meta.run_number)
                        };
                        d.child(
                            div()
                                .debug_selector(move || marker)
                                .min_w_0()
                                .max_w(px(160.))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_secondary)
                                .when(organize::section_of(task) != Group::Automated, |d| {
                                    d.child(crate::icons::icon("clock", px(12.), cx))
                                })
                                .child(div().min_w_0().truncate().child(run))
                                .when(detached, |d| d.child(div().flex_none().child(crate::locale::text("Detached")))),
                        )
                    })
                    .when(unread, |d| {
                        let dot = format!("agent-unread-{}", task.id);
                        d.child(div().debug_selector(move || dot).size(px(6.)).rounded_full().bg(p.accent))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .text_size(metrics::fs_small())
                    .child(div().text_color(status_color).child(status_label(task)))
                    .child(div().text_color(p.fg_muted).child(provider.to_owned()))
                    .children(folder.map(|f| div().min_w_0().truncate().text_color(p.fg_muted).child(f))),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.cursor = Some(id.clone());
                this.select(Some(id.clone()), cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.cursor = Some(menu_id.clone());
                    this.menu = Some((menu_id.clone(), e.position));
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// The search box, the sections and the context menu of the task list.
    pub(super) fn task_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let query = self.search.read(cx).value().to_string();
        let tasks = self.tasks.clone();
        let sections = organize::sections(&tasks, &query);
        let mut rows: Vec<AnyElement> = Vec::new();
        for (group, members) in &sections {
            let folded = *group == Group::Archived && !self.show_archived;
            let header = format!("agent-group-{}", group.id());
            rows.push(
                div()
                    .id(SharedString::from(header.clone()))
                    .debug_selector(move || header)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .pt_2()
                    .pb_0p5()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .when(*group == Group::Archived, |d| {
                        d.cursor_pointer()
                            .child(crate::icons::icon(
                                if folded { "chevron-right" } else { "chevron-down" },
                                px(12.),
                                cx,
                            ))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_archived = !this.show_archived;
                                cx.notify();
                            }))
                    })
                    .when(*group == Group::Automated, |d| d.child(crate::icons::icon("clock", px(12.), cx)))
                    .child(format!("{} \u{b7} {}", crate::locale::text(group.label()), members.len()))
                    .when(*group == Group::Interrupted, |d| {
                        d.child(div().flex_1()).child(
                            Button::new("agent-resume-all")
                                .debug_selector(|| "agent-resume-all".into())
                                .xsmall()
                                .ghost()
                                .label("Resume All")
                                .on_click(cx.listener(|this, _, _, cx| this.resume_all(cx))),
                        )
                    })
                    .into_any_element(),
            );
            if !folded {
                rows.extend(members.iter().map(|t| self.task_row(t, cx)));
            }
        }
        let empty = if self.tasks.is_empty() {
            Some("No tasks yet. Describe one below to start.")
        } else if sections.is_empty() {
            Some("No tasks match.")
        } else {
            None
        };
        let menu = self.menu.clone().and_then(|(id, at)| {
            let task = self.task(&id)?.clone();
            let rows = self.menu_rows(&task);
            let (pick, close) = (cx.entity(), cx.entity());
            let menu = ctxpop::menu(
                "agent-task-menu",
                at,
                &rows,
                move |item| {
                    let (panel, id) = (pick.clone(), id.clone());
                    Box::new(move |_, window, cx| panel.update(cx, |this, cx| this.task_command(&id, item, window, cx)))
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify()
                    })
                },
                cx,
            );
            Some(menu.into_any_element())
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .debug_selector(|| "agent-search".into())
                    .px_2()
                    .py_1()
                    .child(gpui_kit::component::input::Input::new(&self.search).cleanable(true)),
            )
            .child(
                div()
                    .id("agent-tasks")
                    .key_context("AgentTasks")
                    .track_focus(&self.list_focus)
                    .on_action(cx.listener(|this, _: &super::TaskUp, _, cx| this.move_cursor(false, cx)))
                    .on_action(cx.listener(|this, _: &super::TaskDown, _, cx| this.move_cursor(true, cx)))
                    .on_action(cx.listener(|this, _: &super::OpenTask, _, cx| {
                        if let Some(id) = this.cursor.clone() {
                            this.select(Some(id), cx)
                        }
                    }))
                    .on_action(cx.listener(|this, _: &super::RenameTask, window, cx| {
                        if let Some(id) = this.cursor.clone() {
                            this.rename(&id, window, cx)
                        }
                    }))
                    .on_action(cx.listener(|this, _: &super::DeleteTask, window, cx| {
                        if let Some(id) =
                            this.cursor.clone().filter(|id| this.task(id).is_some_and(|t| !super::busy(t)))
                        {
                            this.delete(&id, window, cx)
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| window.focus(&this.list_focus, cx)),
                    )
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(empty.map(|text| div().p_3().text_color(p.fg_muted).child(crate::locale::text(text))))
                    .children(rows),
            )
            .children(menu)
            .into_any_element()
    }
}

/// The Delete choices of a task, as (label, whether it removes the worktree, whether it is the default). For a worktree
/// task keeping the worktree is the default: removing it loses what was not committed there.
pub fn delete_choices(worktree: bool) -> Vec<(&'static str, bool, bool)> {
    if worktree {
        vec![("Delete", false, true), ("Delete with Worktree", true, false)]
    } else {
        vec![("Delete", false, false)]
    }
}

#[cfg(test)]
mod delete_tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn deleting_a_worktree_task_keeps_its_worktree_by_default() {
        let choices = delete_choices(true);
        let default = choices.iter().find(|c| c.2).unwrap();
        assert!(!default.1, "the default keeps the worktree: {choices:?}");
        assert!(choices.iter().any(|c| c.1), "removing it stays a choice");
    }
}
