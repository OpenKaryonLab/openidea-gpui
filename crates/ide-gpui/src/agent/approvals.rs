//! Approvals (`SessionComposer.tsx` `PendingPermission`, `AgentPolicyPage.tsx`): the request the agent waits for is
//! pinned above the composer and answered with the mouse or keys (1–9 pick an option, Enter the first allow, Escape
//! the first reject); Command Rules lists the shell commands that run without asking and those always rejected.

use super::AgentPanel;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{AgentEntry, AgentPermissionOption};
use ide_core::settings::AgentSecuritySettings;
use ide_host::ops;
use ide_workspace::SettingsScope;
use std::time::{Duration, Instant};

/// Keys pressed just before a request appeared must not answer it.
const KEY_GRACE: Duration = Duration::from_millis(400);

/// The plain request the shown task waits for: its entry, id, title, command and options.
pub struct Pending {
    pub index: usize,
    pub id: u32,
    pub title: String,
    pub command: Option<String>,
    /// Why the user's own agent settings ask about it.
    pub reason: Option<String>,
    pub options: Vec<AgentPermissionOption>,
}

/// The option a key answers with: `1`–`9` the nth, Enter the allow-once option (never an "always" one), Escape the first reject.
pub fn option_for_key<'a>(options: &'a [AgentPermissionOption], key: &str) -> Option<&'a AgentPermissionOption> {
    match key {
        "enter" => options.iter().find(|o| o.kind == "allow_once"),
        "escape" => options
            .iter()
            .find(|o| o.kind == "reject_once")
            .or_else(|| options.iter().find(|o| o.kind.starts_with("reject"))),
        digit => digit.parse::<usize>().ok().filter(|n| *n >= 1).and_then(|n| options.get(n - 1)),
    }
}

/// An option's name for its button, and what it allows for the session, which the tooltip shows: the list can be long.
pub fn split_name(option: &AgentPermissionOption) -> (&str, Option<&str>) {
    match option.name.split_once(": ") {
        Some((name @ "Allow for this session", allows)) => (name, Some(allows)),
        _ => (&option.name, None),
    }
}

/// Which list of Command Rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleList {
    Allowed,
    Blocked,
    /// The project's own block list, on top of the user's.
    ProjectBlocked,
}

impl RuleList {
    fn id(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Blocked => "blocked",
            Self::ProjectBlocked => "project-blocked",
        }
    }
}

/// The Command Rules page while it is open.
pub struct Rules {
    pub security: Option<AgentSecuritySettings>,
    /// What the project's own settings file blocks, or why it can't be read; `None` until it is read
    /// and without a project.
    pub project: Option<Result<Vec<String>, String>>,
    pub allowed: Entity<InputState>,
    pub blocked: Entity<InputState>,
    pub project_blocked: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl AgentPanel {
    pub fn pending(&self) -> Option<Pending> {
        let task = self.selected.as_deref()?;
        let entries = self.entries.get(task)?;
        entries.iter().enumerate().rev().find_map(|(index, e)| match e {
            AgentEntry::Permission { id, title, command, reason, options, questions, form: None, chosen: None }
                if questions.is_empty() =>
            {
                Some(Pending {
                    index,
                    id: *id,
                    title: title.clone(),
                    command: command.clone(),
                    reason: reason.clone(),
                    options: options.clone(),
                })
            }
            _ => None,
        })
    }

    /// Answers the pending request with the option `key` names; whether it did.
    pub fn answer_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let (Some(task), Some(pending)) = (self.selected.clone(), self.pending()) else { return false };
        if self.permission_shown.is_some_and(|at| at.elapsed() < KEY_GRACE) {
            return false;
        }
        let Some(option) = option_for_key(&pending.options, key) else { return false };
        self.respond(&task, pending.id, Some(option.id.clone()), cx);
        true
    }

    /// Gives a newly pending request the focus (only from an empty composer, never from the editor or terminal), and the composer the focus back once
    /// it is answered.
    pub(super) fn focus_pending(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.selected.clone().zip(self.pending().map(|p| p.id));
        if now == self.focused_permission {
            return;
        }
        let had = self.permission_focus.is_focused(window);
        self.focused_permission = now.clone();
        self.permission_shown = now.as_ref().map(|_| Instant::now());
        if now.is_some() {
            let typing_here = self.composer.read(cx).focus_handle(cx).is_focused(window);
            if typing_here && self.composer.read(cx).value().trim().is_empty() {
                self.permission_focus.focus(window, cx);
            }
        } else if had {
            self.composer.update(cx, |c, cx| c.focus(window, cx));
        }
    }

    /// The pending request, pinned above the composer so it can't scroll away.
    pub(super) fn pinned_permission(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pending = self.pending()?;
        let task = self.selected.clone()?;
        let p = *theme::palette(cx);
        let id = pending.id;
        let buttons = pending.options.iter().enumerate().map(|(i, o)| {
            let selector = format!("agent-permission-{}", o.id);
            let (task, option) = (task.clone(), o.id.clone());
            let always = o.kind.ends_with("_always");
            let number = if i < 9 { format!("{} ", i + 1) } else { String::new() };
            let (name, allows) = split_name(o);
            let label = if always && !name.to_lowercase().contains("always") {
                format!("{number}{name} (always)")
            } else {
                format!("{number}{name}")
            };
            let tooltip = match allows {
                Some(allows) => crate::locale::message("Also allows later in this session: {allows}", "allows", allows),
                None => crate::locale::text("Also answers later requests like this one").to_string(),
            };
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .label(label)
                .when(o.kind.starts_with("allow") && !always, |b| b.primary())
                .when(always, |b| b.tooltip(tooltip))
                .on_click(cx.listener(move |this, _, _, cx| this.respond(&task, id, Some(option.clone()), cx)))
        });
        Some(
            div()
                .id("agent-pending")
                .debug_selector(|| "agent-pending".into())
                .key_context("AgentPermission")
                .track_focus(&self.permission_focus)
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                    let k = &e.keystroke;
                    if k.modifiers.platform || k.modifiers.control || k.modifiers.alt {
                        return;
                    }
                    if this.answer_key(k.key.as_str(), cx) {
                        cx.stop_propagation();
                    }
                }))
                .mx_2()
                .mt_1()
                .flex()
                .flex_col()
                .gap_1()
                .px_2()
                .py_1p5()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.feedback_warning_border)
                .bg(p.feedback_warning)
                .child(div().text_color(p.fg_strong).child(pending.title))
                .children(pending.command.map(|c| {
                    div()
                        .debug_selector(|| "agent-pending-command".into())
                        .font_family(theme::CODE_FONT)
                        .text_size(metrics::fs_small())
                        .child(c)
                }))
                .children(pending.reason.map(|reason| {
                    div()
                        .debug_selector(|| "agent-pending-reason".into())
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_secondary)
                        .child(reason)
                }))
                .child(div().flex().flex_row().flex_wrap().gap_1().children(buttons))
                .child(
                    div()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child("Enter allows once, Escape rejects, 1\u{2013}9 pick an answer"),
                )
                .into_any_element(),
        )
    }

    /// Reads the rules in force for the Command Rules tab of Agent Settings.
    pub(super) fn load_rules(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = |placeholder: &'static str, list: RuleList, window: &mut Window, cx: &mut Context<Self>| {
            let state = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
            let sub = cx.subscribe_in(&state, window, move |this, _, e: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = e {
                    this.add_rule(list, window, cx);
                }
            });
            (state, sub)
        };
        let (allowed, a) = input("cargo test", RuleList::Allowed, window, cx);
        let (blocked, b) = input("rm -rf *", RuleList::Blocked, window, cx);
        let (project_blocked, c) = input("terraform apply*", RuleList::ProjectBlocked, window, cx);
        let project = None;
        self.rules =
            Some(Rules { security: None, project, allowed, blocked, project_blocked, _subscriptions: vec![a, b, c] });
        let own = self.backend.call(cx, |host, w| async move {
            if host.project(&w).is_err() {
                return Ok(None);
            }
            Ok(Some(ops::project::settings_project_blocked_commands(&host, &w).await.map_err(|e| e.message)))
        });
        self.after(own, |this, own, _| own.into_iter().for_each(|own| this.set_project_rules(own)), cx);
        let call = self.backend.call(cx, |host, _| async move { Ok(host.global_settings.effective().agent_security) });
        self.after(
            call,
            |this, security, _| {
                if let Some(rules) = this.rules.as_mut() {
                    rules.security = Some(security);
                }
            },
            cx,
        );
        cx.notify();
    }

    fn set_project_rules(&mut self, own: Result<Vec<String>, String>) {
        if let Some(rules) = self.rules.as_mut() {
            rules.project = Some(own);
        }
    }

    /// Adds or removes one entry of the project's own block list, from its file as it is now.
    fn edit_project_rules(&mut self, pattern: String, add: bool, cx: &mut Context<Self>) {
        let call = self.backend.call(cx, move |host, w| async move {
            let mut own = ops::project::settings_project_blocked_commands(&host, &w).await?;
            match add {
                true if !own.contains(&pattern) => own.push(pattern),
                true => return Ok(own),
                false => own.retain(|p| *p != pattern),
            }
            let value = serde_json::to_string(&own).map_err(|e| ide_core::IdeError::internal(e.to_string()))?;
            ops::project::settings_set(
                &host,
                &w,
                SettingsScope::Project,
                "agentSecurity.blockedCommands".into(),
                value,
            )?;
            Ok(own)
        });
        self.after(call, |this, own, _| this.set_project_rules(Ok(own)), cx);
        cx.notify();
    }

    /// Changes the Global rule list `list` on the host, from the file as it is now (another window may have changed
    /// it), and shows the result.
    fn edit_rules(&mut self, list: RuleList, pattern: String, add: bool, cx: &mut Context<Self>) {
        if list == RuleList::ProjectBlocked {
            return self.edit_project_rules(pattern, add, cx);
        }
        let call = self.backend.call(cx, move |host, w| async move {
            let mut security = host.global_settings.effective().agent_security;
            let patterns = match list {
                RuleList::Allowed => &mut security.allowed_commands,
                RuleList::Blocked | RuleList::ProjectBlocked => &mut security.blocked_commands,
            };
            match add {
                true if !patterns.contains(&pattern) => patterns.push(pattern),
                true => return Ok(security),
                false => patterns.retain(|p| *p != pattern),
            }
            let value = serde_json::to_string(&security).map_err(|e| ide_core::IdeError::internal(e.to_string()))?;
            ops::project::settings_set(&host, &w, SettingsScope::Global, "agentSecurity".into(), value)?;
            Ok(security)
        });
        self.after(
            call,
            |this, security, _| {
                if let Some(rules) = this.rules.as_mut() {
                    rules.security = Some(security);
                }
            },
            cx,
        );
        cx.notify();
    }

    /// Adds the pattern typed under `list`.
    pub fn add_rule(&mut self, list: RuleList, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rules) = self.rules.as_ref() else { return };
        if self.rule_patterns(list).is_none() {
            return;
        }
        let input = match list {
            RuleList::Allowed => rules.allowed.clone(),
            RuleList::Blocked => rules.blocked.clone(),
            RuleList::ProjectBlocked => rules.project_blocked.clone(),
        };
        let pattern = input.read(cx).value().trim().to_owned();
        if pattern.is_empty() {
            return;
        }
        input.update(cx, |i, cx| i.set_value("", window, cx));
        self.edit_rules(list, pattern, true, cx);
    }

    /// The entries of `list`; `None` while they are read or when they can't be.
    fn rule_patterns(&self, list: RuleList) -> Option<&Vec<String>> {
        let rules = self.rules.as_ref()?;
        match list {
            RuleList::Allowed => rules.security.as_ref().map(|s| &s.allowed_commands),
            RuleList::Blocked => rules.security.as_ref().map(|s| &s.blocked_commands),
            RuleList::ProjectBlocked => rules.project.as_ref()?.as_ref().ok(),
        }
    }

    pub fn remove_rule(&mut self, list: RuleList, at: usize, cx: &mut Context<Self>) {
        if let Some(pattern) = self.rule_patterns(list).and_then(|p| p.get(at)).cloned() {
            self.edit_rules(list, pattern, false, cx);
        }
    }

    /// Command Rules, in place of the task list.
    pub(super) fn rules_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rules = self.rules.as_ref()?;
        let p = *theme::palette(cx);
        let section = |list: RuleList, title: &str, hint: &str, empty: &str, cx: &mut Context<Self>| {
            let patterns = self.rule_patterns(list).cloned();
            let unreadable = match (list, &rules.project) {
                (RuleList::ProjectBlocked, Some(Err(e))) => Some(e.clone()),
                _ => None,
            };
            let input = match list {
                RuleList::Allowed => rules.allowed.clone(),
                RuleList::Blocked => rules.blocked.clone(),
                RuleList::ProjectBlocked => rules.project_blocked.clone(),
            };
            let id = list.id();
            let rows: Vec<AnyElement> = match &patterns {
                None if unreadable.is_some() => {
                    vec![div().text_color(p.danger).children(unreadable).into_any_element()]
                }
                None => vec![div().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()],
                Some(list_now) if list_now.is_empty() => {
                    vec![div().text_color(p.fg_muted).child(crate::locale::text(empty)).into_any_element()]
                }
                Some(list_now) => list_now
                    .iter()
                    .enumerate()
                    .map(|(i, pattern)| {
                        let selector = format!("agent-rules-{id}-{i}");
                        let remove = format!("agent-rules-{id}-remove-{i}");
                        div()
                            .debug_selector(move || selector)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_1()
                            .rounded(metrics::control_radius())
                            .hover(|d| d.bg(p.hover))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(theme::CODE_FONT)
                                    .child(pattern.clone()),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(remove.clone()))
                                    .debug_selector(move || remove)
                                    .flex_none()
                                    .cursor_pointer()
                                    .rounded(metrics::control_radius())
                                    .hover(|d| d.bg(p.toolbar_hover))
                                    .child(crate::icons::icon("close", metrics::ICON, cx))
                                    .tooltip(theme::tooltip(format!("Remove {pattern}")))
                                    .on_click(cx.listener(move |this, _, _, cx| this.remove_rule(list, i, cx))),
                            )
                            .into_any_element()
                    })
                    .collect(),
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(p.fg_strong).child(crate::locale::text(title)))
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(crate::locale::text(hint)))
                .children(rows)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .debug_selector(move || format!("agent-rules-{id}-input"))
                                .flex_1()
                                .child(Input::new(&input).small()),
                        )
                        .child(
                            Button::new(SharedString::from(format!("agent-rules-{id}-add")))
                                .debug_selector(move || format!("agent-rules-{id}-add"))
                                .small()
                                .label("Add")
                                .disabled(patterns.is_none())
                                .on_click(cx.listener(move |this, _, window, cx| this.add_rule(list, window, cx))),
                        ),
                )
        };
        let allowed = section(
            RuleList::Allowed,
            "Allowed Commands",
            "Run without asking, with or without extra arguments.",
            "No allowed commands",
            cx,
        );
        let blocked = section(
            RuleList::Blocked,
            "Blocked Commands",
            "Always rejected, even when allowed. Supports * and ? wildcards.",
            "No blocked commands",
            cx,
        );
        let own = rules.project.is_some().then(|| {
            section(
                RuleList::ProjectBlocked,
                "Blocked in This Project",
                "Kept in the project's settings file. Adds to the list above and never removes from it.",
                "No commands blocked by the project",
                cx,
            )
        });
        Some(
            div()
                .id("agent-rules")
                .debug_selector(|| "agent-rules".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_4()
                .p_3()
                .child(allowed)
                .child(blocked)
                .children(own)
                .child(
                    div()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child("Commands with substitutions, redirections or variable assignments always ask."),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_session_answer_keeps_its_button_short() {
        let option =
            |name: &str| AgentPermissionOption { id: "a".into(), name: name.into(), kind: "allow_always".into() };
        let long = option("Allow for this session: Bash(git log: *), access to /srv");
        assert_eq!(split_name(&long), ("Allow for this session", Some("Bash(git log: *), access to /srv")));
        let other = option("Yes, and allow: everything");
        assert_eq!(split_name(&other), ("Yes, and allow: everything", None));
    }

    #[test]
    fn keys_pick_the_usual_answers() {
        let option = |id: &str, kind: &str| AgentPermissionOption { id: id.into(), name: id.into(), kind: kind.into() };
        let options = [option("always", "allow_always"), option("once", "allow_once"), option("no", "reject_once")];
        assert_eq!(option_for_key(&options, "enter").map(|o| o.id.as_str()), Some("once"));
        assert_eq!(option_for_key(&options[..1], "enter"), None);
        assert_eq!(option_for_key(&options, "escape").map(|o| o.id.as_str()), Some("no"));
        assert_eq!(option_for_key(&options, "1").map(|o| o.id.as_str()), Some("always"));
        assert_eq!(option_for_key(&options, "4"), None);
        assert_eq!(option_for_key(&options, "0"), None);
        assert_eq!(option_for_key(&options, "a"), None);
    }
}
