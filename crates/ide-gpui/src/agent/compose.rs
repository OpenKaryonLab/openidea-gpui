//! The composer's behaviour beyond typing (`Composer.tsx`, `ConfigPickers.tsx`, `SessionComposer.tsx`): `/` and `@`
//! completion, the session's model, mode and effort, a new task's worktree and base branch, `!` shell commands, the
//! queue of messages sent during a turn, and recalling sent messages.

use super::composer::{self, token_at};
use super::{AgentPanel, Picker};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{
    AgentCommand, AgentConfigChoice, AgentConfigOption, AgentModelCatalog, AgentPrompt, AgentStatus, Isolation,
    NewAgentTask,
};
use ide_core::RequestId;
use ide_host::ops;
use std::path::PathBuf;

/// What the empty composer says.
pub(super) const HINT: &str = "Ask the agent, or describe a task\u{2026}";

/// Most files an `@` completion lists.
const FILE_LIMIT: u32 = 12;

/// The completion list under the caret.
pub struct Completion {
    /// `/` or `@`.
    pub sigil: char,
    /// The byte the token starts at (its sigil).
    pub start: usize,
    pub items: Vec<CompletionItem>,
    /// The highlighted item.
    pub at: usize,
}

#[derive(Clone)]
pub struct CompletionItem {
    pub label: String,
    pub detail: String,
    /// What replaces the token.
    pub insert: String,
    /// The file an `@` item references.
    pub file: Option<PathBuf>,
}

/// The agent (and task) a list of `/` commands is of.
pub type CommandsKey = (String, Option<String>);

/// The session settings the composer offers pickers for, by ACP category, in this order.
const SETTINGS: [&str; 3] = ["model", "mode", "thought_level"];

impl AgentPanel {
    /// The text changed: the completion follows the token at the caret.
    pub(super) fn composer_changed(&mut self, cx: &mut Context<Self>) {
        let (text, caret) = {
            let c = self.composer.read(cx);
            (c.value().to_string(), c.cursor())
        };
        if self.recall.is_some_and(|i| self.sent.get(i) != Some(&text)) {
            self.recall = None;
        }
        // Every edit makes the answers still on their way stale, also one that leaves no token.
        self.completion_seq += 1;
        let seq = self.completion_seq;
        let Some((sigil, start, query)) = token_at(&text, caret) else {
            if self.completion.take().is_some() {
                cx.notify();
            }
            return;
        };
        let query = query.to_owned();
        match sigil {
            '/' => self.complete_commands(start, query, seq, cx),
            _ => self.complete_files(start, query, seq, cx),
        }
    }

    fn complete_commands(&mut self, start: usize, query: String, seq: u64, cx: &mut Context<Self>) {
        let Some(provider) = self.selected_task().map(|t| t.provider.clone()).or(self.provider.clone()) else { return };
        let key = (provider.clone(), self.selected.clone());
        if let Some((have, commands)) = &self.commands
            && *have == key
        {
            let items = command_items(commands, &query);
            self.show_completion('/', start, items, cx);
            return;
        }
        let task = self.selected.clone();
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_commands(&host, &w, provider, task).await });
        self.after(
            call,
            move |this, commands: Vec<AgentCommand>, cx| {
                let commands =
                    if key.1.is_some() { super::automations::with_schedule_commands(commands) } else { commands };
                let items = command_items(&commands, &query);
                this.commands = Some((key, commands));
                if this.completion_seq == seq {
                    this.show_completion('/', start, items, cx);
                }
            },
            cx,
        );
    }

    fn complete_files(&mut self, start: usize, query: String, seq: u64, cx: &mut Context<Self>) {
        self.files_unfound = Some(seq);
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::nav::find_files(&host, &w, query, FILE_LIMIT).await });
        #[cfg(feature = "test-support")]
        let call = match self.file_completion_gate.take() {
            Some((ready, release)) => cx.spawn(async move |_, _| {
                let result = call.await;
                ready.send(()).ok();
                release.await.ok();
                result
            }),
            None => call,
        };
        self.after(
            call,
            move |this, found: Vec<ide_index::FileMatch>, cx| {
                if this.completion_seq != seq {
                    return;
                }
                let cwd = this.cwd();
                let items: Vec<_> = found
                    .into_iter()
                    .filter_map(|f| {
                        let name = f.path.0.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let file = match &cwd {
                            Some(cwd) => Some(cwd.join(&f.rel_path)).filter(|p| p.is_file())?,
                            None => f.path.0,
                        };
                        Some(CompletionItem {
                            label: name,
                            detail: f.rel_path.clone(),
                            insert: format!("@{} ", f.rel_path),
                            file: Some(file),
                        })
                    })
                    .collect();
                if !items.is_empty() {
                    this.files_unfound = None;
                }
                this.show_completion('@', start, items, cx);
            },
            cx,
        );
    }

    /// The index is complete: a file search that found nothing is made again, unless the list was closed since.
    pub(super) fn files_indexed(&mut self, cx: &mut Context<Self>) {
        if self.files_unfound.take() == Some(self.completion_seq) {
            self.composer_changed(cx);
        }
    }

    fn show_completion(&mut self, sigil: char, start: usize, items: Vec<CompletionItem>, cx: &mut Context<Self>) {
        self.completion = (!items.is_empty()).then_some(Completion { sigil, start, items, at: 0 });
        cx.notify();
    }

    pub fn move_completion(&mut self, down: bool, cx: &mut Context<Self>) {
        let Some(c) = &mut self.completion else { return };
        let n = c.items.len();
        c.at = if down { (c.at + 1) % n } else { (c.at + n - 1) % n };
        cx.notify();
    }

    pub fn cancel_completion(&mut self, cx: &mut Context<Self>) {
        self.completion_seq += 1;
        self.completion = None;
        cx.notify();
    }

    /// Puts the highlighted completion (or item `index`) in place of the token; a file also becomes a reference chip.
    pub fn accept_completion(&mut self, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(c) = self.completion.take() else { return };
        let Some(item) = c.items.get(index.unwrap_or(c.at)).cloned() else { return };
        // The token it completes must still be at the caret.
        let still = {
            let state = self.composer.read(cx);
            token_at(&state.value(), state.cursor())
                .is_some_and(|(sigil, start, _)| sigil == c.sigil && start == c.start)
        };
        if !still {
            cx.notify();
            return;
        }
        self.composer.update(cx, |state, cx| {
            let caret = state.cursor();
            state.set_selected_range(c.start..caret, cx);
            state.replace(item.insert.clone(), window, cx);
            state.focus(window, cx);
        });
        if let Some(file) = item.file
            && !self.files.contains(&file)
        {
            self.files.push(file);
        }
        cx.notify();
    }

    /// The next message the shown task's agent suggests, while the composer is empty.
    pub fn suggestion(&self, cx: &App) -> Option<String> {
        let task = self.selected_task().filter(|t| t.status != AgentStatus::Archived)?;
        let first = task.prompt_suggestions.first()?;
        self.composer.read(cx).value().is_empty().then(|| first.clone())
    }

    /// The suggestion in place of the empty composer's hint.
    pub(super) fn show_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.suggestion(cx);
        if next == self.suggested {
            return;
        }
        let hint = match &next {
            Some(text) => crate::locale::message("{suggestion} (Tab to accept)", "suggestion", text),
            None => crate::locale::text(HINT).to_string(),
        };
        self.suggested = next;
        self.composer.update(cx, |state, cx| state.set_placeholder(hint, window, cx));
    }

    /// Tab in the empty composer: the suggested message becomes its text, to edit or send.
    pub fn accept_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.suggestion(cx) else { return };
        self.composer.update(cx, |state, cx| state.replace(text, window, cx));
        cx.notify();
    }

    /// Up / Down in an empty composer: the messages sent before, newest first.
    pub fn recall(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.sent.is_empty() {
            return;
        }
        let next = match (self.recall, back) {
            (None, true) => Some(self.sent.len() - 1),
            (None, false) => return,
            (Some(i), true) => Some(i.saturating_sub(1)),
            (Some(i), false) if i + 1 < self.sent.len() => Some(i + 1),
            (Some(_), false) => None,
        };
        let text = next.and_then(|i| self.sent.get(i)).cloned().unwrap_or_default();
        self.composer.update(cx, |c, cx| c.set_value(text, window, cx));
        self.recall = next;
        cx.notify();
    }

    /// Whether Up / Down in the composer recall messages rather than move the caret.
    pub(super) fn recalling(&self, cx: &App) -> bool {
        let text = self.composer.read(cx).value();
        text.is_empty() || self.recall.is_some_and(|i| self.sent.get(i).is_some_and(|s| s.as_str() == text.as_ref()))
    }

    /// The settings the next message goes with: the shown task's, or for a new task the agent's catalog with the
    /// choices made so far.
    pub fn config_options(&self) -> Vec<AgentConfigOption> {
        let shown = match self.selected_task() {
            Some(task) => Some(task.config.clone()),
            None => {
                self.catalog.as_ref().filter(|c| Some(&c.provider) == self.provider.as_ref()).map(|c| c.config.clone())
            }
        };
        let mut options = shown.unwrap_or_default();
        if let Some(typed) = self.typed_models().filter(|_| self.selected.is_some() || self.catalog.is_some()) {
            super::typed::with_typed(&mut options, typed);
        }
        if self.selected.is_none() {
            for o in &mut options {
                if let Some(v) = self.new_config.get(&o.id) {
                    o.current = Some(v.clone());
                }
            }
        }
        let takes_id = self.typed_models().is_some();
        let rank = |o: &AgentConfigOption| {
            // Switches follow the lists.
            let switch = (o.boolean == Some(true)).then_some(SETTINGS.len());
            SETTINGS.iter().position(|c| o.category.as_deref() == Some(c)).or(switch)
        };
        let mut shown: Vec<_> = options
            .into_iter()
            .filter(|o| {
                rank(o).is_some() && (!o.values.is_empty() || takes_id && o.category.as_deref() == Some("model"))
            })
            .collect();
        shown.sort_by_key(|o| rank(o));
        shown
    }

    /// Sets `option` to `value`: on the shown task's session, or for the next new task.
    pub fn choose_config(&mut self, option: &str, value: String, cx: &mut Context<Self>) {
        self.picker = None;
        match self.selected.clone() {
            Some(task) => {
                let option = option.to_owned();
                let call = self.backend.call_trusted(cx, move |host, w| async move {
                    ops::agent::agent_set_config(&host, &w, task, option, value).await
                });
                self.after(call, |_, _, _| {}, cx);
            }
            None => {
                self.new_config.insert(option.to_owned(), value);
                self.remember_new_task(cx);
            }
        }
        cx.notify();
    }

    /// Alt+T: the next thinking effort.
    pub fn cycle_effort(&mut self, cx: &mut Context<Self>) {
        let Some(option) = self.config_options().into_iter().find(|o| o.category.as_deref() == Some("thought_level"))
        else {
            return;
        };
        let values: Vec<String> = option.values.iter().map(|v| v.value.clone()).collect();
        if let Some(next) = composer::cycle(&values, option.current.as_deref()).cloned() {
            self.choose_config(&option.id, next, cx);
        }
    }

    /// Reads the model catalog of the agent new tasks start with.
    pub fn load_catalog(&mut self, cx: &mut Context<Self>) {
        let Some(provider) = self.provider.clone() else { return };
        if self.catalog_for.as_ref() == Some(&provider) || self.catalog.as_ref().is_some_and(|c| c.provider == provider)
        {
            return;
        }
        self.catalog_for = Some(provider.clone());
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_refresh_models(&host, &w, provider, false, None).await
        });
        self.after(
            call,
            |this, catalog: AgentModelCatalog, cx| {
                // The event with the finished catalog can overtake this answer, which would undo it.
                if this.catalog.as_ref().is_none_or(|c| c.provider != catalog.provider) {
                    this.set_catalog(catalog, cx)
                }
            },
            cx,
        );
    }

    pub(super) fn set_catalog(&mut self, catalog: AgentModelCatalog, cx: &mut Context<Self>) {
        self.automation_catalog(&catalog, cx);
        if self.provider.as_ref() == Some(&catalog.provider) {
            // A remembered choice the agent no longer offers is dropped.
            let typed = self.typed_models().map(<[String]>::to_vec).unwrap_or_default();
            self.new_config.retain(|id, value| {
                if id == "model" && typed.contains(value) {
                    return true;
                }
                catalog.config.iter().any(|o| o.id == *id && o.values.iter().any(|v| v.value == *value))
            });
            self.catalog = Some(catalog);
            cx.notify();
        }
    }

    /// Local or Worktree for the next new task; the branches to start a worktree from are read on the way.
    pub fn set_isolation(&mut self, isolation: Isolation, cx: &mut Context<Self>) {
        self.isolation = isolation;
        if isolation == Isolation::Worktree && self.branches.is_none() {
            let call = self.backend.call(cx, |host, w| async move { ops::vcs::vcs_branches(&host, &w, None).await });
            self.after(
                call,
                |this, branches: Vec<ide_vcs::Branch>, cx| {
                    let mut local: Vec<_> = branches.into_iter().filter(|b| !b.remote).collect();
                    local.sort_by_key(|b| !b.current);
                    this.branches = Some(local.into_iter().map(|b| b.name).collect());
                    cx.notify();
                },
                cx,
            );
        }
        cx.notify();
    }

    /// The request for a new task with the settings chosen for it; they stay until [`Self::new_task_created`], so a
    /// creation that fails leaves them for the retry.
    pub(super) fn new_task_request(&self, prompt: AgentPrompt, provider: String, idle: bool) -> NewAgentTask {
        NewAgentTask {
            prompt,
            provider,
            config: self
                .new_config
                .iter()
                .map(|(id, value)| AgentConfigChoice { id: id.clone(), value: value.clone() })
                .collect(),
            isolation: self.isolation,
            base: (self.isolation == Isolation::Worktree).then(|| self.base.clone()).flatten(),
            skill_overrides: self.new_skills.clone(),
            memory_overrides: Some(self.new_memory.clone()).filter(|m| !m.is_empty()),
            mcp_overrides: self.new_mcp.clone(),
            idle,
            ..Default::default()
        }
    }

    /// The next new task starts without the created task's overrides; the agent's settings stay as they were chosen.
    pub(super) fn new_task_created(&mut self) {
        self.new_skills.clear();
        self.new_memory = Default::default();
        self.new_mcp.clear();
    }

    /// Runs `!command` in the shown task, or in a new task that starts idle.
    pub(super) fn run_shell(&mut self, command: String, cx: &mut Context<Self>) {
        match self.selected.clone() {
            Some(task) => self.shell_in(task, command, cx),
            None => {
                let Some(provider) = self.provider.clone() else { return };
                let prompt = AgentPrompt { text: format!("!{command}"), ..Default::default() };
                let request = self.new_task_request(prompt, provider, true);
                let create = self
                    .backend
                    .call_trusted(cx, move |host, w| async move { ops::agent::agent_create(&host, &w, request).await });
                self.after(
                    create,
                    move |this, task, cx| {
                        this.new_task_created();
                        let id = task.id.clone();
                        if this.task(&id).is_none() {
                            this.tasks.insert(0, task);
                        }
                        this.select(Some(id.clone()), cx);
                        this.shell_in(id, command, cx);
                    },
                    cx,
                );
            }
        }
    }

    fn shell_in(&mut self, task: String, command: String, cx: &mut Context<Self>) {
        let request = RequestId::next();
        self.shell.insert(task.clone(), request);
        let key = task.clone();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_shell(&host, &w, task, command, request).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if this.shell.get(&key) == Some(&request) {
                    this.shell.remove(&key);
                }
                if let Err(e) = result {
                    this.error = Some(e.message);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn stop_shell(&mut self, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        if let Some(request) = self.shell.remove(&task) {
            self.backend
                .call(cx, move |host, _| async move {
                    ops::project::cancel_request(&host, request);
                    Ok(())
                })
                .detach();
            cx.notify();
        }
    }

    pub fn send_queued_now(&mut self, queued: String, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_send_queued_now(&host, &w, task, queued).await
        });
        self.after(call, |_, _, _| {}, cx);
    }

    pub fn unqueue(&mut self, queued: String, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let call =
            self.backend.call(cx, move |host, w| async move { ops::agent::agent_unqueue(&host, &w, task, queued) });
        self.after(call, |_, _, _| {}, cx);
    }

    /// The completion list above the composer.
    pub(super) fn completion_list(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.completion.as_ref()?;
        let p = *theme::palette(cx);
        let rows = c.items.iter().enumerate().map(|(i, item)| {
            let selector = format!("agent-completion-{i}");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_0p5()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(i == c.at, |d| d.bg(p.selected))
                .hover(|d| d.bg(p.hover))
                .child(div().flex_none().text_color(p.fg_strong).child(item.label.clone()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(item.detail.clone()),
                )
                .on_click(cx.listener(move |this, _, window, cx| this.accept_completion(Some(i), window, cx)))
        });
        Some(
            div()
                .id("agent-completion")
                .debug_selector(|| "agent-completion".into())
                .max_h(px(220.))
                .overflow_y_scroll()
                .p_1()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border_popup)
                .bg(p.popup)
                .children(rows)
                .into_any_element(),
        )
    }

    /// Messages sent during the turn: those the agent has yet to take into it, then those waiting for it to end.
    pub(super) fn queue_rows(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let task = self.selected_task()?;
        if task.queue.is_empty() && task.steering.is_empty() {
            return None;
        }
        let p = *theme::palette(cx);
        let rows = task.steering.iter().chain(&task.queue).enumerate().map(|(i, q)| {
            let waiting = i < task.steering.len();
            let (now, remove) = (q.id.clone(), q.id.clone());
            div()
                .debug_selector(move || format!("agent-queued-{i}"))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .when(waiting, |d| {
                    d.child(
                        div()
                            .id(SharedString::from(format!("agent-queued-waiting-{i}")))
                            .debug_selector(move || format!("agent-queued-waiting-{i}"))
                            .flex_none()
                            .child(crate::icons::icon("clock", metrics::fs_small(), cx))
                            .tooltip(theme::tooltip(crate::locale::text("Waiting for the agent to pick it up"))),
                    )
                })
                .child(div().flex_1().min_w_0().truncate().text_color(p.fg).child(q.prompt.text.clone()))
                .child(
                    Button::new(SharedString::from(format!("agent-queued-now-{i}")))
                        .debug_selector(move || format!("agent-queued-now-{i}"))
                        .xsmall()
                        .ghost()
                        .label("Send Now")
                        .on_click(cx.listener(move |this, _, _, cx| this.send_queued_now(now.clone(), cx))),
                )
                .when(!waiting, |d| {
                    d.child(
                        Button::new(SharedString::from(format!("agent-queued-remove-{i}")))
                            .debug_selector(move || format!("agent-queued-remove-{i}"))
                            .xsmall()
                            .ghost()
                            .label("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| this.unqueue(remove.clone(), cx))),
                    )
                })
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child("Queued"))
                .children(rows)
                .into_any_element(),
        )
    }

    /// The model, mode and effort pickers, and for a new task Local / Worktree with its base branch.
    pub(super) fn settings_row(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = self
            .config_options()
            .iter()
            .enumerate()
            .map(|(i, o)| {
                let current = o.current.as_deref();
                let name = o
                    .values
                    .iter()
                    .find(|v| Some(v.value.as_str()) == current)
                    .map_or_else(|| current.unwrap_or(&o.name).to_owned(), |v| v.name.clone());
                if o.boolean == Some(true) {
                    let on = current == Some("true");
                    let selector = format!("agent-config-{}", o.id);
                    let state = crate::locale::text(if on { "On" } else { "Off" });
                    let id = o.id.clone();
                    return Button::new(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .small()
                        .ghost()
                        .selected(on)
                        .label(format!("{}: {state}", crate::locale::text(&o.name)))
                        .tooltip(crate::locale::text(o.description.as_deref().unwrap_or(&o.name)))
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_config(&id, (!on).to_string(), cx)))
                        .into_any_element();
                }
                let category = o.category.clone().unwrap_or_default();
                Button::new(SharedString::from(format!("agent-config-{category}")))
                    .debug_selector(move || format!("agent-config-{category}"))
                    .small()
                    .ghost()
                    .label(format!("{name} \u{25be}"))
                    .tooltip(o.name.clone())
                    .on_click(cx.listener(move |this, _, window, cx| this.open_config_picker(i, window, cx)))
                    .into_any_element()
            })
            .collect();
        if self.selected.is_none() {
            let worktree = self.isolation == Isolation::Worktree;
            out.push(
                Button::new("agent-isolation")
                    .debug_selector(|| "agent-isolation".into())
                    .small()
                    .ghost()
                    .label(if worktree { "Worktree" } else { "Local" })
                    .tooltip(if worktree {
                        "The task works in a new git worktree on its own branch"
                    } else {
                        "The task works in the project's own checkout"
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = if worktree { Isolation::Local } else { Isolation::Worktree };
                        this.set_isolation(next, cx);
                        this.remember_new_task(cx);
                    }))
                    .into_any_element(),
            );
            if worktree {
                let base = self.base.clone().or_else(|| self.branches.as_ref().and_then(|b| b.first().cloned()));
                out.push(
                    Button::new("agent-base")
                        .debug_selector(|| "agent-base".into())
                        .small()
                        .ghost()
                        .label(format!("from {} \u{25be}", base.unwrap_or_else(|| "current branch".into())))
                        .disabled(self.branches.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Picker::Branch, cx)))
                        .into_any_element(),
                );
            }
        }
        out
    }
}

fn command_items(commands: &[AgentCommand], query: &str) -> Vec<CompletionItem> {
    composer::command_matches(commands, query)
        .into_iter()
        .map(|c| CompletionItem {
            label: format!("/{}", c.name),
            detail: match &c.hint {
                Some(hint) if c.description.is_empty() => hint.clone(),
                Some(hint) => format!("{} \u{b7} {hint}", c.description),
                None => c.description.clone(),
            },
            insert: format!("/{} ", c.name),
            file: None,
        })
        .collect()
}
