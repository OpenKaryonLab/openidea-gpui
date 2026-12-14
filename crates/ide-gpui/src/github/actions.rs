//! The GitHub Actions tool window (`features/github/actions`): the workflow runs of the project's github.com
//! repository (the current branch's by default) with their jobs, the selected job's log and the re-runs, through
//! `gh api` (REST `actions/runs`, `actions/jobs`). While a run or a job is active the list is read again every
//! 15 seconds, and the log of a running job is read again with it.

use crate::backend::Backend;
use crate::git::Git;
use crate::theme::{self, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

pub const POLL: Duration = Duration::from_secs(15);

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct PullRef {
    pub number: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct WorkflowRun {
    pub id: u64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub display_title: String,
    #[serde(default)]
    pub run_number: u64,
    #[serde(default)]
    pub event: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub head_branch: Option<String>,
    #[serde(default)]
    pub head_sha: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub pull_requests: Vec<PullRef>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct WorkflowJob {
    pub id: u64,
    #[serde(default)]
    pub run_id: u64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
    #[serde(default)]
    pub html_url: Option<String>,
}

#[derive(Deserialize)]
struct Runs {
    workflow_runs: Vec<WorkflowRun>,
}

#[derive(Deserialize)]
struct Jobs {
    jobs: Vec<WorkflowJob>,
}

/// Queued, waiting or in progress: not `completed`.
pub fn is_active(status: Option<&str>) -> bool {
    status.is_some_and(|s| s != "completed")
}

const FAILED: [&str; 4] = ["failure", "cancelled", "timed_out", "startup_failure"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Failed,
    Pending,
    Warning,
    Skipped,
}

impl Outcome {
    pub fn of(status: Option<&str>, conclusion: Option<&str>) -> Self {
        match conclusion {
            _ if is_active(status) => Self::Pending,
            Some("success") => Self::Success,
            Some(c) if FAILED.contains(&c) => Self::Failed,
            Some("action_required") => Self::Warning,
            _ => Self::Skipped,
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failed => "ci-failed",
            Self::Pending => "ci-pending",
            Self::Warning => "warning",
            Self::Skipped => "ci-skipped",
        }
    }
}

impl WorkflowRun {
    pub fn outcome(&self) -> Outcome {
        Outcome::of(self.status.as_deref(), self.conclusion.as_deref())
    }

    pub fn is_active(&self) -> bool {
        is_active(self.status.as_deref())
    }

    /// GitHub offers "Re-run failed jobs" for a finished run that failed or was cancelled.
    pub fn can_rerun_failed(&self) -> bool {
        !self.is_active() && self.conclusion.as_deref().is_some_and(|c| FAILED.contains(&c))
    }

    /// `CI #12 · push · main · 1a2b3c4 · 3 hours ago`.
    pub fn detail(&self, now: jiff::Timestamp) -> String {
        let pr = self.pull_requests.first().map(|p| format!("#{}", p.number));
        let when = self
            .created_at
            .parse::<jiff::Timestamp>()
            .map(|t| {
                let ms = |t: jiff::Timestamp| t.as_millisecond() as f64;
                crate::blame::relative_date(ms(t), ms(now))
            })
            .unwrap_or_default();
        [
            format!("{} #{}", self.name.as_deref().unwrap_or(""), self.run_number).trim().to_owned(),
            self.event.clone(),
            pr.or(self.head_branch.clone()).unwrap_or_default(),
            self.head_sha.chars().take(7).collect(),
            when,
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
    }
}

impl WorkflowJob {
    pub fn outcome(&self) -> Outcome {
        Outcome::of(self.status.as_deref(), self.conclusion.as_deref())
    }

    pub fn is_active(&self) -> bool {
        is_active(self.status.as_deref())
    }

    /// Changes when the job moves on (starts, finishes): its log is read again then.
    fn log_key(&self) -> String {
        format!("{}:{}:{}", self.id, self.status.as_deref().unwrap_or(""), self.completed_at.as_deref().unwrap_or(""))
    }
}

/// `%`-encodes a query value as `encodeURIComponent` does.
fn encode(value: &str) -> String {
    let mut out = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Runs of `branch` (every branch when none), newest first; a branch's runs include its pull request runs.
pub fn runs_endpoint(repo: &(String, String), branch: Option<&str>) -> String {
    let query = branch.map(|b| format!("&branch={}", encode(b))).unwrap_or_default();
    format!("repos/{}/{}/actions/runs?per_page=30{query}", repo.0, repo.1)
}

/// `5m 03s`, `1h 02m`, `12s` between two timestamps; to `now` while the job runs.
pub fn duration(from: Option<&str>, to: Option<&str>, now: jiff::Timestamp) -> String {
    let Some(from) = from.and_then(|f| f.parse::<jiff::Timestamp>().ok()) else { return String::new() };
    let to = to.and_then(|t| t.parse::<jiff::Timestamp>().ok()).unwrap_or(now);
    let s = (to.as_second() - from.as_second()).max(0);
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, s / 60 % 60)
    } else if s >= 60 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LogLine {
    /// An `##[error]` line, shown in red.
    pub error: bool,
    pub text: String,
}

/// The runner's `2024-01-02T03:04:05.1234567Z ` line prefix.
fn strip_timestamp(line: &str) -> &str {
    let line = line.strip_prefix('\u{feff}').unwrap_or(line);
    let b = line.as_bytes();
    let digits = |r: std::ops::Range<usize>| r.into_iter().all(|i| b.get(i).is_some_and(u8::is_ascii_digit));
    let shape = b.len() >= 20
        && digits(0..4)
        && b[4] == b'-'
        && digits(5..7)
        && b[7] == b'-'
        && digits(8..10)
        && b[10] == b'T'
        && digits(11..13)
        && b[13] == b':'
        && digits(14..16)
        && b[16] == b':'
        && digits(17..19);
    if !shape {
        return line;
    }
    let mut i = 19;
    if b[i] == b'.' {
        i += 1;
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
    }
    if b.get(i) != Some(&b'Z') {
        return line;
    }
    i += 1;
    if b.get(i) == Some(&b' ') {
        i += 1;
    }
    &line[i..]
}

/// Drops terminal colour sequences (`ESC [ … letter`), which gh passes through for coloured logs.
fn strip_escapes(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// A job log as the window prints it: without the per-line timestamps and the `##[group]` / `##[endgroup]`
/// markers (a group's title stays, with ▾); `##[error]` lines are errors.
pub fn log_lines(text: &str) -> Vec<LogLine> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = strip_escapes(strip_timestamp(raw));
        if line.starts_with("##[endgroup]") {
            continue;
        }
        let (error, text) = if let Some(rest) = line.strip_prefix("##[group]") {
            (false, format!("\u{25be} {rest}"))
        } else if let Some(rest) = line.strip_prefix("##[error]") {
            (true, rest.to_owned())
        } else if let Some(rest) = line.strip_prefix("##[warning]") {
            (false, rest.to_owned())
        } else {
            (false, line)
        };
        out.push(LogLine { error, text });
    }
    while out.last().is_some_and(|l| l.text.is_empty()) {
        out.pop();
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Selected {
    Run(u64),
    Job(u64),
}

/// Which re-run the toolbar asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rerun {
    FailedJobs,
    AllJobs,
    Job,
}

pub struct JobLog {
    pub job: u64,
    key: String,
    pub lines: Vec<LogLine>,
    /// Why there is no log (yet).
    pub message: Option<String>,
}

/// A row of the runs list: a run, or a job of an expanded run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Run(usize),
    Job(usize, usize),
}

pub struct ActionsPanel {
    git: Entity<Git>,
    backend: Backend,
    focus: FocusHandle,
    /// `(owner, name)` of the project's github.com remote, `origin` first.
    repo: Option<(String, String)>,
    branch: Option<String>,
    branch_only: bool,
    runs: Vec<WorkflowRun>,
    /// Run id → its jobs (latest attempt), once loaded.
    jobs: HashMap<u64, Vec<WorkflowJob>>,
    expanded: HashSet<u64>,
    loading: bool,
    error: Option<String>,
    notice: Option<String>,
    selected: Option<Selected>,
    log: Option<JobLog>,
    log_scroll: ScrollHandle,
    /// Answers of an older refresh are dropped.
    seq: u64,
    started: bool,
    poll: Option<Task<()>>,
    _watch: Subscription,
}

impl ActionsPanel {
    pub fn new(git: Entity<Git>, backend: Backend, cx: &mut Context<Self>) -> Self {
        let watch = cx.observe(&git, |this, _, cx| this.follow_git(cx));
        let mut this = Self {
            git,
            backend,
            focus: cx.focus_handle(),
            repo: None,
            branch: None,
            branch_only: true,
            runs: Vec::new(),
            jobs: HashMap::new(),
            expanded: HashSet::new(),
            loading: false,
            error: None,
            notice: None,
            selected: None,
            log: None,
            log_scroll: ScrollHandle::new(),
            seq: 0,
            started: false,
            poll: None,
            _watch: watch,
        };
        this.follow_git(cx);
        this
    }

    pub fn repo(&self) -> Option<&(String, String)> {
        self.repo.as_ref()
    }

    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    pub fn branch_only(&self) -> bool {
        self.branch_only
    }

    pub fn runs(&self) -> &[WorkflowRun] {
        &self.runs
    }

    pub fn jobs(&self, run: u64) -> Option<&[WorkflowJob]> {
        self.jobs.get(&run).map(Vec::as_slice)
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn selected(&self) -> Option<Selected> {
        self.selected
    }

    pub fn log(&self) -> Option<&JobLog> {
        self.log.as_ref()
    }

    /// A refresh is due while something runs.
    pub fn is_polling(&self) -> bool {
        self.poll.is_some()
    }

    /// Another repository or branch: the runs shown are dropped and read again (once the window was shown).
    fn follow_git(&mut self, cx: &mut Context<Self>) {
        let git = self.git.read(cx);
        let repo = crate::git::checks::github_repos(&git.remotes).into_iter().next();
        let branch = git.branch_name().map(str::to_owned);
        if repo != self.repo {
            self.repo = repo;
            self.branch = branch;
            self.reset();
            if self.started {
                self.refresh(cx);
            }
            cx.notify();
        } else if branch != self.branch {
            self.branch = branch;
            if self.started && self.branch_only {
                self.selected = None;
                self.refresh(cx);
            }
            cx.notify();
        }
    }

    fn reset(&mut self) {
        self.seq += 1;
        self.runs.clear();
        self.jobs.clear();
        self.expanded.clear();
        self.selected = None;
        self.log = None;
        self.error = None;
        self.notice = None;
        self.loading = false;
        self.poll = None;
    }

    fn gh(&self, method: &'static str, endpoint: String, cx: &App) -> Task<IdeResult<String>> {
        self.backend.call_trusted(cx, move |host, w| async move {
            let request =
                ide_github::GhApiRequest { method: method.into(), endpoint, body: None, paginate: false, host: None };
            ide_host::ops::github::gh_api(&host, &w, None, request).await
        })
    }

    /// The first showing of the window reads the runs.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if !self.started {
            self.started = true;
            self.refresh(cx);
        }
    }

    /// Reads the runs again, then the jobs already shown and the log of the selected job.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else { return };
        self.started = true;
        self.seq += 1;
        let seq = self.seq;
        self.loading = true;
        self.poll = None;
        let branch = if self.branch_only { self.branch.clone() } else { None };
        let task = self.gh("GET", runs_endpoint(&repo, branch.as_deref()), cx);
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|text| {
                serde_json::from_str::<Runs>(&text).map_err(|e| ide_core::IdeError::internal(e.to_string()))
            });
            this.update(cx, |this, cx| {
                if this.seq != seq {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(runs) => {
                        this.error = None;
                        let ids: HashSet<u64> = runs.workflow_runs.iter().map(|r| r.id).collect();
                        this.runs = runs.workflow_runs;
                        this.jobs.retain(|id, _| ids.contains(id));
                        this.expanded.retain(|id| ids.contains(id));
                        if let Some(Selected::Run(id)) = this.selected
                            && !ids.contains(&id)
                        {
                            this.selected = None;
                        }
                        let loaded: Vec<u64> = this.jobs.keys().copied().collect();
                        for id in loaded {
                            this.load_jobs(id, cx);
                        }
                        this.schedule_poll(cx);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn any_active(&self) -> bool {
        self.runs.iter().any(WorkflowRun::is_active) || self.jobs.values().flatten().any(WorkflowJob::is_active)
    }

    fn schedule_poll(&mut self, cx: &mut Context<Self>) {
        if !self.any_active() {
            self.poll = None;
            return;
        }
        self.poll = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(POLL).await;
            this.update(cx, |this, cx| {
                this.poll = None;
                this.refresh(cx);
            })
            .ok();
        }));
    }

    pub fn load_jobs(&mut self, run: u64, cx: &mut Context<Self>) {
        let Some(repo) = self.repo.clone() else { return };
        let seq = self.seq;
        let task = self.gh("GET", format!("repos/{}/{}/actions/runs/{run}/jobs?per_page=100", repo.0, repo.1), cx);
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|text| {
                serde_json::from_str::<Jobs>(&text).map_err(|e| ide_core::IdeError::internal(e.to_string()))
            });
            this.update(cx, |this, cx| {
                if this.seq != seq && !this.runs.iter().any(|r| r.id == run) {
                    return;
                }
                match result {
                    Ok(jobs) => {
                        this.jobs.insert(run, jobs.jobs);
                        if let Some(Selected::Job(id)) = this.selected {
                            this.load_log(id, cx);
                        }
                        // The jobs may be what still runs, or what has just finished.
                        if this.poll.is_none() || !this.any_active() {
                            this.schedule_poll(cx);
                        }
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn set_branch_only(&mut self, on: bool, cx: &mut Context<Self>) {
        self.branch_only = on;
        self.selected = None;
        self.log = None;
        self.refresh(cx);
    }

    pub fn toggle(&mut self, run: u64, cx: &mut Context<Self>) {
        if !self.expanded.remove(&run) {
            self.expanded.insert(run);
            if !self.jobs.contains_key(&run) {
                self.load_jobs(run, cx);
            }
        }
        cx.notify();
    }

    pub fn is_expanded(&self, run: u64) -> bool {
        self.expanded.contains(&run)
    }

    fn job(&self, id: u64) -> Option<(&WorkflowRun, &WorkflowJob)> {
        self.jobs.iter().find_map(|(run, jobs)| {
            let job = jobs.iter().find(|j| j.id == id)?;
            Some((self.runs.iter().find(|r| r.id == *run)?, job))
        })
    }

    /// The selected run (or the selected job's run) and job.
    pub fn selection(&self) -> (Option<&WorkflowRun>, Option<&WorkflowJob>) {
        match self.selected {
            Some(Selected::Run(id)) => (self.runs.iter().find(|r| r.id == id), None),
            Some(Selected::Job(id)) => match self.job(id) {
                Some((run, job)) => (Some(run), Some(job)),
                None => (None, None),
            },
            None => (None, None),
        }
    }

    pub fn select(&mut self, selected: Selected, cx: &mut Context<Self>) {
        self.selected = Some(selected);
        if let Selected::Job(id) = selected {
            self.load_log(id, cx);
        }
        cx.notify();
    }

    /// Reads the job's log: when it is new to the view, when the job moved on, and on each refresh while it runs
    /// (the view then follows the end of the log).
    fn load_log(&mut self, id: u64, cx: &mut Context<Self>) {
        let (Some(repo), Some((_, job))) = (self.repo.clone(), self.job(id)) else { return };
        let (key, active) = (job.log_key(), job.is_active());
        if !active && self.log.as_ref().is_some_and(|l| l.job == id && l.key == key) {
            return;
        }
        if self.log.as_ref().is_none_or(|l| l.job != id) {
            self.log = Some(JobLog { job: id, key: String::new(), lines: Vec::new(), message: None });
        }
        let task = self.gh("GET", format!("repos/{}/{}/actions/jobs/{id}/logs", repo.0, repo.1), cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let Some(log) = this.log.as_mut().filter(|l| l.job == id) else { return };
                // A failed read leaves the key unset, so the next selection or refresh asks again.
                log.key = if result.is_ok() { key } else { String::new() };
                match result {
                    Ok(text) => {
                        log.lines = log_lines(&text);
                        log.message = None;
                        if active {
                            this.log_scroll.scroll_to_bottom();
                        }
                    }
                    // GitHub has no log for a job that hasn't finished (or started).
                    Err(_) if active => {
                        if log.lines.is_empty() {
                            log.message = Some("The log is available once the job finishes.".into());
                        }
                    }
                    Err(e) => log.message = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn can_rerun(&self, kind: Rerun) -> bool {
        let (run, job) = self.selection();
        match kind {
            Rerun::FailedJobs => run.is_some_and(WorkflowRun::can_rerun_failed),
            Rerun::AllJobs => run.is_some_and(|r| !r.is_active()),
            Rerun::Job => job.is_some_and(|j| !j.is_active()),
        }
    }

    pub fn rerun(&mut self, kind: Rerun, cx: &mut Context<Self>) {
        if !self.can_rerun(kind) {
            return;
        }
        let (Some(repo), (Some(run), job)) = (self.repo.clone(), self.selection()) else { return };
        let (endpoint, what) = match (kind, job) {
            (Rerun::FailedJobs, _) => (format!("runs/{}/rerun-failed-jobs", run.id), format!("#{}", run.run_number)),
            (Rerun::AllJobs, _) => (format!("runs/{}/rerun", run.id), format!("#{}", run.run_number)),
            (Rerun::Job, Some(job)) => (format!("jobs/{}/rerun", job.id), job.name.clone()),
            (Rerun::Job, None) => return,
        };
        let task = self.gh("POST", format!("repos/{}/{}/actions/{endpoint}", repo.0, repo.1), cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        this.notice = Some(format!("Re-run of {what} requested"));
                        this.refresh(cx);
                    }
                    Err(e) => this.error = Some(format!("Couldn't re-run: {}", e.message)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_in_browser(&self, cx: &mut App) {
        let (run, job) = self.selection();
        if let Some(url) = job.and_then(|j| j.html_url.clone()).or(run.map(|r| r.html_url.clone())) {
            cx.open_url(&url);
        }
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (i, run) in self.runs.iter().enumerate() {
            rows.push(Row::Run(i));
            if self.expanded.contains(&run.id) {
                rows.extend((0..self.jobs.get(&run.id).map_or(0, Vec::len)).map(|j| Row::Job(i, j)));
            }
        }
        rows
    }

    fn row_selection(&self, row: Row) -> Selected {
        match row {
            Row::Run(i) => Selected::Run(self.runs[i].id),
            Row::Job(i, j) => Selected::Job(self.jobs[&self.runs[i].id][j].id),
        }
    }

    /// Up and down move the selection; right and left expand and collapse a run, Enter toggles it.
    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let rows = self.rows();
        let at = rows.iter().position(|r| Some(self.row_selection(*r)) == self.selected);
        let run_of = |row: Option<&Row>| match row {
            Some(Row::Run(i) | Row::Job(i, _)) => Some(self.runs[*i].id),
            None => None,
        };
        match event.keystroke.key.as_str() {
            "down" | "up" => {
                let next = match (at, event.keystroke.key.as_str()) {
                    (None, _) => 0,
                    (Some(i), "down") => (i + 1).min(rows.len().saturating_sub(1)),
                    (Some(i), _) => i.saturating_sub(1),
                };
                if let Some(row) = rows.get(next) {
                    let selected = self.row_selection(*row);
                    self.select(selected, cx);
                }
            }
            "right" | "left" | "enter" => {
                let Some(run) = run_of(at.and_then(|i| rows.get(i))) else { return };
                let open = self.expanded.contains(&run);
                match event.keystroke.key.as_str() {
                    "right" if !open => self.toggle(run, cx),
                    "left" if open => {
                        self.toggle(run, cx);
                        self.select(Selected::Run(run), cx);
                    }
                    "enter" if matches!(self.selected, Some(Selected::Run(_))) => self.toggle(run, cx),
                    _ => return,
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    #[allow(clippy::too_many_arguments, reason = "Toolbar buttons take display attributes and GPUI bindings together")]
    fn tool(
        &self,
        id: &'static str,
        icon: &'static str,
        tip: &'static str,
        enabled: bool,
        pressed: bool,
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let p = *theme::palette(cx);
        div().debug_selector(move || id.to_owned()).child(
            div()
                .id(id)
                .size(px(22.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .when(pressed, |d| d.bg(p.selected))
                .when(!enabled, |d| d.opacity(0.4))
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                .tooltip(theme::tooltip(tip))
                .child(crate::icons::icon(icon, metrics::ICON, cx))
                .when(enabled, |d| d.on_click(cx.listener(move |this, _, _, cx| run(this, cx)))),
        )
    }

    fn placeholder(text: &'static str, p: &theme::Palette) -> Div {
        div().size_full().flex().items_center().justify_center().text_color(p.fg_muted).child(text)
    }
}

impl Focusable for ActionsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for ActionsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.started && self.repo.is_some() {
            cx.spawn(async move |this, cx| this.update(cx, |this, cx| this.start(cx)).ok()).detach();
        }
        let p = *theme::palette(cx);
        if self.repo.is_none() {
            return div().id("gh-actions").size_full().text_size(metrics::fs_ui()).child(
                div()
                    .debug_selector(|| "gh-actions-not-connected".into())
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .child("Not connected to a GitHub repository")
                    .child(
                        div()
                            .text_color(p.fg_muted)
                            .text_size(metrics::fs_small())
                            .child("The workflow runs show for a project with a github.com remote."),
                    ),
            );
        }
        let (run, job) = self.selection();
        let open_url = job.and_then(|j| j.html_url.as_ref()).is_some() || run.is_some();
        let toolbar = div()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .gap_1()
            .p_1()
            .border_r_1()
            .border_color(p.border)
            .child(self.tool(
                "gh-actions-refresh",
                "refresh",
                "Refresh Workflow Runs",
                !self.loading,
                false,
                cx,
                |this, cx| this.refresh(cx),
            ))
            .child(self.tool(
                "gh-actions-branch",
                "branch",
                "Current Branch Only",
                true,
                self.branch_only,
                cx,
                |this, cx| {
                    let on = !this.branch_only;
                    this.set_branch_only(on, cx)
                },
            ))
            .child(self.tool(
                "gh-actions-rerun-failed",
                "rerun",
                "Re-run Failed Jobs",
                self.can_rerun(Rerun::FailedJobs),
                false,
                cx,
                |this, cx| this.rerun(Rerun::FailedJobs, cx),
            ))
            .child(self.tool(
                "gh-actions-rerun-all",
                "rerun",
                "Re-run All Jobs",
                self.can_rerun(Rerun::AllJobs),
                false,
                cx,
                |this, cx| this.rerun(Rerun::AllJobs, cx),
            ))
            .child(self.tool(
                "gh-actions-rerun-job",
                "run",
                "Re-run Job",
                self.can_rerun(Rerun::Job),
                false,
                cx,
                |this, cx| this.rerun(Rerun::Job, cx),
            ))
            .child(self.tool(
                "gh-actions-open",
                "external-link",
                "Open Workflow Run in Browser",
                open_url,
                false,
                cx,
                |this, cx| this.open_in_browser(cx),
            ));

        let now = jiff::Timestamp::now();
        let rows: Vec<AnyElement> = self
            .rows()
            .into_iter()
            .enumerate()
            .map(|(n, row)| {
                let selected = Some(self.row_selection(row)) == self.selected;
                let (indent, chevron, icon, label, detail, id) = match row {
                    Row::Run(i) => {
                        let r = &self.runs[i];
                        let chevron = if self.expanded.contains(&r.id) { "chevron-down" } else { "chevron-right" };
                        (px(4.), Some(chevron), r.outcome().icon(), r.display_title.clone(), r.detail(now), r.id)
                    }
                    Row::Job(i, j) => {
                        let job = &self.jobs[&self.runs[i].id][j];
                        let detail = duration(job.started_at.as_deref(), job.completed_at.as_deref(), now);
                        (px(26.), None, job.outcome().icon(), job.name.clone(), detail, job.id)
                    }
                };
                let selector = match row {
                    Row::Run(_) => format!("gh-actions-run-{id}"),
                    Row::Job(..) => format!("gh-actions-job-{id}"),
                };
                div()
                    .id(("gh-actions-row", n))
                    .debug_selector(move || selector.clone())
                    .h(px(24.))
                    .pl(indent)
                    .pr_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                    .child(
                        div()
                            .id(("gh-actions-chevron", n))
                            .w(px(16.))
                            .flex_none()
                            .children(chevron.map(|c| crate::icons::icon(c, metrics::ICON, cx)))
                            .when(chevron.is_some(), |d| {
                                d.on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let run = this.row_selection(row);
                                        if let Selected::Run(id) = run {
                                            this.toggle(id, cx);
                                        }
                                    }),
                                )
                            }),
                    )
                    .child(crate::icons::icon(icon, metrics::ICON, cx))
                    .child(div().flex_none().max_w(relative(0.6)).truncate().child(label))
                    .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(detail))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        let selected = this.row_selection(row);
                        this.select(selected, cx);
                        if let (Selected::Run(id), 2) = (selected, event.click_count()) {
                            this.toggle(id, cx);
                        }
                    }))
                    .into_any_element()
            })
            .collect();
        let empty = if !rows.is_empty() {
            None
        } else if self.loading {
            Some("Loading\u{2026}".to_owned())
        } else if let (true, Some(branch)) = (self.branch_only, &self.branch) {
            Some(format!("No workflow runs for {branch}"))
        } else {
            Some("No workflow runs".to_owned())
        };
        let status = self.error.clone().map(|e| (e, p.danger)).or(self.notice.clone().map(|n| (n, p.fg_muted)));
        let list = div()
            .id("gh-actions-runs")
            .debug_selector(|| "gh-actions-runs".into())
            .w(relative(0.45))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(p.border)
            .children(status.map(|(text, color)| {
                div()
                    .debug_selector(|| "gh-actions-status".into())
                    .px_2()
                    .py_1()
                    .text_color(color)
                    .text_size(metrics::fs_small())
                    .child(text)
            }))
            .child(
                div()
                    .id("gh-actions-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows)
                    .children(empty.map(|e| div().p_2().text_color(p.fg_muted).child(e))),
            );
        let log = match (&self.log, job) {
            (Some(log), Some(job)) if log.job == job.id => div()
                .id("gh-actions-log")
                .debug_selector(|| "gh-actions-log".into())
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.log_scroll)
                .p_1()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics::fs_small())
                .children(log.message.clone().map(|m| div().text_color(p.fg_muted).child(m)))
                .children(log.lines.iter().enumerate().map(|(i, l)| {
                    div()
                        .debug_selector(move || format!("gh-actions-log-line-{i}"))
                        .whitespace_nowrap()
                        .when(l.error, |d| d.text_color(p.danger))
                        .child(if l.text.is_empty() { " ".to_owned() } else { l.text.clone() })
                }))
                .into_any_element(),
            _ => Self::placeholder("Select a job to see its log", &p).into_any_element(),
        };
        div()
            .id("gh-actions")
            .key_context("GitHubActions")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.on_key(event, cx)))
            .size_full()
            .flex()
            .flex_row()
            .text_size(metrics::fs_ui())
            .child(toolbar)
            .child(list)
            .child(div().flex_1().min_w_0().h_full().child(log))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn ts(s: &str) -> jiff::Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn runs_of_a_branch_encode_its_name() {
        let repo = ("octo".to_owned(), "demo".to_owned());
        assert_eq!(runs_endpoint(&repo, None), "repos/octo/demo/actions/runs?per_page=30");
        assert_eq!(
            runs_endpoint(&repo, Some("feature/a b")),
            "repos/octo/demo/actions/runs?per_page=30&branch=feature%2Fa%20b"
        );
    }

    #[test]
    fn outcomes_and_reruns_follow_status_and_conclusion() {
        assert_eq!(Outcome::of(Some("in_progress"), None), Outcome::Pending);
        assert_eq!(Outcome::of(Some("queued"), Some("failure")), Outcome::Pending);
        assert_eq!(Outcome::of(Some("completed"), Some("success")), Outcome::Success);
        assert_eq!(Outcome::of(Some("completed"), Some("timed_out")), Outcome::Failed);
        assert_eq!(Outcome::of(Some("completed"), Some("action_required")), Outcome::Warning);
        assert_eq!(Outcome::of(Some("completed"), Some("skipped")), Outcome::Skipped);
        let run = |status: &str, conclusion: Option<&str>| WorkflowRun {
            status: Some(status.into()),
            conclusion: conclusion.map(Into::into),
            ..Default::default()
        };
        assert!(run("completed", Some("failure")).can_rerun_failed());
        assert!(run("completed", Some("cancelled")).can_rerun_failed());
        assert!(!run("completed", Some("success")).can_rerun_failed());
        assert!(!run("in_progress", None).can_rerun_failed());
    }

    #[test]
    fn durations_read_like_the_web() {
        let now = ts("2024-01-01T02:00:00Z");
        assert_eq!(duration(Some("2024-01-01T00:00:00Z"), Some("2024-01-01T00:00:12Z"), now), "12s");
        assert_eq!(duration(Some("2024-01-01T00:00:00Z"), Some("2024-01-01T00:05:03Z"), now), "5m 03s");
        assert_eq!(duration(Some("2024-01-01T00:00:00Z"), None, now), "2h 00m");
        assert_eq!(duration(None, None, now), "");
    }

    #[test]
    fn a_job_log_loses_timestamps_and_group_markers() {
        let text = "\u{feff}2024-01-01T00:00:01.1234567Z ##[group]Run cargo test\n\
                    2024-01-01T00:00:02.0000000Z \u{1b}[36mcompiling\u{1b}[0m\n\
                    2024-01-01T00:00:03.0000000Z ##[endgroup]\n\
                    2024-01-01T00:00:04.0000000Z ##[error]Process completed with exit code 1.\n\
                    plain line\n\n";
        assert_eq!(
            log_lines(text),
            [
                LogLine { error: false, text: "\u{25be} Run cargo test".into() },
                LogLine { error: false, text: "compiling".into() },
                LogLine { error: true, text: "Process completed with exit code 1.".into() },
                LogLine { error: false, text: "plain line".into() },
            ]
        );
    }

    #[test]
    fn a_run_detail_names_workflow_event_branch_commit_and_age() {
        let run = WorkflowRun {
            name: Some("CI".into()),
            run_number: 12,
            event: "push".into(),
            head_branch: Some("main".into()),
            head_sha: "1a2b3c4d5e".into(),
            created_at: "2024-01-01T00:00:00Z".into(),
            ..Default::default()
        };
        assert_eq!(
            run.detail(ts("2024-01-01T03:00:00Z")),
            "CI #12 \u{b7} push \u{b7} main \u{b7} 1a2b3c4 \u{b7} 3 hours ago"
        );
        let pr = WorkflowRun { pull_requests: vec![PullRef { number: 7 }], ..run };
        assert!(pr.detail(ts("2024-01-01T03:00:00Z")).contains("\u{b7} #7 \u{b7}"));
    }
}
