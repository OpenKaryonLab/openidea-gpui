//! Agent automations (`AutomationsEditor.tsx`, `AutomationDialog.tsx`, `automationsModel.ts`) and session schedules
//! (`SessionComposer.tsx`). The Automations page of the Agent window lists the project's automations with their
//! schedule and next run, runs one now, pauses or resumes one or all, and lists their runs with unread marks; New
//! Automation… and Edit… set the prompt, agent, schedule (with its next runs), workspace, session and permissions;
//! automations import from and export to `.automation.md`. In a task, the composer's schedule button and `/after`,
//! `/loop` and `/automate` send a message later, repeat it, or save it as an automation; the strip above the composer
//! lists the task's schedules with Send Now, Pause and Cancel.

use super::{AgentPanel, Picker, icon_button};
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{
    AgentAutomation, AgentCommand, AgentCommandSource, AgentConfigChoice, AgentConfigOption, AgentModelCatalog,
    AgentPrompt, AutomationContinuity, AutomationPermissionMode, AutomationRun, AutomationRunOrigin,
    AutomationRunStatus, AutomationSnapshot, AutomationTrigger, AutomationWorkspace, CreateSessionScheduleInput,
    Isolation, SaveAutomationInput, SessionSchedule, SessionScheduleKind,
};
use ide_core::{IdeResult, IpcPath};
use ide_host::ops;
use std::collections::{BTreeMap, BTreeSet};

/// The Automations page.
pub struct AutomationsPage {
    pub tab: AutomationsTab,
    /// Narrows automations by name and prompt, and runs by automation name.
    pub search: Entity<InputState>,
    pub runs: RunFilter,
    /// The automation or run being changed.
    pub busy: Option<String>,
    /// The last change's result, and whether it failed.
    pub notice: Option<(String, bool)>,
    pub form: Option<AutomationForm>,
    pub import: Option<ImportForm>,
    /// An exported automation's name and Markdown.
    pub export: Option<(String, String)>,
    _search: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutomationsTab {
    Schedules,
    Runs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunFilter {
    All,
    Unread,
    NeedsInput,
}

/// The kinds of schedule New Automation… offers, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScheduleKind {
    Manual,
    Hourly,
    Daily,
    Weekdays,
    Weekly,
    Cron,
    OneShot,
}

pub const SCHEDULES: [(ScheduleKind, &str, &str); 7] = [
    (ScheduleKind::Weekdays, "weekdays", "Weekdays"),
    (ScheduleKind::Daily, "daily", "Daily"),
    (ScheduleKind::Weekly, "weekly", "Weekly"),
    (ScheduleKind::Hourly, "hourly", "Hourly"),
    (ScheduleKind::Cron, "cron", "Cron"),
    (ScheduleKind::OneShot, "once", "Once"),
    (ScheduleKind::Manual, "manual", "Manual only"),
];

/// Where a run works: the project's checkout, a fresh worktree, or no project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceKind {
    Local,
    Worktree,
    ChatOnly,
}

pub const PERMISSIONS: [(AutomationPermissionMode, &str, &str, &str); 3] = [
    (
        AutomationPermissionMode::Assisted,
        "assisted",
        "Accept edits",
        "Edit workspace files without asking; ask before commands",
    ),
    (AutomationPermissionMode::AllowAll, "allow-all", "Allow all", "Capped by your interactive approval setting"),
    (AutomationPermissionMode::Default, "ask", "Ask for approval", "Ask before edits and commands"),
];

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// New Automation… / Edit….
pub struct AutomationForm {
    /// The automation edited; `None` for a new one.
    pub editing: Option<String>,
    pub name: Entity<InputState>,
    pub prompt: Entity<TextareaState>,
    pub provider: Option<String>,
    /// What `provider` offers; `None` while it is read.
    pub catalog: Option<AgentModelCatalog>,
    /// The settings chosen for the runs, by option; the others are the agent's defaults.
    pub config: BTreeMap<String, String>,
    pub schedule: ScheduleKind,
    /// `HH:MM` for daily, weekday and weekly schedules.
    pub time: Entity<InputState>,
    /// The minute past the hour of an hourly schedule.
    pub minute: Entity<InputState>,
    pub days: BTreeSet<u8>,
    pub cron: Entity<InputState>,
    pub time_zone: Entity<InputState>,
    /// `YYYY-MM-DD HH:MM` of a one-shot schedule, local time.
    pub run_at: Entity<InputState>,
    pub workspace: WorkspaceKind,
    pub continuity: AutomationContinuity,
    pub permissions: AutomationPermissionMode,
    /// Whether a run may set when the next one starts and what it is asked.
    pub allow_agent_schedule: bool,
    pub enabled: bool,
    /// The schedule's next runs, or why it is invalid.
    pub upcoming: Option<Result<Vec<f64>, String>>,
    pub saving: bool,
    pub error: Option<String>,
    _inputs: Vec<Subscription>,
}

/// The settings New Automation… offers for the chosen model: its own effort and context levels in place of those of
/// the agent's default model. Approval settings are the form's Unattended permissions.
pub fn form_options(catalog: &AgentModelCatalog, config: &BTreeMap<String, String>) -> Vec<AgentConfigOption> {
    let is = |o: &AgentConfigOption, category: &str| o.category.as_deref() == Some(category);
    let model = catalog.config.iter().find(|o| is(o, "model"));
    let chosen = model.and_then(|o| config.get(&o.id).or(o.current.as_ref()));
    let levels = chosen.and_then(|m| catalog.thought_levels.get(m));
    let changed = model.is_some_and(|o| chosen != o.current.as_ref());
    let approval = |o: &AgentConfigOption| ["mode", "permissions", "approval"].iter().any(|c| is(o, c));
    let mut out: Vec<AgentConfigOption> = catalog
        .config
        .iter()
        .filter(|o| is(o, "model") || (levels.is_none() && !(changed && is(o, "thought_level"))))
        .chain(levels.into_iter().flatten())
        .filter(|o| !approval(o) && !o.values.is_empty())
        .cloned()
        .collect();
    for option in &mut out {
        if let Some(value) = config.get(&option.id)
            && (is(option, "model") || option.values.iter().any(|v| v.value == *value))
        {
            option.current = Some(value.clone());
        }
    }
    out
}

/// The choices of `config` the settings in `options` still offer.
pub fn kept_choices(options: &[AgentConfigOption], config: &BTreeMap<String, String>) -> Vec<AgentConfigChoice> {
    options
        .iter()
        .filter_map(|o| {
            let value = config.get(&o.id)?;
            let known = o.category.as_deref() == Some("model") || o.values.iter().any(|v| v.value == *value);
            known.then(|| AgentConfigChoice { id: o.id.clone(), value: value.clone() })
        })
        .collect()
}

/// Import .automation.md.
pub struct ImportForm {
    pub text: Entity<TextareaState>,
    pub chat_only: bool,
    pub error: Option<String>,
}

/// A schedule typed in the composer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScheduleCommand {
    Loop { interval_secs: u64, prompt: String },
    After { delay_secs: u64, prompt: String },
    Automate { prompt: String },
}

/// `10m`, `1h`, `30s`, `2d` or a number of minutes, as seconds (at least 10).
pub fn parse_interval(raw: &str) -> Option<u64> {
    let t = raw.trim().to_lowercase();
    let digits: String = t.chars().take_while(|c| c.is_ascii_digit()).collect();
    let unit = t[digits.len()..].trim();
    let value: u64 = digits.parse().ok().filter(|v| *v > 0)?;
    let mult = match unit {
        "" | "m" | "min" | "mins" | "minute" | "minutes" => 60,
        "s" | "sec" | "secs" | "second" | "seconds" => 1,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86_400,
        _ => return None,
    };
    Some((value.saturating_mul(mult)).max(10))
}

/// `/loop 10m …` (or `/every`), `/after 15m …` (or `/in`) and `/automate …`.
pub fn parse_schedule_command(text: &str) -> Option<ScheduleCommand> {
    let t = text.trim();
    let rest = t.strip_prefix('/')?;
    let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
    let args = args.trim();
    match name.to_lowercase().as_str() {
        "automate" => Some(ScheduleCommand::Automate { prompt: args.to_owned() }),
        cmd @ ("loop" | "every" | "after" | "in") => {
            let (interval, prompt) = args.split_once(char::is_whitespace)?;
            let secs = parse_interval(interval)?;
            let prompt = prompt.trim().to_owned();
            if prompt.is_empty() {
                return None;
            }
            Some(if matches!(cmd, "loop" | "every") {
                ScheduleCommand::Loop { interval_secs: secs, prompt }
            } else {
                ScheduleCommand::After { delay_secs: secs, prompt }
            })
        }
        _ => None,
    }
}

/// The composer's own schedule commands, after the agent's, unless the agent has one of the same name.
pub fn with_schedule_commands(mut commands: Vec<AgentCommand>) -> Vec<AgentCommand> {
    for (name, description, hint) in [
        ("loop", "Repeat a prompt in this session on an interval", "<10m|1h> <prompt>"),
        ("after", "Send a prompt later after a delay", "<15m|2h> <prompt>"),
        ("automate", "Create a persistent scheduled automation from this session", "<prompt>"),
    ] {
        if !commands.iter().any(|c| c.name.eq_ignore_ascii_case(name)) {
            commands.push(AgentCommand {
                name: name.into(),
                description: description.into(),
                hint: Some(hint.into()),
                source: AgentCommandSource::Command,
                choices: Vec::new(),
            });
        }
    }
    commands
}

/// `10m`, `1h`, `2d` or `45s`.
pub fn interval_label(secs: u64) -> String {
    if secs.is_multiple_of(86_400) {
        format!("{}d", secs / 86_400)
    } else if secs.is_multiple_of(3600) {
        format!("{}h", secs / 3600)
    } else if secs.is_multiple_of(60) {
        format!("{}m", secs / 60)
    } else {
        format!("{secs}s")
    }
}

/// A schedule as the list shows it.
pub fn describe(trigger: &AutomationTrigger) -> String {
    match trigger {
        AutomationTrigger::Manual => "Manual only".into(),
        AutomationTrigger::Hourly { minute, .. } => format!(":{minute:02} every hour"),
        AutomationTrigger::Daily { hour, minute, .. } => format!("Daily \u{b7} {hour:02}:{minute:02}"),
        AutomationTrigger::Weekdays { hour, minute, .. } => format!("Weekdays \u{b7} {hour:02}:{minute:02}"),
        AutomationTrigger::Weekly { days, hour, minute, .. } => {
            let names: Vec<&str> = days.iter().map(|d| DAYS[(*d % 7) as usize]).collect();
            format!("{} \u{b7} {hour:02}:{minute:02}", names.join(", "))
        }
        AutomationTrigger::Cron { expression, time_zone } => {
            format!("{expression} ({})", if time_zone.trim().is_empty() { "local" } else { time_zone })
        }
        AutomationTrigger::OneShot { run_at_ms } => format!("Once \u{b7} {}", crate::difftab::stamp(*run_at_ms)),
    }
}

/// `HH:MM`.
pub fn parse_time(text: &str) -> Option<(u8, u8)> {
    let (h, m) = text.trim().split_once(':')?;
    let (h, m): (u8, u8) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    (h < 24 && m < 60).then_some((h, m))
}

/// `YYYY-MM-DD HH:MM` in the local zone, as milliseconds.
pub fn parse_local(text: &str) -> Option<f64> {
    let at = jiff::civil::DateTime::strptime("%Y-%m-%d %H:%M", text.trim()).ok()?;
    let zoned = at.to_zoned(jiff::tz::TimeZone::system()).ok()?;
    Some(zoned.timestamp().as_millisecond() as f64)
}

/// The schedule the form describes, or what is wrong with it.
pub fn form_trigger(form: &AutomationForm, cx: &App) -> Result<AutomationTrigger, String> {
    let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
    let time_zone = {
        let tz = value(&form.time_zone).trim().to_owned();
        if tz.is_empty() { "local".to_owned() } else { tz }
    };
    let time = || parse_time(&value(&form.time)).ok_or_else(|| "Enter the time as HH:MM".to_owned());
    Ok(match form.schedule {
        ScheduleKind::Manual => AutomationTrigger::Manual,
        ScheduleKind::Hourly => {
            let minute: u8 = value(&form.minute)
                .trim()
                .parse()
                .ok()
                .filter(|m| *m < 60)
                .ok_or_else(|| "Enter a minute from 0 to 59".to_owned())?;
            AutomationTrigger::Hourly { minute, time_zone }
        }
        ScheduleKind::Daily => {
            let (hour, minute) = time()?;
            AutomationTrigger::Daily { hour, minute, time_zone }
        }
        ScheduleKind::Weekdays => {
            let (hour, minute) = time()?;
            AutomationTrigger::Weekdays { hour, minute, time_zone }
        }
        ScheduleKind::Weekly => {
            let (hour, minute) = time()?;
            if form.days.is_empty() {
                return Err("Choose at least one day".into());
            }
            AutomationTrigger::Weekly { days: form.days.iter().copied().collect(), hour, minute, time_zone }
        }
        ScheduleKind::Cron => {
            let expression = value(&form.cron).trim().to_owned();
            if expression.is_empty() {
                return Err("Enter a cron expression".into());
            }
            AutomationTrigger::Cron { expression, time_zone }
        }
        ScheduleKind::OneShot => {
            let run_at_ms = parse_local(&value(&form.run_at))
                .ok_or_else(|| "Enter the date and time as YYYY-MM-DD HH:MM".to_owned())?;
            AutomationTrigger::OneShot { run_at_ms }
        }
    })
}

fn status_label(status: AutomationRunStatus) -> &'static str {
    match status {
        AutomationRunStatus::Running => "Running",
        AutomationRunStatus::NeedsInput => "Needs approval",
        AutomationRunStatus::Completed => "Completed",
        AutomationRunStatus::Failed => "Failed",
        AutomationRunStatus::Cancelled => "Cancelled",
    }
}

/// Whether the run passes the Run History filter and the search.
pub fn run_matches(run: &AutomationRun, filter: RunFilter, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    (match filter {
        RunFilter::All => true,
        RunFilter::Unread => run.unread,
        RunFilter::NeedsInput => run.status == AutomationRunStatus::NeedsInput,
    }) && (q.is_empty() || run.automation_name.to_lowercase().contains(&q))
}

/// Whether the search matches the automation's name or prompt.
pub fn automation_matches(auto: &AgentAutomation, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty() || auto.name.to_lowercase().contains(&q) || auto.prompt.text.to_lowercase().contains(&q)
}

/// Starter automations offered while there are none.
const TEMPLATES: [(&str, &str, &str); 3] = [
    (
        "Morning PR & CI Triage",
        "Weekdays \u{b7} 09:00",
        "Review open pull requests and the latest CI results. Summarize failures, flaky tests and PRs waiting on \
         review.",
    ),
    (
        "Nightly Test & Lint Sweep",
        "Daily \u{b7} 22:00",
        "Run the project's tests and linters. Fix straightforward failures and report anything that needs a decision.",
    ),
    (
        "Weekly Dependency & Security Audit",
        "Weekly \u{b7} Mon 09:00",
        "Check dependencies for updates and known vulnerabilities. Propose safe upgrades and list risky ones.",
    ),
];

/// A click handler that changes the open form with `f`.
fn form_setter(
    f: fn(&mut AutomationForm),
    panel: WeakEntity<AgentPanel>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) {
    move |_, _, cx| {
        panel
            .update(cx, |this, cx| {
                if let Some(form) = this.automation_form() {
                    f(form);
                }
                cx.notify();
            })
            .ok();
    }
}

impl AgentPanel {
    /// Opens the Automations page, or closes it.
    pub fn toggle_automations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.automations_page.take().is_some() {
            cx.notify();
            return;
        }
        self.close_settings(cx);
        self.import = None;
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Filter automations and runs"));
        let sub = cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify());
        self.automations_page = Some(AutomationsPage {
            tab: AutomationsTab::Schedules,
            search,
            runs: RunFilter::All,
            busy: None,
            notice: None,
            form: None,
            import: None,
            export: None,
            _search: sub,
        });
        self.load_automations(cx);
        cx.notify();
    }

    /// Reads the automations, their runs and the session schedules again.
    pub fn load_automations(&mut self, cx: &mut Context<Self>) {
        self.automations_asked += 1;
        let asked = self.automations_asked;
        let call = self
            .backend
            .call(cx, |host, w| async move { ops::agent::agent_automation_snapshot(&host, &w, false).await });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| this.automations_answered(asked, result, cx)).ok();
        })
        .detach();
    }

    /// The answer to read number `asked`; one that a later read has overtaken is dropped, as it can still list a
    /// schedule that is gone.
    pub fn automations_answered(
        &mut self,
        asked: u64,
        result: Result<AutomationSnapshot, String>,
        cx: &mut Context<Self>,
    ) {
        if asked != self.automations_asked {
            return;
        }
        self.automation_snapshot = Some(result);
        cx.notify();
    }

    fn snapshot(&self) -> Option<&AutomationSnapshot> {
        self.automation_snapshot.as_ref()?.as_ref().ok()
    }

    fn automation(&self, id: &str) -> Option<&AgentAutomation> {
        self.snapshot()?.automations.iter().find(|a| a.id == id)
    }

    /// Runs a change, then reads the snapshot again; `done` says what the page reports.
    fn automation_change<T: 'static>(
        &mut self,
        busy: String,
        call: Task<IdeResult<T>>,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) -> Option<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.automations_page.as_mut() {
            page.busy = Some(busy);
            page.notice = None;
        }
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let notice = match result {
                    Ok(value) => done(this, value, cx).map(|t| (t, false)),
                    Err(e) => Some((e.message, true)),
                };
                match this.automations_page.as_mut() {
                    Some(page) => {
                        page.busy = None;
                        if notice.is_some() {
                            page.notice = notice;
                        }
                    }
                    None => {
                        if let Some((text, true)) = notice {
                            this.error = Some(text);
                        }
                    }
                }
                this.load_automations(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn automation_run_now(&mut self, id: &str, cx: &mut Context<Self>) {
        let key = id.to_owned();
        let call = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::agent::agent_automation_run_now(&host, &w, key).await });
        self.automation_change(
            id.to_owned(),
            call,
            |_, run: AutomationRun, _| Some(format!("Started {} #{}.", run.automation_name, run.run_number)),
            cx,
        );
    }

    pub fn automation_set_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let key = id.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_automation_set_enabled(&host, &w, key, enabled).await
        });
        self.automation_change(id.to_owned(), call, |_, _, _| None, cx);
    }

    pub fn automation_pause_all(&mut self, cx: &mut Context<Self>) {
        let call = self
            .backend
            .call_trusted(cx, |host, w| async move { ops::agent::agent_automation_pause_all(&host, &w, false).await });
        self.automation_change(
            "all".into(),
            call,
            |_, n: u32, _| Some(if n == 1 { "Paused 1 schedule.".into() } else { format!("Paused {n} schedules.") }),
            cx,
        );
    }

    /// Deletes an automation and its runs, after asking.
    pub fn automation_delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.automation(id).map(|a| a.name.clone()) else { return };
        let panel = cx.entity();
        let key = id.to_owned();
        let label = name.clone();
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            panel.update(cx, |this, cx| {
                let id = key.clone();
                let call = this.backend.call_trusted(cx, move |host, w| async move {
                    ops::agent::agent_automation_delete(&host, &w, id).await
                });
                this.automation_change(key.clone(), call, move |_, _, _| Some(format!("Deleted {label}.")), cx);
            })
        };
        let prompt = Prompt {
            title: "Delete Automation".into(),
            body: crate::locale::message("Delete \u{201c}{name}\u{201d} and its run history?", "name", &name),
            input: None,
            choices: vec![Choice::new("Delete", run).danger().primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Marks one run, or every run, as read.
    pub fn automation_mark_read(&mut self, run: Option<String>, cx: &mut Context<Self>) {
        let busy = run.clone().unwrap_or_else(|| "all".into());
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_automation_mark_read(&host, &w, run, None).await
        });
        self.automation_change(busy, call, |_, _, _| None, cx);
    }

    /// Opens a run's task.
    pub fn automation_open_run(&mut self, run: &AutomationRun, cx: &mut Context<Self>) {
        let Some(task) = run.task_id.clone() else { return };
        if run.unread {
            self.automation_mark_read(Some(run.id.clone()), cx);
        }
        self.automations_page = None;
        self.select(Some(task), cx);
    }

    pub fn automation_export(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(name) = self.automation(id).map(|a| a.name.clone()) else { return };
        let key = id.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_automation_export_markdown(&host, &w, key).await
        });
        self.automation_change(
            id.to_owned(),
            call,
            move |this, markdown: String, _| {
                if let Some(page) = this.automations_page.as_mut() {
                    page.export = Some((name, markdown));
                }
                None
            },
            cx,
        );
    }

    pub fn automation_open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(8, 20).placeholder(
                "---\nversion: 1\nname: \"Morning Triage\"\nschedule:\n  kind: cron\n  expression: \"0 9 * * MON-FRI\"\n  timeZone: \"local\"\n---\n\nCheck open PRs and CI status.",
            )
        });
        if let Some(page) = self.automations_page.as_mut() {
            page.import = Some(ImportForm { text, chat_only: false, error: None });
        }
        cx.notify();
    }

    pub fn automation_import(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.automations_page.as_mut().and_then(|p| p.import.as_mut()) else { return };
        let markdown = form.text.read(cx).value().to_string();
        if markdown.trim().is_empty() {
            form.error = Some("Paste a .automation.md template first.".into());
            cx.notify();
            return;
        }
        let chat_only = form.chat_only;
        let provider = self.provider.clone().unwrap_or_default();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_automation_import_markdown(&host, &w, markdown, chat_only, provider).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(page) = this.automations_page.as_mut() else { return };
                match result {
                    Ok(auto) => {
                        page.import = None;
                        page.tab = AutomationsTab::Schedules;
                        page.notice = Some((format!("Imported {} (paused).", auto.name), false));
                        this.load_automations(cx);
                    }
                    Err(e) => {
                        if let Some(form) = page.import.as_mut() {
                            form.error = Some(e.message);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens New Automation…, or Edit… for `editing`, with a name and prompt to start from.
    pub fn automation_open_form(
        &mut self,
        editing: Option<String>,
        name: &str,
        prompt: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = editing.as_deref().and_then(|id| self.automation(id)).cloned();
        let text = |cx: &mut Context<Self>, window: &mut Window, value: String, placeholder: &'static str| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(placeholder);
                state.set_value(value, window, cx);
                state
            })
        };
        let (mut schedule, mut hm, mut minute, mut days, mut cron, mut tz, mut run_at) = (
            ScheduleKind::Weekdays,
            "09:00".to_owned(),
            "0".to_owned(),
            BTreeSet::from([1u8]),
            "0 9 * * MON-FRI".to_owned(),
            "local".to_owned(),
            String::new(),
        );
        let next_hour = jiff::Zoned::now().checked_add(jiff::Span::new().hours(1)).ok();
        if let Some(at) = next_hour {
            run_at = at.strftime("%Y-%m-%d %H:00").to_string();
        }
        if let Some(auto) = &existing {
            match &auto.trigger {
                AutomationTrigger::Manual => schedule = ScheduleKind::Manual,
                AutomationTrigger::Hourly { minute: m, time_zone } => {
                    (schedule, minute, tz) = (ScheduleKind::Hourly, m.to_string(), time_zone.clone())
                }
                AutomationTrigger::Daily { hour, minute: m, time_zone } => {
                    (schedule, hm, tz) = (ScheduleKind::Daily, format!("{hour:02}:{m:02}"), time_zone.clone())
                }
                AutomationTrigger::Weekdays { hour, minute: m, time_zone } => {
                    (schedule, hm, tz) = (ScheduleKind::Weekdays, format!("{hour:02}:{m:02}"), time_zone.clone())
                }
                AutomationTrigger::Weekly { days: d, hour, minute: m, time_zone } => {
                    (schedule, hm, tz) = (ScheduleKind::Weekly, format!("{hour:02}:{m:02}"), time_zone.clone());
                    days = d.iter().map(|d| d % 7).collect();
                }
                AutomationTrigger::Cron { expression, time_zone } => {
                    (schedule, cron, tz) = (ScheduleKind::Cron, expression.clone(), time_zone.clone())
                }
                AutomationTrigger::OneShot { run_at_ms } => {
                    (schedule, run_at) = (ScheduleKind::OneShot, crate::difftab::stamp(*run_at_ms))
                }
            }
        }
        let name_input = text(
            cx,
            window,
            existing.as_ref().map_or_else(|| name.to_owned(), |a| a.name.clone()),
            "Morning PR & CI Triage",
        );
        let prompt_text = existing.as_ref().map_or_else(|| prompt.to_owned(), |a| a.prompt.text.clone());
        let prompt_input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx)
                .auto_grow(4, 12)
                .placeholder("Describe what the agent should inspect, verify, or report on each run\u{2026}");
            state.set_value(prompt_text, window, cx);
            state
        });
        let time = text(cx, window, hm, "09:00");
        let minute = text(cx, window, minute, "0");
        let cron = text(cx, window, cron, "0 9 * * MON-FRI");
        let time_zone = text(cx, window, tz, "local");
        let run_at = text(cx, window, run_at, "YYYY-MM-DD HH:MM");
        let inputs = [&time, &minute, &cron, &time_zone, &run_at]
            .into_iter()
            .map(|input| {
                cx.subscribe(input, |this, _, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Change) {
                        this.automation_upcoming(cx);
                    }
                })
            })
            .collect();
        let workspace = match existing.as_ref().map(|a| &a.workspace) {
            Some(AutomationWorkspace::ChatOnly) => WorkspaceKind::ChatOnly,
            Some(AutomationWorkspace::Project { isolation: Isolation::Local, .. }) => WorkspaceKind::Local,
            _ => WorkspaceKind::Worktree,
        };
        let form = AutomationForm {
            editing,
            name: name_input,
            prompt: prompt_input,
            provider: existing.as_ref().map(|a| a.provider.clone()).or_else(|| self.provider.clone()),
            catalog: None,
            config: existing.iter().flat_map(|a| &a.config).map(|c| (c.id.clone(), c.value.clone())).collect(),
            schedule,
            time,
            minute,
            days,
            cron,
            time_zone,
            run_at,
            workspace,
            continuity: existing.as_ref().map_or(AutomationContinuity::NewTask, |a| a.continuity),
            permissions: existing.as_ref().map_or(AutomationPermissionMode::Assisted, |a| a.permissions),
            allow_agent_schedule: existing.as_ref().is_some_and(|a| a.allow_agent_schedule),
            enabled: existing.as_ref().is_none_or(|a| a.enabled),
            upcoming: None,
            saving: false,
            error: None,
            _inputs: inputs,
        };
        if self.automations_page.is_none() {
            self.toggle_automations(window, cx);
        }
        if let Some(page) = self.automations_page.as_mut() {
            page.form = Some(form);
        }
        // `/automate` and Save as Automation… come from a task: the form takes its place.
        self.select(None, cx);
        self.automation_upcoming(cx);
        self.automation_load_catalog(cx);
        cx.notify();
    }

    /// Reads the models and settings of the form's agent.
    fn automation_load_catalog(&mut self, cx: &mut Context<Self>) {
        let Some(provider) = self.automation_form().and_then(|f| f.provider.clone()) else { return };
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_refresh_models(&host, &w, provider, false, None).await
        });
        cx.spawn(async move |this, cx| {
            let Ok(catalog) = call.await else { return };
            this.update(cx, |this, cx| this.automation_catalog_answered(&catalog, cx)).ok();
        })
        .detach();
    }

    /// The answer to the form's own question. The event with the finished settings can overtake it, and it would
    /// undo that.
    pub fn automation_catalog_answered(&mut self, catalog: &AgentModelCatalog, cx: &mut Context<Self>) {
        let known = |c: &AgentModelCatalog| c.provider == catalog.provider;
        if !self.automation_form().is_some_and(|f| f.catalog.as_ref().is_some_and(known)) {
            self.automation_catalog(catalog, cx);
        }
    }

    /// The settings of an agent were read: the form takes those of its own.
    pub(super) fn automation_catalog(&mut self, catalog: &AgentModelCatalog, cx: &mut Context<Self>) {
        if let Some(form) = self.automation_form()
            && form.provider.as_ref() == Some(&catalog.provider)
        {
            form.catalog = Some(catalog.clone());
            cx.notify();
        }
    }

    /// Shows the Automations page narrowed to automation `id`.
    pub fn automation_show(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.automation(id).map(|a| a.name.clone()) else { return };
        self.select(None, cx);
        if self.automations_page.is_none() {
            self.toggle_automations(window, cx);
        }
        if let Some(page) = self.automations_page.as_mut() {
            page.form = None;
            page.tab = AutomationsTab::Schedules;
            page.search.clone().update(cx, |s, cx| s.set_value(name, window, cx));
        }
        cx.notify();
    }

    /// Whether automation `id` still exists and, if so, whether its schedule is active.
    pub(super) fn automation_active(&self, id: &str) -> Option<bool> {
        self.automation(id).map(|a| a.enabled)
    }

    /// Sets `option` of the form's agent to `value`, or back to the agent's default.
    pub fn automation_choose_config(&mut self, option: &str, value: Option<String>, cx: &mut Context<Self>) {
        if let Some(form) = self.automation_form() {
            match value {
                Some(value) => form.config.insert(option.to_owned(), value),
                None => form.config.remove(option),
            };
        }
        cx.notify();
    }

    fn automation_form(&mut self) -> Option<&mut AutomationForm> {
        self.automations_page.as_mut()?.form.as_mut()
    }

    /// Reads the next runs of the form's schedule.
    fn automation_upcoming(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.automations_page.as_ref().and_then(|p| p.form.as_ref()) else { return };
        let trigger = match form_trigger(form, cx) {
            Ok(AutomationTrigger::Manual) => {
                if let Some(form) = self.automation_form() {
                    form.upcoming = Some(Ok(Vec::new()));
                }
                cx.notify();
                return;
            }
            Ok(trigger) => trigger,
            Err(e) => {
                if let Some(form) = self.automation_form() {
                    form.upcoming = Some(Err(e));
                }
                cx.notify();
                return;
            }
        };
        let call = self.backend.call(cx, move |host, _| async move {
            ops::agent::agent_automation_preview_schedule(&host, trigger, Some(3)).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                if let Some(form) = this.automation_form() {
                    form.upcoming = Some(result);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn automation_save(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.automations_page.as_ref().and_then(|p| p.form.as_ref()) else { return };
        let name = form.name.read(cx).value().trim().to_owned();
        let prompt = form.prompt.read(cx).value().trim().to_owned();
        let check = if name.is_empty() {
            Err("Enter a name for the automation.".to_owned())
        } else if prompt.is_empty() {
            Err("Enter instructions for the agent.".to_owned())
        } else if form.provider.is_none() {
            Err("Choose an agent.".to_owned())
        } else {
            form_trigger(form, cx)
        };
        let trigger = match check {
            Ok(trigger) => trigger,
            Err(e) => {
                if let Some(form) = self.automation_form() {
                    form.error = Some(e);
                }
                cx.notify();
                return;
            }
        };
        let (workspace_kind, editing) = (form.workspace, form.editing.clone());
        // Until the agent's settings are read, the saved choices stay as they are.
        let config = match &form.catalog {
            Some(catalog) if !catalog.config.is_empty() => {
                kept_choices(&form_options(catalog, &form.config), &form.config)
            }
            _ => form.config.iter().map(|(id, v)| AgentConfigChoice { id: id.clone(), value: v.clone() }).collect(),
        };
        let existing = editing.as_deref().and_then(|id| self.automation(id)).cloned();
        let kept = existing.as_ref();
        let (base, auto_clean_worktree) = match kept.map(|a| &a.workspace) {
            Some(AutomationWorkspace::Project { base, auto_clean_worktree, .. }) => {
                (base.clone(), *auto_clean_worktree)
            }
            _ => (None, true),
        };
        let input = SaveAutomationInput {
            id: editing.clone(),
            name: name.clone(),
            enabled: form.enabled,
            prompt: AgentPrompt { text: prompt, ..Default::default() },
            workspace: AutomationWorkspace::ChatOnly,
            continuity: form.continuity,
            provider: form.provider.clone().unwrap_or_default(),
            config,
            permissions: form.permissions,
            mcp_overrides: kept.map(|a| a.mcp_overrides.clone()).unwrap_or_default(),
            skill_overrides: kept.map(|a| a.skill_overrides.clone()).unwrap_or_default(),
            memory_overrides: kept.and_then(|a| a.memory_overrides.clone()),
            trigger,
            allow_agent_schedule: form.allow_agent_schedule,
            clear_override: false,
            misfire_policy: kept.and_then(|a| a.misfire_policy),
            disable_after_ms: kept.and_then(|a| a.disable_after_ms),
            max_runs: kept.and_then(|a| a.max_runs),
        };
        if let Some(form) = self.automation_form() {
            form.saving = true;
            form.error = None;
        }
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            let mut input = input;
            if workspace_kind != WorkspaceKind::ChatOnly {
                let root = host.project_root(&w)?;
                let isolation =
                    if workspace_kind == WorkspaceKind::Worktree { Isolation::Worktree } else { Isolation::Local };
                input.workspace =
                    AutomationWorkspace::Project { root: IpcPath(root), isolation, base, auto_clean_worktree };
            }
            ops::agent::agent_automation_save(&host, &w, input).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(page) = this.automations_page.as_mut() else { return };
                match result {
                    Ok(auto) => {
                        page.form = None;
                        page.tab = AutomationsTab::Schedules;
                        page.notice = Some((
                            if editing.is_some() {
                                format!("Saved {}.", auto.name)
                            } else {
                                format!("Created {}.", auto.name)
                            },
                            false,
                        ));
                        this.load_automations(cx);
                    }
                    Err(e) => {
                        if let Some(form) = page.form.as_mut() {
                            form.saving = false;
                            form.error = Some(e.message);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The selected task's schedules.
    pub fn task_schedules(&self) -> Vec<SessionSchedule> {
        let Some(task) = self.selected.as_deref() else { return Vec::new() };
        self.snapshot()
            .map(|s| s.session_schedules.iter().filter(|sc| sc.task_id == task).cloned().collect())
            .unwrap_or_default()
    }

    /// Sends `text` to the selected task later, or repeats it.
    pub fn schedule_message(
        &mut self,
        text: String,
        kind: SessionScheduleKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self.selected.clone() else { return };
        let text = text.trim().to_owned();
        if text.is_empty() {
            return;
        }
        let input =
            CreateSessionScheduleInput { task_id: task, prompt: AgentPrompt { text, ..Default::default() }, kind };
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_session_schedule_create(&host, &w, input).await
        });
        self.picker = None;
        self.composer.update(cx, |c, cx| c.set_value("", window, cx));
        self.after(
            call,
            |this, _: SessionSchedule, cx| {
                this.load_automations(cx);
            },
            cx,
        );
        cx.notify();
    }

    /// Runs a composer `/after`, `/loop` or `/automate`; false when `text` is none of them.
    pub(super) fn run_schedule_command(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(task) = self.selected_task() else { return false };
        let Some(command) = parse_schedule_command(text) else { return false };
        let name = text.trim().trim_start_matches('/').split_whitespace().next().unwrap_or_default().to_lowercase();
        // The agent's own command of that name wins.
        if task.commands.iter().any(|c| c.name.eq_ignore_ascii_case(&name)) {
            return false;
        }
        match command {
            ScheduleCommand::Loop { interval_secs, prompt } => {
                self.schedule_message(prompt, SessionScheduleKind::Loop { interval_secs }, window, cx)
            }
            ScheduleCommand::After { delay_secs, prompt } => {
                let run_at_ms = jiff::Timestamp::now().as_millisecond() as f64 + delay_secs as f64 * 1000.0;
                self.schedule_message(prompt, SessionScheduleKind::SendLater { run_at_ms }, window, cx)
            }
            ScheduleCommand::Automate { prompt } => {
                self.composer.update(cx, |c, cx| c.set_value("", window, cx));
                self.automation_open_form(None, "", &prompt, window, cx);
            }
        }
        true
    }

    fn schedule_change(&mut self, call: Task<IdeResult<()>>, cx: &mut Context<Self>) {
        self.after(call, |this, _, cx| this.load_automations(cx), cx);
    }

    pub fn schedule_run_now(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_session_schedule_run_now(&host, &w, id).await
        });
        self.schedule_change(call, cx);
    }

    pub fn schedule_set_paused(&mut self, id: &str, paused: bool, cx: &mut Context<Self>) {
        let id = id.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_session_schedule_set_paused(&host, &w, id, paused).await.map(|_| ())
        });
        self.schedule_change(call, cx);
    }

    pub fn schedule_delete(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_session_schedule_delete(&host, &w, id).await
        });
        self.schedule_change(call, cx);
    }

    /// The rows of the composer's schedule picker.
    pub(super) fn schedule_picker_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let draft = self.composer.read(cx).value().trim().to_owned();
        let has_draft = !draft.is_empty();
        let tomorrow = jiff::Zoned::now()
            .checked_add(jiff::Span::new().days(1))
            .ok()
            .and_then(|d| d.with().hour(9).minute(0).second(0).subsec_nanosecond(0).build().ok())
            .map(|d| d.timestamp().as_millisecond() as f64);
        let row = |id: &'static str, label: &'static str, icon: &'static str, enabled: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(metrics::control_radius())
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                .when(!enabled, |d| d.opacity(0.5))
                .child(crate::icons::icon(icon, px(14.), cx))
                .child(div().flex_1().min_w_0().truncate().text_color(p.fg).child(label))
        };
        let now = || jiff::Timestamp::now().as_millisecond() as f64;
        let later = |id, label, secs: f64, cx: &mut Context<Self>| {
            let text = draft.clone();
            row(id, label, "clock", has_draft, cx)
                .when(has_draft, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        let run_at_ms = now() + secs * 1000.0;
                        this.schedule_message(text.clone(), SessionScheduleKind::SendLater { run_at_ms }, window, cx)
                    }))
                })
                .into_any_element()
        };
        let looped = |id, label, interval_secs: u64, cx: &mut Context<Self>| {
            let text = draft.clone();
            row(id, label, "refresh", has_draft, cx)
                .when(has_draft, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| {
                        this.schedule_message(text.clone(), SessionScheduleKind::Loop { interval_secs }, window, cx)
                    }))
                })
                .into_any_element()
        };
        let mut rows = vec![
            later("agent-schedule-later-15m", "Send in 15 minutes", 15. * 60., cx),
            later("agent-schedule-later-1h", "Send in 1 hour", 3600., cx),
        ];
        if let Some(at) = tomorrow {
            let text = draft.clone();
            rows.push(
                row("agent-schedule-later-tomorrow", "Send tomorrow at 09:00", "clock", has_draft, cx)
                    .when(has_draft, |d| {
                        d.on_click(cx.listener(move |this, _, window, cx| {
                            this.schedule_message(
                                text.clone(),
                                SessionScheduleKind::SendLater { run_at_ms: at },
                                window,
                                cx,
                            )
                        }))
                    })
                    .into_any_element(),
            );
        }
        rows.push(looped("agent-schedule-loop-10m", "Loop every 10 minutes (/loop 10m)", 600, cx));
        rows.push(looped("agent-schedule-loop-1h", "Loop every 1 hour (/loop 1h)", 3600, cx));
        let text = draft.clone();
        rows.push(
            row("agent-schedule-automate", "Save as Automation\u{2026}", "plus", true, cx)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.picker = None;
                    if !text.is_empty() {
                        this.composer.update(cx, |c, cx| c.set_value("", window, cx));
                    }
                    this.automation_open_form(None, "", &text, window, cx);
                }))
                .into_any_element(),
        );
        if !has_draft {
            rows.insert(
                0,
                div()
                    .px_2()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child("Type a message to send later or repeat.")
                    .into_any_element(),
            );
        }
        rows
    }

    /// The composer's schedule button, for a task.
    pub(super) fn schedule_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        self.selected.as_ref()?;
        Some(
            icon_button("agent-schedule", "clock", "Schedule or Loop Message", cx)
                .when(self.picker == Some(Picker::Schedule), |d| d.bg(p.toolbar_hover))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Picker::Schedule, cx)))
                .into_any_element(),
        )
    }

    /// The selected task's schedules, above the composer.
    pub(super) fn schedule_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let schedules = self.task_schedules();
        if schedules.is_empty() {
            return None;
        }
        let p = *theme::palette(cx);
        Some(
            div()
                .debug_selector(|| "agent-schedules".into())
                .flex()
                .flex_col()
                .gap_1()
                .children(schedules.into_iter().map(|sc| {
                    let (is_loop, when) = match sc.kind {
                        SessionScheduleKind::Loop { interval_secs } => {
                            (true, format!("Every {}", interval_label(interval_secs)))
                        }
                        SessionScheduleKind::SendLater { run_at_ms } => {
                            (false, format!("Send at {}", crate::difftab::stamp(run_at_ms)))
                        }
                    };
                    let id = sc.id.clone();
                    let (run, pause, delete) = (id.clone(), id.clone(), id.clone());
                    let paused = sc.paused;
                    let action = |sel: String, icon: &'static str, tip: &'static str| {
                        div()
                            .id(SharedString::from(sel.clone()))
                            .debug_selector(move || sel)
                            .size(px(20.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::control_radius())
                            .cursor_pointer()
                            .hover(|d| d.bg(p.toolbar_hover))
                            .tooltip(move |window, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(tip).build(window, cx)
                            })
                            .child(crate::icons::icon(icon, px(12.), cx))
                    };
                    div()
                        .debug_selector({
                            let id = id.clone();
                            move || format!("agent-schedule-{id}")
                        })
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_0p5()
                        .rounded(metrics::control_radius())
                        .border_1()
                        .border_color(p.border)
                        .text_size(metrics::fs_small())
                        .child(crate::icons::icon(if is_loop { "refresh" } else { "clock" }, px(12.), cx))
                        .child(div().flex_none().text_color(p.fg_strong).child(when))
                        .when(paused, |d| d.child(div().flex_none().text_color(p.warning).child("Paused")))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(p.fg_secondary)
                                .child(sc.prompt.text.clone()),
                        )
                        .child(
                            action(format!("agent-schedule-run-{id}"), "arrow-up", "Send Now")
                                .on_click(cx.listener(move |this, _, _, cx| this.schedule_run_now(&run, cx))),
                        )
                        .child(
                            action(
                                format!("agent-schedule-pause-{id}"),
                                if paused { "resume" } else { "pause" },
                                if paused { "Resume" } else { "Pause" },
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.schedule_set_paused(&pause, !paused, cx))),
                        )
                        .child(
                            action(format!("agent-schedule-delete-{id}"), "close", "Cancel Schedule")
                                .on_click(cx.listener(move |this, _, _, cx| this.schedule_delete(&delete, cx))),
                        )
                }))
                .into_any_element(),
        )
    }

    /// Where an automated task came from, above its conversation.
    pub(super) fn automation_banner(&self, task: &ide_agent::AgentTask, cx: &mut Context<Self>) -> Option<AnyElement> {
        let meta = task.automation.as_ref()?;
        let p = *theme::palette(cx);
        let parent = self.automation(&meta.automation_id).cloned();
        let id = meta.automation_id.clone();
        Some(
            div()
                .debug_selector(|| "agent-automation-banner".into())
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(p.border)
                .text_size(metrics::fs_small())
                .child(crate::icons::icon("clock", px(12.), cx))
                .child(
                    div().flex_1().min_w_0().truncate().text_color(p.fg_secondary).child(format!(
                        "{} #{} \u{b7} {}",
                        meta.automation_name, meta.run_number, meta.trigger_summary
                    )),
                )
                .when(parent.as_ref().is_some_and(|a| a.enabled), |d| {
                    let id = id.clone();
                    d.child(
                        Button::new("agent-automation-pause")
                            .debug_selector(|| "agent-automation-pause".into())
                            .small()
                            .ghost()
                            .label("Pause Schedule")
                            .on_click(cx.listener(move |this, _, _, cx| this.automation_set_enabled(&id, false, cx))),
                    )
                })
                .child(
                    Button::new("agent-automation-open")
                        .debug_selector(|| "agent-automation-open".into())
                        .small()
                        .ghost()
                        .label("Open Automation")
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.automations_page.is_none() {
                                this.toggle_automations(window, cx);
                            }
                            this.select(None, cx);
                        })),
                )
                .into_any_element(),
        )
    }

    pub(super) fn automations_view(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.automations_page.as_ref()?;
        if let Some(form) = &page.form {
            return Some(self.automation_form_view(form, window, cx));
        }
        if let Some(form) = &page.import {
            return Some(self.automation_import_view(form, cx));
        }
        if let Some((name, markdown)) = &page.export {
            return Some(self.automation_export_view(name, markdown, cx));
        }
        let p = *theme::palette(cx);
        let snapshot = self.snapshot();
        let host = snapshot.map(|s| &s.host);
        let active = host.map_or(0, |h| h.active_schedules);
        let unread = host.map_or(0, |h| h.unread_runs);
        let header = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .debug_selector(|| "agent-automations-host".into())
                    .child(div().size(px(6.)).rounded_full().bg(if active > 0 { p.success } else { p.fg_muted }))
                    .child(div().min_w_0().truncate().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(
                        if active == 1 {
                            "Local Host \u{b7} 1 active schedule".to_owned()
                        } else {
                            format!("Local Host \u{b7} {active} active schedules")
                        },
                    )),
            )
            .child(
                Button::new("agent-automations-new")
                    .debug_selector(|| "agent-automations-new".into())
                    .small()
                    .primary()
                    .label("New Automation\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| this.automation_open_form(None, "", "", window, cx))),
            )
            .child(
                Button::new("agent-automations-pause-all")
                    .debug_selector(|| "agent-automations-pause-all".into())
                    .small()
                    .ghost()
                    .label("Pause All")
                    .disabled(active == 0 || page.busy.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.automation_pause_all(cx))),
            )
            .child(
                Button::new("agent-automations-import")
                    .debug_selector(|| "agent-automations-import".into())
                    .small()
                    .ghost()
                    .label("Import\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| this.automation_open_import(window, cx))),
            );
        let tab_button = |id: &'static str, label: String, tab: AutomationsTab, cx: &mut Context<Self>| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .ghost()
                .selected(page.tab == tab)
                .label(SharedString::from(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(page) = this.automations_page.as_mut() {
                        page.tab = tab;
                    }
                    cx.notify();
                }))
        };
        let count = snapshot.map_or(0, |s| s.automations.len());
        let runs_label = if unread > 0 {
            format!("Run History ({unread} unread)")
        } else {
            format!("Run History {}", snapshot.map_or(0, |s| s.runs.len()))
        };
        let tabs = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(tab_button(
                "agent-automations-tab-schedules",
                format!("Schedules {count}"),
                AutomationsTab::Schedules,
                cx,
            ))
            .child(tab_button("agent-automations-tab-runs", runs_label, AutomationsTab::Runs, cx));
        let filter_button = |id: &'static str, label: &'static str, filter: RunFilter, cx: &mut Context<Self>| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .when(page.runs == filter, |b| b.primary())
                .when(page.runs != filter, |b| b.ghost())
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(page) = this.automations_page.as_mut() {
                        page.runs = filter;
                    }
                    cx.notify();
                }))
        };
        let run_controls = (page.tab == AutomationsTab::Runs).then(|| {
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_1()
                .child(filter_button("agent-automations-runs-all", "All runs", RunFilter::All, cx))
                .child(filter_button("agent-automations-runs-unread", "Unread only", RunFilter::Unread, cx))
                .child(filter_button("agent-automations-runs-input", "Waiting for input", RunFilter::NeedsInput, cx))
                .when(unread > 0, |d| {
                    d.child(
                        Button::new("agent-automations-mark-all")
                            .debug_selector(|| "agent-automations-mark-all".into())
                            .small()
                            .ghost()
                            .label("Mark All as Read")
                            .on_click(cx.listener(|this, _, _, cx| this.automation_mark_read(None, cx))),
                    )
                })
        });
        let notice = page.notice.as_ref().map(|(text, failed)| {
            div()
                .debug_selector(|| "agent-automations-notice".into())
                .text_size(metrics::fs_small())
                .text_color(if *failed { p.danger } else { p.fg_secondary })
                .child(text.clone())
        });
        let query = page.search.read(cx).value().to_string();
        let body: Vec<AnyElement> = match (&self.automation_snapshot, page.tab) {
            (None, _) => vec![div().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()],
            (Some(Err(e)), _) => vec![div().text_color(p.danger).child(e.clone()).into_any_element()],
            (Some(Ok(s)), AutomationsTab::Schedules) => {
                let items: Vec<&AgentAutomation> =
                    s.automations.iter().filter(|a| automation_matches(a, &query)).collect();
                if items.is_empty() && query.trim().is_empty() {
                    self.automation_templates(cx)
                } else if items.is_empty() {
                    vec![div().text_color(p.fg_muted).child("No matching automations").into_any_element()]
                } else {
                    items.into_iter().map(|a| self.automation_row(a, page, cx)).collect()
                }
            }
            (Some(Ok(s)), AutomationsTab::Runs) => {
                let runs: Vec<&AutomationRun> = s.runs.iter().filter(|r| run_matches(r, page.runs, &query)).collect();
                if runs.is_empty() {
                    vec![
                        div().text_color(p.fg_muted).child("No automation runs yet").into_any_element(),
                        div()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_muted)
                            .child("Scheduled and manual runs appear here with their changes and a link to their task.")
                            .into_any_element(),
                    ]
                } else {
                    runs.into_iter().map(|r| self.automation_run_row(r, page, cx)).collect()
                }
            }
        };
        Some(
            div()
                .id("agent-automations-page")
                .debug_selector(|| "agent-automations-page".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(header)
                .when_some(host.and_then(|h| h.boot_service_error.clone()), |d, e| {
                    d.child(div().text_size(metrics::fs_small()).text_color(p.warning).child(e))
                })
                .child(tabs)
                .child(
                    div().debug_selector(|| "agent-automations-search".into()).child(Input::new(&page.search).small()),
                )
                .children(run_controls)
                .children(notice)
                .children(body)
                .into_any_element(),
        )
    }

    fn automation_templates(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let mut out = vec![
            div().text_color(p.fg_strong).child("Automate recurring agent workflows").into_any_element(),
            div()
                .text_size(metrics::fs_small())
                .text_color(p.fg_muted)
                .child(
                    "Schedules start agent tasks in this project while KaryoForge runs, in an isolated Git worktree so \
                     your working tree stays clean.",
                )
                .into_any_element(),
        ];
        out.extend(TEMPLATES.iter().enumerate().map(|(i, &(name, sub, prompt))| {
            let selector = format!("agent-automations-template-{i}");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .p_2()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().text_color(p.fg_strong).child(name))
                        .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(sub)),
                )
                .child(crate::icons::icon("plus", px(14.), cx))
                .on_click(
                    cx.listener(move |this, _, window, cx| this.automation_open_form(None, name, prompt, window, cx)),
                )
                .into_any_element()
        }));
        out
    }

    fn automation_row(&self, auto: &AgentAutomation, page: &AutomationsPage, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let id = auto.id.clone();
        let busy = page.busy.as_deref() == Some(id.as_str());
        let provider =
            self.providers.iter().find(|pr| pr.id == auto.provider).map_or(auto.provider.as_str(), |pr| &pr.name);
        let workspace = match &auto.workspace {
            AutomationWorkspace::ChatOnly => "Chat only".to_owned(),
            AutomationWorkspace::Project { root, isolation, .. } => {
                let folder = root.0.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                format!(
                    "{folder} \u{b7} {}",
                    if *isolation == Isolation::Worktree { "Worktree" } else { "Local checkout" }
                )
            }
        };
        let mut meta = vec![provider.to_owned(), workspace];
        meta.push(
            if auto.continuity == AutomationContinuity::SameTask { "Rolling session" } else { "Fresh session" }.into(),
        );
        if auto.enabled
            && let Some(next) = auto.next_run_ms
        {
            let by_agent = auto.next_run_override_ms.is_some();
            let label = if by_agent { "Next (by agent): {time}" } else { "Next: {time}" };
            meta.push(crate::locale::message(label, "time", &crate::difftab::stamp(next)));
        }
        if let Some(max) = auto.max_runs {
            meta.push(format!("{}/{max} runs", auto.run_count));
        }
        let tag = |text: String, color: Hsla| {
            div()
                .flex_none()
                .px_1()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .text_size(metrics::fs_tiny())
                .text_color(color)
                .child(text)
        };
        let action = |sel: String, label: &'static str| {
            Button::new(SharedString::from(sel.clone()))
                .debug_selector(move || sel)
                .small()
                .ghost()
                .label(label)
                .disabled(busy)
        };
        let (run, toggle, edit, export, delete) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
        let enabled = auto.enabled;
        div()
            .debug_selector({
                let id = id.clone();
                move || format!("agent-automation-{id}")
            })
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(div().size(px(6.)).flex_none().rounded_full().bg(if enabled {
                        p.success
                    } else {
                        p.fg_muted
                    }))
                    .child(div().min_w_0().truncate().text_color(p.fg_strong).child(auto.name.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_secondary)
                            .child(describe(&auto.trigger)),
                    )
                    .when(!enabled, |d| d.child(tag("Paused".into(), p.fg_secondary)))
                    .when(auto.unread_runs > 0, |d| {
                        d.child(tag(
                            if auto.unread_runs == 1 {
                                "1 unread".into()
                            } else {
                                format!("{} unread", auto.unread_runs)
                            },
                            p.accent,
                        ))
                    }),
            )
            .child(div().text_size(metrics::fs_small()).text_color(p.fg).line_clamp(2).child(auto.prompt.text.clone()))
            .when_some(auto.paused_reason.clone(), |d, r| {
                d.child(div().text_size(metrics::fs_small()).text_color(p.warning).child(r))
            })
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(meta.join(" \u{b7} ")))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .child(
                        Button::new(SharedString::from(format!("agent-automation-run-{id}")))
                            .debug_selector({
                                let id = id.clone();
                                move || format!("agent-automation-run-{id}")
                            })
                            .small()
                            .label("Run Now")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.automation_run_now(&run, cx))),
                    )
                    .child(
                        action(
                            format!("agent-automation-toggle-{id}"),
                            if enabled { "Pause Schedule" } else { "Resume Schedule" },
                        )
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.automation_set_enabled(&toggle, !enabled, cx)),
                        ),
                    )
                    .child(action(format!("agent-automation-edit-{id}"), "Edit\u{2026}").on_click(cx.listener(
                        move |this, _, window, cx| this.automation_open_form(Some(edit.clone()), "", "", window, cx),
                    )))
                    .child(
                        action(format!("agent-automation-export-{id}"), "Export\u{2026}")
                            .on_click(cx.listener(move |this, _, _, cx| this.automation_export(&export, cx))),
                    )
                    .child(
                        action(format!("agent-automation-delete-{id}"), "Delete\u{2026}").on_click(
                            cx.listener(move |this, _, window, cx| this.automation_delete(&delete, window, cx)),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn automation_run_row(&self, run: &AutomationRun, page: &AutomationsPage, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let id = run.id.clone();
        let status_color = match run.status {
            AutomationRunStatus::Failed => p.danger,
            AutomationRunStatus::NeedsInput => p.warning,
            AutomationRunStatus::Running => p.accent,
            AutomationRunStatus::Completed => p.success,
            AutomationRunStatus::Cancelled => p.fg_muted,
        };
        let mut meta = vec![
            crate::difftab::stamp(run.started_ms),
            match &run.origin {
                AutomationRunOrigin::Manual => "Manual run".to_owned(),
                AutomationRunOrigin::Scheduled { .. } => "Scheduled run".to_owned(),
            },
        ];
        if let Some(branch) = &run.branch {
            meta.push(branch.clone());
        }
        if run.added > 0 || run.removed > 0 {
            meta.push(format!("+{} -{}", run.added, run.removed));
        }
        if run.worktree_cleaned {
            meta.push("Zero-diff worktree cleaned".into());
        }
        let catch_up = matches!(run.origin, AutomationRunOrigin::Scheduled { catch_up: true, .. });
        let busy = page.busy.as_deref() == Some(id.as_str());
        let (read, open) = (id.clone(), run.clone());
        div()
            .debug_selector({
                let id = id.clone();
                move || format!("agent-automation-run-row-{id}")
            })
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex_none()
                            .text_size(metrics::fs_small())
                            .text_color(status_color)
                            .child(status_label(run.status)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(p.fg_strong)
                            .child(format!("{} #{}", run.automation_name, run.run_number)),
                    )
                    .when(run.unread, |d| {
                        let dot = format!("agent-automation-unread-{id}");
                        d.child(div().debug_selector(move || dot).size(px(6.)).rounded_full().bg(p.accent))
                    })
                    .when(catch_up, |d| {
                        d.child(div().text_size(metrics::fs_tiny()).text_color(p.fg_secondary).child("Catch-up"))
                    }),
            )
            .when_some(run.error.clone(), |d, e| {
                d.child(div().text_size(metrics::fs_small()).text_color(p.danger).child(e))
            })
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(meta.join(" \u{b7} ")))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .when(run.task_id.is_some(), |d| {
                        d.child(
                            Button::new(SharedString::from(format!("agent-automation-open-{id}")))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("agent-automation-open-{id}")
                                })
                                .small()
                                .label("Open Task")
                                .on_click(cx.listener(move |this, _, _, cx| this.automation_open_run(&open, cx))),
                        )
                    })
                    .when(run.unread, |d| {
                        d.child(
                            Button::new(SharedString::from(format!("agent-automation-read-{id}")))
                                .debug_selector({
                                    let id = id.clone();
                                    move || format!("agent-automation-read-{id}")
                                })
                                .small()
                                .ghost()
                                .label("Mark as Read")
                                .disabled(busy)
                                .on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.automation_mark_read(Some(read.clone()), cx)
                                    }),
                                ),
                        )
                    }),
            )
            .into_any_element()
    }

    fn automation_form_view(&self, form: &AutomationForm, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let label = |text: &'static str| div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(text);
        let choice = |id: String, text: String, on: bool| {
            Button::new(SharedString::from(id.clone()))
                .debug_selector(move || id)
                .small()
                .when(on, |b| b.primary())
                .when(!on, |b| b.ghost())
                .label(SharedString::from(text))
        };
        let row = || div().flex().flex_row().flex_wrap().items_center().gap_1();
        let weak = cx.weak_entity();
        let set = |f: fn(&mut AutomationForm), _: &mut Context<Self>| form_setter(f, weak.clone());
        let agents = row().children(self.providers.iter().map(|pr| {
            let id = pr.id.clone();
            choice(
                format!("agent-automation-form-agent-{}", pr.id),
                pr.name.clone(),
                form.provider.as_deref() == Some(pr.id.as_str()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(form) = this.automation_form()
                    && form.provider.as_ref() != Some(&id)
                {
                    form.provider = Some(id.clone());
                    form.catalog = None;
                    form.config.clear();
                    this.automation_load_catalog(cx);
                }
                cx.notify();
            }))
        }));
        let options = form.catalog.as_ref().map(|c| form_options(c, &form.config)).unwrap_or_default();
        let settings = row().children(options.into_iter().map(|option| {
            let name = option
                .values
                .iter()
                .find(|v| Some(&v.value) == option.current.as_ref())
                .map(|v| v.name.clone())
                .or_else(|| option.current.clone())
                .unwrap_or_else(|| crate::locale::text("Agent default").to_string());
            let selector = format!("agent-automation-form-config-{}", option.id);
            let view = cx.entity();
            let set_default = form.config.contains_key(&option.id);
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .outline()
                .dropdown_caret(true)
                .label(SharedString::from(format!("{}: {name}", option.name)))
                .dropdown_menu(move |menu: PopupMenu, _, _| {
                    let choices = std::iter::once((crate::locale::text("Agent default").to_string(), None))
                        .chain(option.values.iter().map(|v| (v.name.clone(), Some(v.value.clone()))));
                    choices.fold(menu.scrollable(true), |menu, (label, value)| {
                        let (view, id) = (view.clone(), option.id.clone());
                        let checked = match &value {
                            Some(value) => set_default && option.current.as_ref() == Some(value),
                            None => !set_default,
                        };
                        menu.item(PopupMenuItem::new(label).checked(checked).on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| this.automation_choose_config(&id, value.clone(), cx))
                        }))
                    })
                })
        }));
        let schedules = row().children(SCHEDULES.iter().map(|&(kind, key, text)| {
            choice(format!("agent-automation-form-schedule-{key}"), text.into(), form.schedule == kind).on_click(
                cx.listener(move |this, _, _, cx| {
                    if let Some(form) = this.automation_form() {
                        form.schedule = kind;
                    }
                    this.automation_upcoming(cx);
                    cx.notify();
                }),
            )
        }));
        let field = |id: &'static str, input: &Entity<InputState>| {
            div().w(px(160.)).debug_selector(move || id.into()).child(Input::new(input).small())
        };
        let mut schedule_fields: Vec<AnyElement> = Vec::new();
        match form.schedule {
            ScheduleKind::Manual => {}
            ScheduleKind::Hourly => {
                schedule_fields.push(label("Minute past the hour (0\u{2013}59)").into_any_element());
                schedule_fields.push(field("agent-automation-form-minute", &form.minute).into_any_element());
            }
            ScheduleKind::Daily | ScheduleKind::Weekdays | ScheduleKind::Weekly => {
                schedule_fields.push(label("Run time").into_any_element());
                schedule_fields.push(field("agent-automation-form-time", &form.time).into_any_element());
                if form.schedule == ScheduleKind::Weekly {
                    schedule_fields.push(label("Days of week").into_any_element());
                    schedule_fields.push(
                        row()
                            .children(DAYS.iter().enumerate().map(|(i, day)| {
                                let d = i as u8;
                                choice(format!("agent-automation-form-day-{i}"), (*day).into(), form.days.contains(&d))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(form) = this.automation_form()
                                            && !form.days.remove(&d)
                                        {
                                            form.days.insert(d);
                                        }
                                        this.automation_upcoming(cx);
                                        cx.notify();
                                    }))
                            }))
                            .into_any_element(),
                    );
                }
            }
            ScheduleKind::Cron => {
                schedule_fields.push(label("Cron expression (5 fields)").into_any_element());
                schedule_fields.push(
                    div()
                        .debug_selector(|| "agent-automation-form-cron".into())
                        .child(Input::new(&form.cron).small())
                        .into_any_element(),
                );
            }
            ScheduleKind::OneShot => {
                schedule_fields.push(label("Run once at").into_any_element());
                schedule_fields.push(field("agent-automation-form-run-at", &form.run_at).into_any_element());
            }
        }
        if !matches!(form.schedule, ScheduleKind::Manual | ScheduleKind::OneShot) {
            schedule_fields.push(label("Time zone").into_any_element());
            schedule_fields.push(field("agent-automation-form-time-zone", &form.time_zone).into_any_element());
        }
        let upcoming: Option<AnyElement> = match (&form.upcoming, form.schedule) {
            (_, ScheduleKind::Manual) => Some(
                div()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child("Runs only when you press Run Now.")
                    .into_any_element(),
            ),
            (Some(Ok(times)), _) if times.is_empty() => Some(
                div()
                    .text_size(metrics::fs_small())
                    .text_color(p.warning)
                    .child("No future runs match this schedule.")
                    .into_any_element(),
            ),
            (Some(Ok(times)), _) => Some(
                div()
                    .debug_selector(|| "agent-automation-form-upcoming".into())
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(format!(
                        "Upcoming runs: {}",
                        times.iter().map(|t| crate::difftab::stamp(*t)).collect::<Vec<_>>().join(" \u{b7} ")
                    ))
                    .into_any_element(),
            ),
            (Some(Err(e)), _) => {
                Some(div().text_size(metrics::fs_small()).text_color(p.danger).child(e.clone()).into_any_element())
            }
            (None, _) => None,
        };
        let workspaces = row()
            .child(
                choice(
                    "agent-automation-form-worktree".into(),
                    "Isolated Git worktree".into(),
                    form.workspace == WorkspaceKind::Worktree,
                )
                .on_click(set(|f| f.workspace = WorkspaceKind::Worktree, cx)),
            )
            .child(
                choice(
                    "agent-automation-form-local".into(),
                    "Local checkout".into(),
                    form.workspace == WorkspaceKind::Local,
                )
                .on_click(set(|f| f.workspace = WorkspaceKind::Local, cx)),
            )
            .child(
                choice(
                    "agent-automation-form-chat".into(),
                    "No workspace (chat only)".into(),
                    form.workspace == WorkspaceKind::ChatOnly,
                )
                .on_click(set(|f| f.workspace = WorkspaceKind::ChatOnly, cx)),
            );
        let continuity = row()
            .child(
                choice(
                    "agent-automation-form-fresh".into(),
                    "Fresh session on each run".into(),
                    form.continuity == AutomationContinuity::NewTask,
                )
                .on_click(set(|f| f.continuity = AutomationContinuity::NewTask, cx)),
            )
            .child(
                choice(
                    "agent-automation-form-rolling".into(),
                    "Reuse rolling session".into(),
                    form.continuity == AutomationContinuity::SameTask,
                )
                .on_click(set(|f| f.continuity = AutomationContinuity::SameTask, cx)),
            );
        let permissions = row().children(PERMISSIONS.iter().map(|&(mode, key, text, tip)| {
            choice(format!("agent-automation-form-permissions-{key}"), text.into(), form.permissions == mode)
                .tooltip(tip)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(form) = this.automation_form() {
                        form.permissions = mode;
                    }
                    cx.notify();
                }))
        }));
        let panel = cx.entity();
        let enabled = div().debug_selector(|| "agent-automation-form-enabled".into()).child(
            Checkbox::new("agent-automation-form-enabled").checked(form.enabled).label("Active schedule").on_click(
                move |_, _, cx| {
                    panel.update(cx, |this, cx| {
                        if let Some(form) = this.automation_form() {
                            form.enabled = !form.enabled;
                        }
                        cx.notify();
                    })
                },
            ),
        );
        let panel = cx.entity();
        let self_schedule = div().debug_selector(|| "agent-automation-form-self-schedule".into()).child(
            Checkbox::new("agent-automation-form-self-schedule")
                .checked(form.allow_agent_schedule)
                .label(crate::locale::text("Let the agent schedule its next run"))
                .on_click(move |_, _, cx| {
                    panel.update(cx, |this, cx| {
                        if let Some(form) = this.automation_form() {
                            form.allow_agent_schedule = !form.allow_agent_schedule;
                        }
                        cx.notify();
                    })
                }),
        );
        let buttons = row()
            .child(
                Button::new("agent-automation-form-save")
                    .debug_selector(|| "agent-automation-form-save".into())
                    .small()
                    .primary()
                    .label(if form.editing.is_some() { "Save Changes" } else { "Create Automation" })
                    .disabled(form.saving)
                    .on_click(cx.listener(|this, _, _, cx| this.automation_save(cx))),
            )
            .child(
                Button::new("agent-automation-form-cancel")
                    .debug_selector(|| "agent-automation-form-cancel".into())
                    .small()
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(page) = this.automations_page.as_mut() {
                            page.form = None;
                        }
                        cx.notify();
                    })),
            );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("agent-automation-form")
                    .debug_selector(|| "agent-automation-form".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .child(div().text_color(p.fg_strong).child(if form.editing.is_some() {
                        "Edit Automation"
                    } else {
                        "New Automation"
                    }))
                    .child(label("Name"))
                    .child(
                        div()
                            .debug_selector(|| "agent-automation-form-name".into())
                            .child(Input::new(&form.name).small()),
                    )
                    .child(label("Agent"))
                    .child(agents)
                    .child(settings)
                    .child(label("Prompt instructions"))
                    .child(
                        div()
                            .debug_selector(|| "agent-automation-form-prompt".into())
                            .child(Textarea::new(&form.prompt)),
                    )
                    .child(label("Schedule"))
                    .child(schedules)
                    .children(schedule_fields)
                    .children(upcoming)
                    .child(label("Workspace"))
                    .child(workspaces)
                    .child(label("Session continuity"))
                    .child(continuity)
                    .child(label("Unattended permissions"))
                    .child(permissions)
                    .child(enabled)
                    .child(self_schedule)
                    .when_some(form.error.clone(), |d, e| {
                        d.child(
                            div().debug_selector(|| "agent-automation-form-error".into()).text_color(p.danger).child(e),
                        )
                    }),
            )
            .child(div().flex_none().px_3().py_2().border_t_1().border_color(p.border).child(buttons))
            .into_any_element()
    }

    fn automation_import_view(&self, form: &ImportForm, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let panel = cx.entity();
        div()
            .id("agent-automations-import-page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .child(div().text_color(p.fg_strong).child("Import .automation.md"))
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(
                "Paste a portable .automation.md template (YAML front matter and a prompt). Imported schedules start \
                 paused so you can review them before enabling.",
            ))
            .child(div().debug_selector(|| "agent-automations-import-text".into()).child(Textarea::new(&form.text)))
            .child(
                div().debug_selector(|| "agent-automations-import-chat".into()).child(
                    Checkbox::new("agent-automations-import-chat")
                        .checked(form.chat_only)
                        .label("Import as chat-only (no repository checkout)")
                        .on_click(move |_, _, cx| {
                            panel.update(cx, |this, cx| {
                                if let Some(form) = this.automations_page.as_mut().and_then(|p| p.import.as_mut()) {
                                    form.chat_only = !form.chat_only;
                                }
                                cx.notify();
                            })
                        }),
                ),
            )
            .when_some(form.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "agent-automations-import-error".into()).text_color(p.danger).child(e))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        Button::new("agent-automations-import-run")
                            .debug_selector(|| "agent-automations-import-run".into())
                            .small()
                            .primary()
                            .label("Import Disabled")
                            .on_click(cx.listener(|this, _, _, cx| this.automation_import(cx))),
                    )
                    .child(
                        Button::new("agent-automations-import-cancel")
                            .debug_selector(|| "agent-automations-import-cancel".into())
                            .small()
                            .ghost()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(page) = this.automations_page.as_mut() {
                                    page.import = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn automation_export_view(&self, name: &str, markdown: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let text = markdown.to_owned();
        div()
            .id("agent-automations-export-page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .child(div().text_color(p.fg_strong).child(format!("Export {name}")))
            .child(
                div()
                    .debug_selector(|| "agent-automations-export-text".into())
                    .p_2()
                    .rounded(metrics::control_radius())
                    .border_1()
                    .border_color(p.border)
                    .text_size(metrics::fs_small())
                    .text_color(p.fg)
                    .child(markdown.to_owned()),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        Button::new("agent-automations-export-copy")
                            .debug_selector(|| "agent-automations-export-copy".into())
                            .small()
                            .primary()
                            .label("Copy Markdown")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                if let Some(page) = this.automations_page.as_mut() {
                                    page.export = None;
                                    page.notice = Some(("Copied the automation's Markdown.".into(), false));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("agent-automations-export-close")
                            .debug_selector(|| "agent-automations-export-close".into())
                            .small()
                            .ghost()
                            .label("Close")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(page) = this.automations_page.as_mut() {
                                    page.export = None;
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AgentModelCatalog, AutomationTrigger, BTreeMap, ScheduleCommand, describe, form_options, interval_label,
        kept_choices, parse_interval, parse_schedule_command, parse_time,
    };
    use core::prelude::v1::test;

    #[test]
    fn a_models_own_levels_replace_the_default_ones_and_stale_choices_are_dropped() {
        let option = |id: &str, category: &str, values: &[&str]| {
            serde_json::json!({
                "id": id, "name": id, "description": null, "category": category, "current": values[0], "via": "option",
                "values": values.iter().map(|v| serde_json::json!({"value": v, "name": v, "description": null})).collect::<Vec<_>>()
            })
        };
        let catalog: AgentModelCatalog = serde_json::from_value(serde_json::json!({
            "provider": "p",
            "config": [option("model", "model", &["a", "b", "c"]), option("mode", "mode", &["ask", "all"]),
                option("effort", "thought_level", &["low", "high"])],
            "thoughtLevels": {"b": [option("effort", "thought_level", &["low", "max"])]},
            "refreshing": false, "refreshedAtMs": null, "retryAtMs": null, "error": null
        }))
        .unwrap();
        let chosen = |model: &str, effort: &str| {
            BTreeMap::from([("model".to_owned(), model.to_owned()), ("effort".to_owned(), effort.to_owned())])
        };
        let ids = |config: &BTreeMap<String, String>| -> Vec<String> {
            form_options(&catalog, config).into_iter().map(|o| o.id).collect()
        };
        assert_eq!(ids(&BTreeMap::new()), ["model", "effort"], "the mode is set by Unattended permissions");
        let config = chosen("b", "max");
        let options = form_options(&catalog, &config);
        assert_eq!(options[1].current.as_deref(), Some("max"));
        assert_eq!(kept_choices(&options, &config).len(), 2);
        // `b` has no `high`, and the levels of `c` are not known: neither choice is saved.
        for config in [chosen("b", "high"), chosen("c", "high")] {
            let kept = kept_choices(&form_options(&catalog, &config), &config);
            assert_eq!(kept.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["model"]);
        }
    }

    #[test]
    fn intervals_read_like_upstream() {
        assert_eq!(parse_interval("10m"), Some(600));
        assert_eq!(parse_interval("1h"), Some(3600));
        assert_eq!(parse_interval("15"), Some(900), "minutes by default");
        assert_eq!(parse_interval("3s"), Some(10), "at least ten seconds");
        assert_eq!(parse_interval("2 days"), Some(172_800));
        assert_eq!(parse_interval("0m"), None);
        assert_eq!(parse_interval("soon"), None);
        assert_eq!(interval_label(600), "10m");
        assert_eq!(interval_label(7200), "2h");
        assert_eq!(interval_label(45), "45s");
    }

    #[test]
    fn schedule_commands_need_an_interval_and_a_prompt() {
        assert_eq!(
            parse_schedule_command("/loop 10m check CI"),
            Some(ScheduleCommand::Loop { interval_secs: 600, prompt: "check CI".into() })
        );
        assert_eq!(
            parse_schedule_command("/after 1h ping me"),
            Some(ScheduleCommand::After { delay_secs: 3600, prompt: "ping me".into() })
        );
        assert_eq!(parse_schedule_command("/automate"), Some(ScheduleCommand::Automate { prompt: String::new() }));
        assert_eq!(parse_schedule_command("/loop 10m"), None);
        assert_eq!(parse_schedule_command("/review now"), None);
        assert_eq!(parse_schedule_command("loop 10m x"), None);
    }

    #[test]
    fn schedules_describe_themselves() {
        assert_eq!(parse_time("9:05"), Some((9, 5)));
        assert_eq!(parse_time("24:00"), None);
        let weekly = AutomationTrigger::Weekly { days: vec![1, 3], hour: 9, minute: 0, time_zone: "local".into() };
        assert_eq!(describe(&weekly), "Mon, Wed \u{b7} 09:00");
        assert_eq!(describe(&AutomationTrigger::Hourly { minute: 5, time_zone: "local".into() }), ":05 every hour");
        assert_eq!(describe(&AutomationTrigger::Manual), "Manual only");
    }
}
