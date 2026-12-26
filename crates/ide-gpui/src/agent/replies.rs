//! Actions on a conversation's messages (`AgentReply.tsx`, `replyActions.ts`): a reply is copied as Markdown, quoted
//! into the composer, regenerated or forked into a new task; a sent message is copied or rolled back to.

use super::{AgentPanel, busy};
use crate::ctxpop;
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{AgentEntry, AgentPrompt, AgentStatus, AgentTask};
use ide_host::ops;
use std::collections::HashMap;
use std::time::Duration;

/// The turn an agent reply answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplyTurn {
    pub turn: u32,
    /// The entry of the message that started the turn.
    pub prompt: usize,
    /// A message joined the turn while it ran.
    pub steered: bool,
}

/// The last non-empty agent reply of each turn, by entry index.
pub fn reply_turns(entries: &[AgentEntry]) -> HashMap<usize, ReplyTurn> {
    let mut out = HashMap::new();
    let mut current: Option<ReplyTurn> = None;
    let mut previous = None;
    let mut turn = 0;
    for (i, entry) in entries.iter().enumerate() {
        match entry {
            AgentEntry::User { steered: false, .. } => {
                current = Some(ReplyTurn { turn, prompt: i, steered: false });
                turn += 1;
                previous = None;
            }
            AgentEntry::User { steered: true, .. } => {
                if let Some(c) = current.as_mut() {
                    c.steered = true;
                    if let Some(at) = previous {
                        out.insert(at, *c);
                    }
                }
            }
            AgentEntry::Agent { text, .. } if !text.trim().is_empty() => {
                let Some(c) = current else { continue };
                if let Some(at) = previous.take() {
                    out.remove(&at);
                }
                out.insert(i, c);
                previous = Some(i);
            }
            _ => {}
        }
    }
    out
}

/// The turn each sent message (not one that joined a running turn) started, by entry index.
pub fn turn_numbers(entries: &[AgentEntry]) -> HashMap<usize, u32> {
    let mut out = HashMap::new();
    for (i, entry) in entries.iter().enumerate() {
        if let AgentEntry::User { steered: false, .. } = entry {
            out.insert(i, out.len() as u32);
        }
    }
    out
}

/// `text` as a Markdown quote, on its own paragraph.
pub fn quote_text(text: &str) -> String {
    let quoted: Vec<String> =
        text.trim_end().lines().map(|l| if l.is_empty() { ">".to_owned() } else { format!("> {l}") }).collect();
    format!("{}\n\n", quoted.join("\n"))
}

/// `draft` with `text` quoted after it.
pub fn with_quote(draft: &str, text: &str) -> String {
    if draft.trim().is_empty() { quote_text(text) } else { format!("{}\n\n{}", draft.trim_end(), quote_text(text)) }
}

/// What a reply offers beyond Copy and Quote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Operations {
    pub regenerate: bool,
    pub fork: bool,
}

pub fn operations(task: &AgentTask, reply: &ReplyTurn, prompt: &AgentEntry, turn_count: u32) -> Operations {
    let idle = task.status != AgentStatus::Archived && !in_turn(task);
    let latest = reply.turn + 1 == turn_count;
    let caps = &task.capabilities;
    let plain = match prompt {
        AgentEntry::User { text, attachments, images, .. } => {
            !text.trim().is_empty() && attachments.len() == images.len()
        }
        _ => false,
    };
    Operations {
        regenerate: idle && latest && caps.rollback && !reply.steered && plain,
        // While a turn runs, a copy can only stop at a finished one.
        fork: caps.fork
            && task.status != AgentStatus::Archived
            && if idle { caps.rollback || latest } else { caps.rollback && !latest },
    }
}

/// Whether the task's own turn runs or waits; not when only a subagent left at work waits for an answer.
fn in_turn(task: &AgentTask) -> bool {
    busy(task) && !task.turn_ended
}

/// An action on a message of the conversation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageAction {
    Copy,
    Quote,
    Regenerate,
    Fork,
    RollBack,
}

impl MessageAction {
    const ALL: [MessageAction; 5] = [Self::Copy, Self::Quote, Self::Regenerate, Self::Fork, Self::RollBack];

    fn id(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Quote => "quote",
            Self::Regenerate => "regenerate",
            Self::Fork => "fork",
            Self::RollBack => "rollback",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Quote => "quote",
            Self::Regenerate => "refresh",
            Self::Fork => "branch",
            Self::RollBack => "diff-revert",
        }
    }

    fn title(self, reply: bool) -> &'static str {
        match self {
            Self::Copy if reply => "Copy Markdown",
            Self::Copy => "Copy",
            Self::Quote => "Quote Reply",
            Self::Regenerate => "Regenerate Response",
            Self::Fork => "Fork Conversation from Here",
            Self::RollBack => "Roll Back to Here",
        }
    }
}

impl AgentPanel {
    /// The actions entry `index` of the shown task offers, and whether it is an agent reply.
    pub fn message_actions(&self, index: usize) -> (Vec<MessageAction>, bool) {
        let Some(task) = self.selected.as_deref().and_then(|id| self.task(id)) else { return (Vec::new(), false) };
        let Some(entries) = self.entries.get(&task.id) else { return (Vec::new(), false) };
        let archived = task.status == AgentStatus::Archived;
        match entries.get(index) {
            Some(AgentEntry::Agent { text, .. }) if !text.trim().is_empty() => {
                let mut out = vec![MessageAction::Copy];
                if !archived {
                    out.push(MessageAction::Quote);
                }
                if let Some(reply) = reply_turns(entries).get(&index)
                    && let Some(prompt) = entries.get(reply.prompt)
                {
                    let ops = operations(task, reply, prompt, turn_numbers(entries).len() as u32);
                    if ops.regenerate {
                        out.push(MessageAction::Regenerate);
                    }
                    if ops.fork {
                        out.push(MessageAction::Fork);
                    }
                }
                (out, true)
            }
            Some(AgentEntry::User { recovery: Some(_), .. }) => (Vec::new(), false),
            Some(AgentEntry::User { text, steered, .. }) => {
                let mut out = Vec::new();
                if !text.trim().is_empty() {
                    out.push(MessageAction::Copy);
                }
                if !steered && !archived && !in_turn(task) && task.capabilities.rollback {
                    out.push(MessageAction::RollBack);
                }
                (out, false)
            }
            _ => (Vec::new(), false),
        }
    }

    /// Runs `action` on entry `index` of the shown task.
    pub fn message_action(&mut self, index: usize, action: MessageAction, window: &mut Window, cx: &mut Context<Self>) {
        self.message_menu = None;
        let Some(task) = self.selected.clone() else { return };
        let Some(entries) = self.entries.get(&task).cloned() else { return };
        let Some(entry) = entries.get(index).cloned() else { return };
        let text = match &entry {
            AgentEntry::Agent { text, .. } | AgentEntry::User { text, .. } => text.clone(),
            _ => return,
        };
        match action {
            MessageAction::Copy => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.copied = Some(index);
                self._copied = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_secs(2)).await;
                    this.update(cx, |this, cx| {
                        this.copied = None;
                        cx.notify();
                    })
                    .ok();
                }));
            }
            MessageAction::Quote => {
                let draft = self.composer.read(cx).value().to_string();
                let quoted = with_quote(&draft, &text);
                self.composer.update(cx, |c, cx| {
                    c.set_value(quoted, window, cx);
                    c.focus(window, cx);
                });
            }
            MessageAction::Regenerate => {
                let Some(reply) = reply_turns(&entries).get(&index).copied() else { return };
                let Some(AgentEntry::User { text, images, .. }) = entries.get(reply.prompt).cloned() else { return };
                let (title, body, ok) = if reply.turn == 0 {
                    (
                        "Start a Fresh Agent Session",
                        "This clears the entire conversation, puts the files the agent changed back as they were when \
                         the task started, and starts a fresh agent session with this message.",
                        "Start Fresh",
                    )
                } else {
                    (
                        "Regenerate Response",
                        "The files the agent changed since go back to how they were before this message was sent.",
                        "Roll Back",
                    )
                };
                let panel = cx.entity();
                let run = move |_: Option<String>, window: &mut Window, cx: &mut App| {
                    let prompt = AgentPrompt { text, images, ..Default::default() };
                    panel.update(cx, |this, cx| this.rerun(&task, reply.turn, prompt, window, cx))
                };
                self.confirm(title, body, ok, run, window, cx);
            }
            MessageAction::Fork => {
                let Some(reply) = reply_turns(&entries).get(&index).copied() else { return };
                self.fork_turns(&task, Some(reply.turn + 1), cx);
            }
            MessageAction::RollBack => {
                let Some(turn) = turn_numbers(&entries).get(&index).copied() else { return };
                let panel = cx.entity();
                let run = move |_: Option<String>, window: &mut Window, cx: &mut App| {
                    panel.update(cx, |this, cx| this.roll_back(&task, turn, text, window, cx))
                };
                self.confirm(
                    "Roll Back to Here",
                    "This message and the ones after it are removed, and the files the agent changed since go back to \
                     how they were before it was sent. The message returns to the composer.",
                    "Roll Back",
                    run,
                    window,
                    cx,
                );
            }
        }
        cx.notify();
    }

    fn confirm(
        &self,
        title: &str,
        body: &str,
        ok: &'static str,
        run: impl FnOnce(Option<String>, &mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt = Prompt {
            title: title.into(),
            body: body.into(),
            input: None,
            choices: vec![Choice::new(ok, run).danger().primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Drops turn `turn` and the later ones (with the files they changed), then sends `prompt` in their place.
    fn rerun(&mut self, task: &str, turn: u32, prompt: AgentPrompt, window: &mut Window, cx: &mut Context<Self>) {
        let task = task.to_owned();
        let text = prompt.text.clone();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_rollback(&host, &w, task.clone(), turn, true).await?;
            ops::agent::agent_prompt(&host, &w, task, prompt, false).await
        });
        self.after_or(
            call,
            |_, _, _, _| {},
            move |this, window, cx| this.restore_composer(&text, window, cx),
            window,
            cx,
        );
    }

    /// Drops turn `turn` and the later ones (with the files they changed); the message goes back to the composer.
    fn roll_back(&mut self, task: &str, turn: u32, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let task = task.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_rollback(&host, &w, task, turn, true).await
        });
        let fallback = text.clone();
        self.after_or(
            call,
            move |this, prompt: Option<AgentPrompt>, window, cx| {
                this.restore_composer(&prompt.map_or(text, |p| p.text), window, cx)
            },
            move |this, window, cx| this.restore_composer(&fallback, window, cx),
            window,
            cx,
        );
    }

    /// Puts `text` back in the composer above anything typed meanwhile, and focuses it.
    fn restore_composer(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.composer.read(cx).value().to_string();
        let value = if draft.trim().is_empty() { text.to_owned() } else { format!("{text}\n\n{draft}") };
        self.composer.update(cx, |c, cx| {
            c.set_value(value, window, cx);
            c.focus(window, cx);
        });
    }

    /// The hover toolbar of entry `index`; `None` when it offers nothing.
    pub(super) fn message_toolbar(&self, index: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (actions, reply) = self.message_actions(index);
        if actions.is_empty() {
            return None;
        }
        let p = *theme::palette(cx);
        let copied = self.copied == Some(index);
        let time = self
            .selected
            .as_ref()
            .and_then(|task| self.entries.get(task))
            .and_then(|e| super::timing::message_time(e, index, super::now_ms(), &jiff::tz::TimeZone::system()));
        Some(
            div()
                .absolute()
                .top_0()
                .right_2()
                .flex()
                .flex_row()
                .gap_0p5()
                .p_0p5()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .bg(p.island)
                .invisible()
                .group_hover("agent-row", |s| s.visible())
                .when(copied, |d| d.visible())
                .items_center()
                .children(time.map(|time| {
                    let selector = format!("agent-message-time-{index}");
                    div()
                        .debug_selector(move || selector)
                        .px_1()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(time)
                }))
                .children(actions.into_iter().map(|action| {
                    let selector = format!("agent-{}-{index}", action.id());
                    let (icon, tip) = match action {
                        MessageAction::Copy if copied => ("check", "Copied"),
                        _ => (action.icon(), action.title(reply)),
                    };
                    let id = selector.clone();
                    div()
                        .id(SharedString::from(selector))
                        .debug_selector(move || id)
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(metrics::control_radius())
                        .cursor_pointer()
                        .hover(|d| d.bg(p.toolbar_hover))
                        .child(crate::icons::icon(icon, metrics::ICON, cx))
                        .tooltip(theme::tooltip(tip.to_owned()))
                        .on_click(
                            cx.listener(move |this, _, window, cx| this.message_action(index, action, window, cx)),
                        )
                }))
                .into_any_element(),
        )
    }

    /// The context menu of a message, when one is open.
    pub(super) fn message_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (index, at) = self.message_menu?;
        let (actions, reply) = self.message_actions(index);
        let rows: Vec<ctxpop::Row> = MessageAction::ALL
            .iter()
            .enumerate()
            .filter(|(_, a)| actions.contains(a))
            .map(|(i, a)| ctxpop::Row::item(i, a.title(reply)))
            .collect();
        if rows.is_empty() {
            return None;
        }
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            ctxpop::menu(
                "agent-message-menu",
                at,
                &rows,
                move |item| {
                    let panel = pick.clone();
                    Box::new(move |_, window, cx| {
                        panel.update(cx, |this, cx| this.message_action(index, MessageAction::ALL[item], window, cx))
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.message_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }

    /// Opens the context menu of entry `index` at `at`.
    pub fn open_message_menu(&mut self, index: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.message_actions(index).0.is_empty() {
            self.message_menu = Some((index, at));
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use serde_json::json;

    fn user(text: &str, steered: bool) -> AgentEntry {
        serde_json::from_value(json!({"type": "user", "text": text, "attachments": [], "steered": steered})).unwrap()
    }

    fn agent(text: &str) -> AgentEntry {
        AgentEntry::Agent { text: text.into(), sent_ms: None }
    }

    #[test]
    fn quotes_go_on_their_own_paragraph() {
        assert_eq!(quote_text("a\n\nb\n"), "> a\n>\n> b\n\n");
        assert_eq!(with_quote("  ", "x"), "> x\n\n");
        assert_eq!(with_quote("hello \n", "x"), "hello\n\n> x\n\n");
    }

    #[test]
    fn an_ended_turn_is_open_while_a_subagent_waits() {
        let mut task: AgentTask = serde_json::from_value(json!({
            "id": "t", "title": "t", "provider": "p", "model": null, "status": "needsInput", "isolation": "local",
            "cwd": "/work/shop", "branch": null, "base": null, "baseCommit": null, "error": null,
            "createdMs": 1., "updatedMs": 1., "config": [], "commands": [], "usage": null, "queue": []
        }))
        .unwrap();
        task.capabilities.rollback = true;
        let reply = ReplyTurn { turn: 0, prompt: 0, steered: false };
        assert!(!operations(&task, &reply, &user("one", false), 1).regenerate);
        task.turn_ended = true;
        assert!(operations(&task, &reply, &user("one", false), 1).regenerate);
    }

    #[test]
    fn each_turn_offers_its_last_reply() {
        let entries = [
            user("one", false),
            agent("first"),
            agent(" "),
            agent("second"),
            user("two", false),
            agent("third"),
            user("more", true),
            agent("fourth"),
        ];
        let replies = reply_turns(&entries);
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[&3], ReplyTurn { turn: 0, prompt: 0, steered: false });
        assert_eq!(replies[&7], ReplyTurn { turn: 1, prompt: 4, steered: true });
        let turns = turn_numbers(&entries);
        assert_eq!((turns[&0], turns[&4], turns.get(&6)), (0, 1, None));
    }
}
