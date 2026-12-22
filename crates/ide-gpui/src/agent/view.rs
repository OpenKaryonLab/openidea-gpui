//! How the session view shows: the "View Options" menu over the agent display settings, the meters it turns on or off,
//! and the line Claude Code's own `statusLine` command prints, under the composer (`ClaudeStatusline.tsx`).

use super::{AgentPanel, busy, icon_button};
use crate::backend::Backend;
use crate::ctxpop;
use crate::theme::{self, metrics};
use gpui_kit::*;
use ide_agent::{AgentEntry, AgentStatus, AgentTask};
use ide_core::RequestId;
use ide_core::settings::{AgentSettings, ThinkingDisplay};
use ide_host::ops;
use std::collections::HashMap;
use std::ops::Range;
use std::time::{Duration, Instant};

/// The status line command runs at most this often for a task.
const MIN_INTERVAL: Duration = Duration::from_secs(5);
/// Longest status line shown, in characters.
const MAX_CHARS: usize = 200;

const CONTEXT: usize = 0;
const WORK_TIME: usize = 1;
const LIMITS: usize = 2;
const STATUS_LINE: usize = 3;
const TOOL_OUTPUT: usize = 4;
const OPEN_FILE: usize = 5;
const GO_TO_TURN: usize = 6;
const THINKING: usize = 10;

const THINKING_MODES: [(ThinkingDisplay, &str, &str); 3] = [
    (ThinkingDisplay::Auto, "auto", "While It Streams"),
    (ThinkingDisplay::Expanded, "expanded", "Always Open"),
    (ThinkingDisplay::Collapsed, "collapsed", "Always Folded"),
];

/// Claude Code's status line for the shown task.
#[derive(Default)]
pub(super) struct Statusline {
    /// The task it belongs to and the line it printed last, kept while the next run goes on.
    shown: Option<(String, String)>,
    /// When the command last ran for each task.
    started: HashMap<String, Instant>,
    request: Option<RequestId>,
    generation: u64,
    /// The panel was drawn since the last run; a refresh waits for it otherwise.
    drawn: bool,
    waiting: bool,
    _run: Option<Task<()>>,
}

/// The first [`MAX_CHARS`] characters of `line` without its SGR sequences, and the colours they asked for.
pub fn colored(line: &str, color: impl Fn(usize) -> Hsla) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let (mut text, mut runs) = (String::new(), Vec::new());
    let mut style = HighlightStyle::default();
    let (mut start, mut count) = (0, 0);
    let mut rest = line;
    while let Some(c) = rest.chars().next() {
        if let Some(sequence) = rest.strip_prefix("\u{1b}[") {
            let end = sequence.find(|c: char| ('@'..='~').contains(&c)).unwrap_or(sequence.len());
            if sequence[end..].starts_with('m') {
                push_run(&mut runs, start..text.len(), style);
                start = text.len();
                style = sgr(style, &sequence[..end], &color);
            }
            rest = sequence.get(end + 1..).unwrap_or_default();
            continue;
        }
        if count == MAX_CHARS {
            break;
        }
        rest = &rest[c.len_utf8()..];
        if !c.is_control() {
            text.push(c);
            count += 1;
        }
    }
    push_run(&mut runs, start..text.len(), style);
    (text, runs)
}

fn push_run(runs: &mut Vec<(Range<usize>, HighlightStyle)>, range: Range<usize>, style: HighlightStyle) {
    if !range.is_empty() && style != HighlightStyle::default() {
        runs.push((range, style));
    }
}

/// `style` after the parameters of one SGR sequence.
fn sgr(mut style: HighlightStyle, parameters: &str, color: &impl Fn(usize) -> Hsla) -> HighlightStyle {
    let mut codes = parameters.split([';', ':']).map(|p| p.parse::<u32>().unwrap_or(0));
    while let Some(code) = codes.next() {
        match code {
            0 => style = HighlightStyle::default(),
            1 => style.font_weight = Some(FontWeight::BOLD),
            2 => style.fade_out = Some(0.35),
            3 => style.font_style = Some(FontStyle::Italic),
            4 => style.underline = Some(UnderlineStyle { thickness: px(1.), ..Default::default() }),
            9 => style.strikethrough = Some(StrikethroughStyle { thickness: px(1.), ..Default::default() }),
            22 => (style.font_weight, style.fade_out) = (None, None),
            23 => style.font_style = None,
            24 => style.underline = None,
            29 => style.strikethrough = None,
            30..=37 => style.color = Some(color(code as usize - 30)),
            39 => style.color = None,
            40..=47 => style.background_color = Some(color(code as usize - 40)),
            49 => style.background_color = None,
            90..=97 => style.color = Some(color(code as usize - 90 + 8)),
            100..=107 => style.background_color = Some(color(code as usize - 100 + 8)),
            38 | 48 => {
                let picked = match codes.next() {
                    Some(5) => codes.next().filter(|n| *n < 256).map(|n| color(n as usize)),
                    Some(2) => match (codes.next(), codes.next(), codes.next()) {
                        (Some(r), Some(g), Some(b)) => Some(rgb((r & 255) << 16 | (g & 255) << 8 | (b & 255)).into()),
                        _ => None,
                    },
                    _ => None,
                };
                if code == 38 {
                    style.color = picked;
                } else {
                    style.background_color = picked;
                }
            }
            _ => {}
        }
    }
    style
}

/// How long the agent worked: its ended turns, and the running one up to `now`.
pub fn work_time(entries: &[AgentEntry], running: bool, now: f64) -> f64 {
    let last = entries.iter().rposition(|e| matches!(e, AgentEntry::User { steered: false, .. }));
    let turn = |(i, e): (usize, &AgentEntry)| match e {
        AgentEntry::User { sent_ms: Some(sent), done_ms, steered: false, .. } => {
            let end = done_ms.or((running && last == Some(i)).then_some(now))?;
            Some((end - sent).max(0.))
        }
        _ => None,
    };
    entries.iter().enumerate().filter_map(turn).sum()
}

/// What the status line depends on besides the conversation: the model and the effort.
fn model_and_effort(task: &AgentTask) -> (Option<&str>, Option<&str>) {
    let of = |is: &dyn Fn(&ide_agent::AgentConfigOption) -> bool| {
        task.config.iter().find(|o| is(o)).and_then(|o| o.current.as_deref())
    };
    let model = task.model.as_deref().or_else(|| of(&|o| o.category.as_deref() == Some("model")));
    let effort = of(&|o| {
        o.category.as_deref() == Some("thought_level") || matches!(o.id.as_str(), "effort" | "reasoning_effort")
    });
    (model, effort)
}

impl AgentPanel {
    /// Takes the display settings as they are now, or once the changes still being saved are in them.
    pub fn load_display(&mut self, cx: &mut Context<Self>) {
        if !self.display_saves.is_empty() {
            return;
        }
        let display = self.backend.effective().agents;
        if display.show_claude_status_line != self.display.show_claude_status_line {
            self.display = display;
            self.refresh_statusline(cx);
        } else {
            self.display = display;
        }
        self.rows.0 = None;
        cx.notify();
    }

    /// Saves the display setting `key`, after the ones still being saved: two saves at once could end in either order.
    pub(super) fn set_display(&mut self, key: &'static str, value: serde_json::Value, cx: &mut Context<Self>) {
        self.display_saves.push_back((key, value));
        if self.display_saves.len() == 1 {
            self.save_display(cx);
        }
    }

    fn save_display(&mut self, cx: &mut Context<Self>) {
        let Some((key, value)) = self.display_saves.front().cloned() else { return };
        let call = self.backend.call(cx, move |host, w| async move {
            use ide_workspace::SettingsScope::Global;
            ops::project::settings_set(&host, &w, Global, format!("agents.{key}"), value.to_string()).map(drop)
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.display_saves.pop_front();
                match result {
                    Ok(()) => this.backend.emit(ide_core::IdeEvent::SettingsChanged { key: "agents".into() }),
                    Err(e) => this.error = Some(e.message),
                }
                this.load_display(cx);
                this.save_display(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Runs `item` of the View Options menu.
    pub fn view_command(&mut self, item: usize, cx: &mut Context<Self>) {
        self.view_menu = None;
        if item == GO_TO_TURN {
            return self.pick_turn(cx);
        }
        let d = &self.display;
        let (key, value) = match item {
            CONTEXT => ("showContextUsage", (!d.show_context_usage).into()),
            WORK_TIME => ("showWorkTime", (!d.show_work_time).into()),
            LIMITS => ("showUsageLimits", (!d.show_usage_limits).into()),
            STATUS_LINE => ("showClaudeStatusLine", (!d.show_claude_status_line).into()),
            OPEN_FILE => ("attachOpenFile", (!d.attach_open_file).into()),
            TOOL_OUTPUT => ("expandToolOutput", (!d.expand_tool_output).into()),
            _ => match THINKING_MODES.get(item.wrapping_sub(THINKING)) {
                Some((_, value, _)) => ("thinking", (*value).into()),
                None => return,
            },
        };
        self.set_display(key, value, cx);
        cx.notify();
    }

    pub(super) fn view_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        icon_button("agent-view-options", "eye", "View Options", cx).on_click(cx.listener(
            |this, e: &ClickEvent, _, cx| {
                this.view_menu = Some(e.position());
                cx.notify();
            },
        ))
    }

    pub(super) fn view_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.view_menu?;
        let d: &AgentSettings = &self.display;
        let thinking = THINKING_MODES
            .iter()
            .enumerate()
            .map(|(i, (mode, _, label))| ctxpop::Row::item(THINKING + i, *label).active(d.thinking == *mode))
            .collect();
        let rows = [
            ctxpop::Row::item(GO_TO_TURN, "Go to Turn\u{2026}").when(self.turns().len() > 1),
            ctxpop::Row::Sep,
            ctxpop::Row::item(CONTEXT, "Context Window Usage").active(d.show_context_usage),
            ctxpop::Row::item(WORK_TIME, "Working Time").active(d.show_work_time),
            ctxpop::Row::item(LIMITS, "Usage Limits").active(d.show_usage_limits),
            ctxpop::Row::item(STATUS_LINE, "Claude Code Status Line").active(d.show_claude_status_line),
            ctxpop::Row::Sep,
            ctxpop::Row::item(TOOL_OUTPUT, "Expand Tool Output").active(d.expand_tool_output),
            ctxpop::Row::Sub { label: "Thinking".into(), rows: thinking },
            ctxpop::Row::Sep,
            ctxpop::Row::item(OPEN_FILE, "Attach Open File to Messages").active(d.attach_open_file),
        ];
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            ctxpop::menu(
                "agent-view-menu",
                at,
                &rows,
                move |item| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| panel.update(cx, |this, cx| this.view_command(item, cx)))
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.view_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }

    fn statusline_task(&self) -> Option<&AgentTask> {
        let task = self.selected_task()?;
        (self.display.show_claude_status_line
            && matches!(task.provider.as_str(), "claude" | "claude-acp")
            && task.status != AgentStatus::Archived)
            .then_some(task)
    }

    /// Whether going from `before` to `after` calls for a new status line: a turn ended, or another model or effort.
    pub(super) fn statusline_due(before: &AgentTask, after: &AgentTask) -> bool {
        (busy(before) && !busy(after)) || model_and_effort(before) != model_and_effort(after)
    }

    /// Runs the status line command for the shown task, as soon as its last run is long enough ago.
    pub(super) fn refresh_statusline(&mut self, cx: &mut Context<Self>) {
        self.run_statusline(Duration::ZERO, false, cx);
    }

    /// `later`: this is the refresh the command asked for, which waits until the panel is on screen.
    fn run_statusline(&mut self, delay: Duration, later: bool, cx: &mut Context<Self>) {
        self.statusline.generation += 1;
        self.statusline.waiting = false;
        self.statusline._run = None;
        if let Some(id) = self.statusline.request.take() {
            ops::project::cancel_request(&self.backend.host, id);
        }
        let Some(task) = self.statusline_task().map(|t| t.id.clone()) else {
            self.statusline.shown = None;
            return;
        };
        if self.statusline.shown.as_ref().is_some_and(|(of, _)| *of != task) {
            self.statusline.shown = None;
        }
        let generation = self.statusline.generation;
        let rest =
            self.statusline.started.get(&task).map_or(Duration::ZERO, |at| MIN_INTERVAL.saturating_sub(at.elapsed()));
        let delay = delay.max(rest);
        self.statusline._run = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let call = this.update(cx, |this, cx| {
                if this.statusline.generation != generation {
                    return None;
                }
                let active = this.window_handle.update(cx, |_, window, _| window.is_window_active()).unwrap_or(false);
                if later && !(active && this.statusline.drawn) {
                    this.statusline.waiting = true;
                    return None;
                }
                this.statusline.started.retain(|_, at| at.elapsed() < MIN_INTERVAL);
                this.statusline.started.insert(task.clone(), Instant::now());
                let request = RequestId::next();
                this.statusline.request = Some(request);
                let id = task.clone();
                Some(this.backend.call_trusted(cx, move |host, w| async move {
                    ops::agent::agent_statusline(&host, &w, id, request).await
                }))
            });
            let Ok(Some(call)) = call else { return };
            let result = call.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if this.statusline.generation != generation {
                    return;
                }
                this.statusline.request = None;
                this.statusline.drawn = false;
                this.statusline.shown = result.text.filter(|t| !t.trim().is_empty()).map(|text| (task, text));
                cx.notify();
                if let Some(seconds) = result.refresh_interval_seconds {
                    this.run_statusline(Duration::from_secs(seconds.into()), true, cx);
                }
            })
            .ok();
        }));
    }

    /// The status line under the composer.
    pub(super) fn statusline_row(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.statusline.drawn = true;
        if std::mem::take(&mut self.statusline.waiting) {
            self.refresh_statusline(cx);
        }
        let task = &self.statusline_task()?.id;
        let (_, line) = self.statusline.shown.as_ref().filter(|(of, _)| of == task)?;
        let (text, runs) = colored(line, |n| crate::term::default_color(n, cx));
        if text.trim().is_empty() {
            return None;
        }
        Some(
            div()
                .id("agent-statusline")
                .debug_selector(|| "agent-statusline".into())
                .min_w_0()
                .px_1()
                .truncate()
                .text_size(metrics::fs_small())
                .text_color(theme::palette(cx).fg_secondary)
                .child(StyledText::new(text.clone()).with_highlights(runs))
                .tooltip(theme::tooltip_raw(text))
                .into_any_element(),
        )
    }

    /// The line the status line command printed last for the shown task, without its colours.
    pub fn statusline_text(&self) -> Option<String> {
        let (_, line) = self.statusline.shown.as_ref()?;
        Some(colored(line, |_| Hsla::default()).0)
    }

    /// Whether the thought at `index` is open: as the setting says, unless it was clicked. `live` while it streams.
    pub(super) fn thought_open(&self, task: &str, index: usize, live: bool) -> bool {
        let key = (task.to_owned(), index);
        let toggled = self.expanded.contains(&key);
        match self.display.thinking {
            ThinkingDisplay::Expanded => !toggled,
            ThinkingDisplay::Auto if live => !self.folded_live.contains(&key),
            ThinkingDisplay::Auto | ThinkingDisplay::Collapsed => toggled,
        }
    }

    pub(super) fn toggle_thought(&mut self, index: usize, live: bool, cx: &mut Context<Self>) {
        if !(live && self.display.thinking == ThinkingDisplay::Auto) {
            return self.toggle_expanded(index, cx);
        }
        let Some(task) = self.selected.clone() else { return };
        if !self.folded_live.remove(&(task.clone(), index)) {
            self.folded_live.insert((task, index));
        }
        self.dirty.push(index);
        cx.notify();
    }

    /// The time the agent spent on `task`, among its meters.
    pub(super) fn work_time_item(&self, task: &AgentTask, cx: &App) -> Option<AnyElement> {
        let entries = self.entries.get(&task.id).filter(|_| self.display.show_work_time)?;
        let ms = work_time(entries, busy(task), super::now_ms());
        (ms >= 1000.).then(|| {
            div()
                .id("agent-work-time")
                .debug_selector(|| "agent-work-time".into())
                .text_color(theme::palette(cx).fg_muted)
                .child(super::timeline::elapsed(ms))
                .tooltip(theme::tooltip("Time the agent worked on this task"))
                .into_any_element()
        })
    }
}

/// The display settings to start with.
pub(super) fn display(backend: &Backend) -> AgentSettings {
    backend.effective().agents
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn grey(n: usize) -> Hsla {
        hsla(0., 0., n as f32 / 255., 1.)
    }

    #[test]
    fn a_status_line_keeps_its_colours_and_drops_the_codes() {
        let (text, runs) = colored("model \u{1b}[1;32mready\u{1b}[0m \u{1b}[38;5;200m42%\u{1b}[39m!", grey);
        assert_eq!(text, "model ready 42%!");
        assert_eq!(runs.len(), 2);
        assert_eq!(
            (runs[0].0.clone(), runs[0].1.color, runs[0].1.font_weight),
            (6..11, Some(grey(2)), Some(FontWeight::BOLD))
        );
        assert_eq!((runs[1].0.clone(), runs[1].1.color), (12..15, Some(grey(200))));
        let (_, runs) = colored("\u{1b}[38;2;12;34;56mx", grey);
        assert_eq!(runs[0].1.color, Some(rgb(0x0c2238).into()));
    }

    #[test]
    fn a_long_status_line_is_cut_and_a_broken_code_is_dropped() {
        let (text, runs) = colored(&format!("{}\u{1b}[31mabcdef", "é".repeat(197)), grey);
        assert_eq!(text.chars().count(), 200);
        assert_eq!(runs[0].0, 394..397);
        assert_eq!(colored("a\u{1b}[31", grey), ("a".into(), Vec::new()));
        assert_eq!(colored("a\u{1b}[2Kb", grey).0, "ab");
    }

    #[test]
    fn the_work_time_sums_the_turns() {
        let user = |sent: f64, done: Option<f64>, steered: bool| AgentEntry::User {
            text: String::new(),
            attachments: Vec::new(),
            images: Vec::new(),
            sent_ms: Some(sent),
            done_ms: done,
            steered,
            recovery: None,
            retry_attempt: None,
            turn_summary: None,
        };
        let entries = [
            user(0., Some(2_000.), false),
            user(5_000., None, false),
            user(9_000., None, false),
            user(9_500., None, true),
        ];
        assert_eq!(work_time(&entries, true, 10_000.), 3_000., "a turn that was cut off has no known end");
        assert_eq!(work_time(&entries, false, 10_000.), 2_000.);
    }
}
