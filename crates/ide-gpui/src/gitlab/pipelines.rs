//! The Pipelines tool window: the pipelines of the current branch (or all branches) of the
//! project's GitLab project, the jobs of the selected one by stage, and the selected job's log in
//! its colours, followed while the job runs. Retry, Cancel and Play ask first and refresh after.

use super::{GitLab, ago, duration, status_icon, status_label};
use crate::prompt::{Choice, Overlay, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::IndexPath;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use ide_gitlab::{AnsiColor, Job, Pipeline, TraceLine};
use std::collections::HashSet;
use std::time::Duration;

/// How often a running job's log and the lists are read again.
const FOLLOW: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Branch,
    All,
}

#[derive(Clone)]
pub struct ScopeItem(Scope, SharedString);

impl SelectItem for ScopeItem {
    type Value = Scope;

    fn title(&self) -> SharedString {
        self.1.clone()
    }

    fn value(&self) -> &Scope {
        &self.0
    }
}

/// What Retry, Cancel and Play act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Pipeline(u64),
    Job(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Retry,
    Cancel,
    Play,
}

impl Verb {
    fn label(self) -> &'static str {
        match self {
            Verb::Retry => "Retry",
            Verb::Cancel => "Cancel",
            Verb::Play => "Play",
        }
    }
}

pub struct PipelinesPanel {
    gitlab: Entity<GitLab>,
    overlay: Entity<Overlay>,
    scope: Entity<SelectState<Vec<ScopeItem>>>,
    /// The checked-out branch, for the Branch scope.
    branch: Option<String>,
    pipelines: Vec<Pipeline>,
    /// The project and git ref `pipelines` was listed for.
    listed: Option<(ide_host::gitlab::ProjectKey, Option<String>)>,
    selected: Option<u64>,
    jobs: Vec<Job>,
    job: Option<u64>,
    trace: Vec<TraceLine>,
    /// Sections the user folded (or unfolded, for `[collapsed=true]` ones).
    toggled: HashSet<String>,
    follow: bool,
    loading: bool,
    error: Option<String>,
    status: Option<(bool, String)>,
    generation: u64,
    log_scroll: ScrollHandle,
    focus: FocusHandle,
    load: Option<Task<()>>,
    load_jobs: Option<Task<()>>,
    load_trace: Option<Task<()>>,
    poll: Option<Task<()>>,
    tasks: Vec<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl PipelinesPanel {
    pub fn new(gitlab: Entity<GitLab>, overlay: Entity<Overlay>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let items =
            vec![ScopeItem(Scope::Branch, "Current branch".into()), ScopeItem(Scope::All, "All branches".into())];
        let scope = cx.new(|cx| SelectState::new(items, Some(IndexPath::new(0)), window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&scope, window, |this, _, _: &SelectEvent<Vec<ScopeItem>>, _, cx| this.reload(cx)),
            cx.observe(&gitlab, |this, _, cx| this.reload(cx)),
        ];
        let mut this = Self {
            gitlab,
            overlay,
            scope,
            branch: None,
            pipelines: Vec::new(),
            listed: None,
            selected: None,
            jobs: Vec::new(),
            job: None,
            trace: Vec::new(),
            toggled: HashSet::new(),
            follow: true,
            loading: false,
            error: None,
            status: None,
            generation: 0,
            log_scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            load: None,
            load_jobs: None,
            load_trace: None,
            poll: None,
            tasks: Vec::new(),
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    pub fn pipelines(&self) -> &[Pipeline] {
        &self.pipelines
    }

    pub fn selected(&self) -> Option<u64> {
        self.selected
    }

    pub fn jobs(&self) -> &[Job] {
        &self.jobs
    }

    pub fn trace(&self) -> &[TraceLine] {
        &self.trace
    }

    pub fn selected_job(&self) -> Option<&Job> {
        self.job.and_then(|id| self.jobs.iter().find(|j| j.id == id))
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn status(&self) -> Option<&(bool, String)> {
        self.status.as_ref()
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Keeps the Branch scope on the repository's current branch.
    pub fn follow_git(&mut self, git: &Entity<crate::git::Git>, cx: &mut Context<Self>) {
        self._subscriptions.push(cx.observe(git, |this, git, cx| {
            let branch = git.read(cx).branch_name().map(str::to_owned);
            this.set_branch(branch, cx);
        }));
        let branch = git.read(cx).branch_name().map(str::to_owned);
        self.set_branch(branch, cx);
    }

    /// The branch the Branch scope shows (the Git model's current branch).
    pub fn set_branch(&mut self, branch: Option<String>, cx: &mut Context<Self>) {
        if self.branch != branch {
            self.branch = branch;
            self.reload(cx);
        }
    }

    pub fn set_scope(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        self.scope.update(cx, |s, cx| s.set_selected_value(&scope, window, cx));
        self.reload(cx);
    }

    fn scope_ref(&self, cx: &App) -> Option<String> {
        match self.scope.read(cx).selected_value().copied().unwrap_or(Scope::Branch) {
            Scope::Branch => self.branch.clone(),
            Scope::All => None,
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        if self.gitlab.read(cx).link.is_none() {
            return;
        }
        let git_ref = self.scope_ref(cx);
        let key = self.gitlab.read(cx).link.as_ref().map(|l| l.key());
        self.loading = true;
        // The same list again: a selected pipeline that fell off it (newer ones, or opened unlisted) stays.
        let same = self.listed.as_ref().is_some_and(|(k, r)| Some(k) == key.as_ref() && *r == git_ref);
        let wanted = self.selected.filter(|_| same);
        let old_row = wanted.and_then(|id| self.pipelines.iter().find(|p| p.id == id).cloned());
        let listed = key.map(|k| (k, git_ref.clone()));
        let task = self.gitlab.read(cx).with_project(cx, move |client, link| async move {
            let list = client.pipelines(&link.project, git_ref.as_deref(), 50).await?;
            let row = match wanted.filter(|id| !list.iter().any(|p| p.id == *id)) {
                Some(id) => match client.pipeline(&link.project, id).await {
                    Ok(row) => Some(row),
                    Err(e) if e.kind == ide_core::error::ErrorKind::NotFound => None,
                    Err(_) => old_row,
                },
                None => None,
            };
            Ok((list, row))
        });
        self.load = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.loading = false;
                match result {
                    Ok((mut list, row)) => {
                        // Picked meanwhile and not in this list: ask again with that one as the wanted.
                        if same
                            && this.selected != wanted
                            && this.selected.is_some_and(|id| !list.iter().any(|p| p.id == id))
                        {
                            this.reload(cx);
                            return;
                        }
                        this.error = None;
                        this.listed = listed;
                        // A pipeline the user picked meanwhile wins over the one the row is for.
                        if let Some(row) = row.filter(|r| this.selected == Some(r.id)) {
                            list.push(row);
                        }
                        this.pipelines = list;
                        let keep = this.selected.filter(|id| this.pipelines.iter().any(|p| p.id == *id));
                        match keep.or_else(|| this.pipelines.first().map(|p| p.id)) {
                            Some(id) => this.select(id, cx),
                            None => {
                                this.selected = None;
                                this.jobs.clear();
                            }
                        }
                    }
                    Err(e) => this.error = Some(e.message),
                }
                this.schedule_poll(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Shows pipeline `id` and reads its jobs.
    pub fn select(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.selected != Some(id) {
            self.jobs.clear();
            self.job = None;
            self.trace.clear();
        }
        self.selected = Some(id);
        let task = self
            .gitlab
            .read(cx)
            .with_project(cx, move |client, link| async move { client.pipeline_jobs(&link.project, id).await });
        self.load_jobs = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.selected != Some(id) {
                    return;
                }
                match result {
                    Ok(mut jobs) => {
                        jobs.sort_by_key(|j| j.id);
                        this.jobs = jobs;
                        if this.job.is_none() {
                            // The first failed job is what one opens a pipeline for.
                            let failed =
                                this.jobs.iter().find(|j| j.status == "failed" && !j.allow_failure).map(|j| j.id);
                            if let Some(job) = failed {
                                this.open_job(job, cx);
                            }
                        }
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Shows the log of job `id`.
    pub fn open_job(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.job != Some(id) {
            self.trace.clear();
            self.toggled.clear();
            self.follow = true;
        }
        self.job = Some(id);
        self.read_trace(cx);
    }

    fn read_trace(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.job else { return };
        let task = self.gitlab.read(cx).with_project(cx, move |client, link| async move {
            let (trace, job) = futures::join!(client.job_trace(&link.project, id), client.job(&link.project, id));
            Ok((ide_gitlab::parse_trace(&trace?), job.ok()))
        });
        self.load_trace = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.job != Some(id) {
                    return;
                }
                match result {
                    Ok((lines, job)) => {
                        let grew = lines.len() != this.trace.len();
                        this.trace = lines;
                        if let Some(job) = job
                            && let Some(row) = this.jobs.iter_mut().find(|j| j.id == job.id)
                        {
                            *row = job;
                        }
                        if grew && this.follow {
                            this.log_scroll.scroll_to_bottom();
                        }
                    }
                    Err(e) => this.status = Some((false, e.message)),
                }
                this.schedule_poll(cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// While something runs, reads the lists and the open job's log again every few seconds.
    fn schedule_poll(&mut self, cx: &mut Context<Self>) {
        let running = self.pipelines.iter().any(|p| ide_gitlab::is_active_status(&p.status))
            || self.selected_job().is_some_and(Job::is_active);
        if !running {
            self.poll = None;
            return;
        }
        if self.poll.is_some() {
            return;
        }
        self.poll = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FOLLOW).await;
            this.update(cx, |this, cx| {
                this.poll = None;
                if let Some(id) = this.selected {
                    this.select(id, cx);
                }
                if this.selected_job().is_some_and(Job::is_active) {
                    this.read_trace(cx);
                }
                this.reload(cx);
            })
            .ok();
        }));
    }

    pub fn set_follow(&mut self, follow: bool, cx: &mut Context<Self>) {
        self.follow = follow;
        if follow {
            self.log_scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    /// Asks, then retries, cancels or plays `target`.
    pub fn ask(&mut self, verb: Verb, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let what = match target {
            Target::Pipeline(id) => format!("pipeline #{id}"),
            Target::Job(id) => self
                .jobs
                .iter()
                .find(|j| j.id == id)
                .map(|j| format!("job {}", j.name))
                .unwrap_or_else(|| format!("job #{id}")),
        };
        // The dismissing answer is "Cancel" too: the confirming one names what it stops.
        let confirm = match (verb, target) {
            (Verb::Cancel, Target::Job(_)) => "Cancel Job",
            (Verb::Cancel, Target::Pipeline(_)) => "Cancel Pipeline",
            _ => verb.label(),
        };
        let me = cx.entity();
        let prompt = Prompt {
            title: format!("{} {}", verb.label(), what),
            body: match verb {
                Verb::Retry => format!("Run {what} again?"),
                Verb::Cancel => format!("Stop {what}?"),
                Verb::Play => format!("Start {what}?"),
            },
            input: None,
            choices: vec![
                Choice::new(confirm, move |_, _, cx| me.update(cx, |p, cx| p.run(verb, target, cx))).primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Retries, cancels or plays `target` without asking.
    pub fn run(&mut self, verb: Verb, target: Target, cx: &mut Context<Self>) {
        let task: Task<IdeResult<String>> = self.gitlab.read(cx).with_project(cx, move |client, link| async move {
            let p = link.project.as_str();
            Ok(match (verb, target) {
                (Verb::Retry, Target::Job(id)) => format!("Started job {}", client.retry_job(p, id).await?.name),
                (Verb::Cancel, Target::Job(id)) => format!("Canceled job {}", client.cancel_job(p, id).await?.name),
                (Verb::Play, Target::Job(id)) => format!("Started job {}", client.play_job(p, id).await?.name),
                (Verb::Retry, Target::Pipeline(id)) => {
                    client.retry_pipeline(p, id).await?;
                    format!("Retried pipeline #{id}")
                }
                (Verb::Cancel, Target::Pipeline(id)) => {
                    client.cancel_pipeline(p, id).await?;
                    format!("Canceled pipeline #{id}")
                }
                (Verb::Play, Target::Pipeline(_)) => {
                    return Err(ide_core::IdeError::invalid("a pipeline cannot be played"));
                }
            })
        });
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(done) => {
                        this.status = Some((true, done));
                        // A retried job is a new job: show it once the list has it.
                        this.job = None;
                        this.reload(cx);
                    }
                    Err(e) => this.status = Some((false, e.message)),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// The verbs a job offers.
    fn job_verbs(job: &Job) -> Vec<Verb> {
        let mut verbs = Vec::new();
        if job.is_manual() {
            verbs.push(Verb::Play);
        }
        if job.is_active() && !job.is_manual() {
            verbs.push(Verb::Cancel);
        }
        if matches!(job.status.as_str(), "failed" | "canceled" | "success") {
            verbs.push(Verb::Retry);
        }
        verbs
    }

    fn pipeline_verbs(p: &Pipeline) -> Vec<Verb> {
        let mut verbs = Vec::new();
        if ide_gitlab::is_active_status(&p.status) {
            verbs.push(Verb::Cancel);
        }
        if matches!(p.status.as_str(), "failed" | "canceled") {
            verbs.push(Verb::Retry);
        }
        verbs
    }

    fn verb_buttons(&self, target: Target, verbs: Vec<Verb>, small_id: String, cx: &mut Context<Self>) -> Div {
        div().flex().flex_row().gap(px(4.)).children(verbs.into_iter().map(|verb| {
            Button::new(SharedString::from(format!("{small_id}-{}", verb.label().to_lowercase())))
                .xsmall()
                .ghost()
                .label(verb.label())
                .on_click(cx.listener(move |this, _, window, cx| this.ask(verb, target, window, cx)))
        }))
    }

    fn pipeline_row(&self, i: usize, pl: &Pipeline, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let (icon, color) = status_icon(&pl.status, &p);
        let selected = self.selected == Some(pl.id);
        let id = pl.id;
        let when = ago(pl.created_at.as_deref());
        let detail = format!(
            "{} \u{b7} {} \u{b7} {when}{}",
            pl.git_ref,
            pl.sha.get(..8).unwrap_or(&pl.sha),
            pl.duration.map(|d| format!(" \u{b7} {}", duration(d))).unwrap_or_default()
        );
        let verbs = Self::pipeline_verbs(pl);
        div()
            .id(("gitlab-pipeline", i))
            .debug_selector(move || format!("gitlab-pipeline-{id}"))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(6.))
            .py(px(3.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .on_click(cx.listener(move |this, _, _, cx| this.select(id, cx)))
            .child(crate::icons::icon_tinted(icon, px(14.), Some(color), cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_color(p.fg_strong).child(format!("#{id} {}", status_label(&pl.status))))
                    .child(div().truncate().text_size(metrics::fs_small()).text_color(p.fg_muted).child(detail)),
            )
            .when(selected, |d| {
                d.child(self.verb_buttons(Target::Pipeline(id), verbs, format!("gitlab-pipeline-{id}"), cx))
            })
            .into_any_element()
    }

    fn job_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let mut out = Vec::new();
        let mut stage = String::new();
        for job in self.jobs.clone() {
            if job.stage != stage {
                stage = job.stage.clone();
                out.push(
                    div()
                        .px(px(6.))
                        .pt(px(6.))
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(stage.clone())
                        .into_any_element(),
                );
            }
            let (icon, color) = status_icon(&job.status, &p);
            let selected = self.job == Some(job.id);
            let id = job.id;
            let verbs = Self::job_verbs(&job);
            out.push(
                div()
                    .id(("gitlab-job", id as usize))
                    .debug_selector(move || format!("gitlab-job-{id}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_job(id, cx)))
                    .child(crate::icons::icon_tinted(icon, px(14.), Some(color), cx))
                    .child(div().flex_1().min_w_0().truncate().child(job.name.clone()))
                    .when(job.allow_failure && job.status == "failed", |d| {
                        d.child(div().text_size(metrics::fs_tiny()).text_color(p.warning).child("allowed to fail"))
                    })
                    .children(job.duration.map(|d| div().text_color(p.fg_muted).child(duration(d))))
                    .child(self.verb_buttons(Target::Job(id), verbs, format!("gitlab-job-{id}"), cx))
                    .into_any_element(),
            );
        }
        out
    }

    /// The lines left after folded sections; a folded header shows with a marker.
    fn visible_lines(&self) -> Vec<(usize, bool)> {
        let mut out = Vec::new();
        let mut hidden: Option<(String, usize)> = None;
        for (i, line) in self.trace.iter().enumerate() {
            if let Some((section, depth)) = &hidden {
                let inside = line.depth > *depth
                    || (line.depth == *depth && line.section.as_ref() == Some(section) && !line.header);
                if inside {
                    continue;
                }
                hidden = None;
            }
            let folded =
                line.header && line.section.as_ref().is_some_and(|s| line.collapsed != self.toggled.contains(s));
            out.push((i, folded));
            if folded {
                hidden = line.section.clone().map(|s| (s, line.depth));
            }
        }
        out
    }

    fn log_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let Some(job) = self.selected_job().cloned() else {
            return div().p(px(12.)).text_color(p.fg_muted).child("Select a job to see its log").into_any_element();
        };
        let lines: Vec<AnyElement> = self
            .visible_lines()
            .into_iter()
            .map(|(i, folded)| {
                let line = &self.trace[i];
                let section = line.section.clone();
                let header = line.header;
                let row = div()
                    .id(("gitlab-log-line", i))
                    .flex()
                    .flex_row()
                    .pl(px(4. + 12. * line.depth.saturating_sub(usize::from(header)) as f32))
                    .whitespace_nowrap()
                    .when(header, |d| {
                        d.cursor_pointer().child(div().w(px(12.)).text_color(p.fg_muted).child(if folded {
                            "\u{25b8}"
                        } else {
                            "\u{25be}"
                        }))
                    })
                    .children(line.spans.iter().map(|s| {
                        let mut span = div().child(s.text.clone());
                        if let Some(c) = s.fg {
                            span = span.text_color(ansi(c, cx));
                        }
                        if s.bold {
                            span = span.font_weight(FontWeight::BOLD);
                        }
                        span
                    }))
                    .children(
                        line.duration
                            .filter(|_| header)
                            .map(|d| div().ml(px(8.)).text_color(p.fg_muted).child(duration(d as f64))),
                    );
                match section.filter(|_| header) {
                    Some(section) => row
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.toggled.remove(&section) {
                                this.toggled.insert(section.clone());
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                    None => row.into_any_element(),
                }
            })
            .collect();
        let artifacts = job.artifacts_url();
        let web = job.web_url.clone();
        let running = job.is_active();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .px(px(6.))
                    .py(px(3.))
                    .border_b_1()
                    .border_color(p.border_popup)
                    .child(div().flex_1().truncate().text_color(p.fg_strong).child(format!(
                        "{} \u{b7} {}",
                        job.name,
                        status_label(&job.status)
                    )))
                    .when(running, |d| {
                        d.child(
                            Button::new("gitlab-log-follow")
                                .xsmall()
                                .ghost()
                                .label("Follow")
                                .selected(self.follow)
                                .on_click(cx.listener(|this, _, _, cx| this.set_follow(!this.follow, cx))),
                        )
                    })
                    .children(artifacts.map(|url| {
                        Button::new("gitlab-log-artifacts")
                            .xsmall()
                            .ghost()
                            .label("Artifacts")
                            .on_click(move |_, _, cx| cx.open_url(&url))
                    }))
                    .child(
                        Button::new("gitlab-log-browser")
                            .xsmall()
                            .ghost()
                            .label("Open in Browser")
                            .on_click(move |_, _, cx| cx.open_url(&web)),
                    ),
            )
            .child(
                div()
                    .id("gitlab-log")
                    .debug_selector(|| "gitlab-log".to_owned())
                    .flex_1()
                    .min_h_0()
                    .overflow_scroll()
                    .track_scroll(&self.log_scroll)
                    .p(px(4.))
                    .font_family(theme::CODE_FONT)
                    .text_size(metrics::fs_small())
                    .on_scroll(cx.listener(|this, _: &ScrollEvent, _, cx| {
                        if this.follow {
                            this.follow = false;
                            cx.notify();
                        }
                    }))
                    .children(lines),
            )
            .into_any_element()
    }
}

/// The colour of an ANSI index or true colour, as the terminal draws it.
fn ansi(c: AnsiColor, cx: &App) -> Hsla {
    match c {
        AnsiColor::Indexed(i) => crate::term::default_color(i as usize, cx),
        AnsiColor::Rgb(r, g, b) => gpui_kit::rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)).into(),
    }
}

impl Focusable for PipelinesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PipelinesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        if self.gitlab.read(cx).link.is_none() {
            return div()
                .track_focus(&self.focus)
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(p.fg_muted)
                .child("No GitLab account serves this project's remotes.")
                .into_any_element();
        }
        let rows: Vec<AnyElement> =
            self.pipelines.clone().iter().enumerate().map(|(i, pl)| self.pipeline_row(i, pl, cx)).collect();
        let jobs = self.job_rows(cx);
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_row()
            .child(
                div()
                    .w(px(280.))
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(p.border_popup)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(4.))
                            .p(px(4.))
                            .child(div().flex_1().child(Select::new(&self.scope).small()))
                            .child(
                                crate::find::icon_button(
                                    "gitlab-pipelines-refresh",
                                    "refresh",
                                    "Refresh".into(),
                                    false,
                                    cx,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                            ),
                    )
                    .children(self.status.clone().map(|(ok, text)| {
                        div()
                            .debug_selector(|| "gitlab-pipelines-status".to_owned())
                            .px(px(6.))
                            .text_size(metrics::fs_small())
                            .text_color(if ok { p.fg_muted } else { p.danger })
                            .child(text)
                    }))
                    .child(
                        div()
                            .id("gitlab-pipelines")
                            .debug_selector(|| "gitlab-pipelines".to_owned())
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .p(px(4.))
                            .children(self.error.clone().map(|e| div().p(px(6.)).text_color(p.danger).child(e)))
                            .when(rows.is_empty() && !self.loading && self.error.is_none(), |d| {
                                d.child(div().p(px(6.)).text_color(p.fg_muted).child("No pipelines"))
                            })
                            .children(rows),
                    ),
            )
            .child(
                div()
                    .id("gitlab-jobs")
                    .debug_selector(|| "gitlab-jobs".to_owned())
                    .w(px(260.))
                    .h_full()
                    .overflow_y_scroll()
                    .border_r_1()
                    .border_color(p.border_popup)
                    .p(px(4.))
                    .children(jobs),
            )
            .child(div().flex_1().min_w_0().h_full().child(self.log_view(cx)))
            .into_any_element()
    }
}
