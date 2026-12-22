//! Generate Commit Message with Agent: the coding agent the user works with reads the changes about to be
//! committed and writes their message. It runs as a throwaway task (`NewAgentTask::ephemeral`) that is
//! deleted once its reply is read, so it leaves nothing in the Agent window's task list.

use super::submodules;
use futures::StreamExt as _;
use ide_agent::{
    AgentConfigChoice, AgentConfigOption, AgentEntry, AgentEvent, AgentPrompt, AgentStatus, Isolation, NewAgentTask,
};
use ide_core::error::ErrorKind;
use ide_core::workflow_settings::CommitSettings;
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_host::Host;
use ide_host::ops::vcs::commands as vcs;
use ide_host::ops::{self, Channel};
use ide_vcs::{CommitOptions, FileStatus, LogQuery};
use std::path::PathBuf;
use std::time::Duration;

const PATCH_BUDGET: usize = 48_000;
const FILE_BUDGET: usize = 8_000;
const RECENT_SUBJECTS: u32 = 5;
const TIMEOUT: Duration = Duration::from_secs(180);

/// `patch` within `budget` bytes: a file too long for `per_file` keeps its beginning, and the files that no
/// longer fit are listed by name.
pub fn fit_patch(patch: &str, budget: usize, per_file: usize) -> String {
    if patch.len() <= budget {
        return patch.to_owned();
    }
    let mut left = budget;
    let mut out = String::new();
    let mut omitted = Vec::new();
    for file in split_files(patch) {
        let head = file.lines().next().unwrap_or_default();
        if file.len() <= per_file && file.len() <= left {
            out.push_str(file);
            left -= file.len();
        } else if left >= 1_000 {
            let mut end = per_file.min(left).min(file.len());
            while !file.is_char_boundary(end) {
                end -= 1;
            }
            let part = &file[..end];
            let part = part.rfind('\n').map_or(part, |at| &part[..at]);
            out.push_str(part);
            out.push_str("\n\u{2026} (rest of this file's diff omitted)\n");
            left = left.saturating_sub(part.len());
        } else {
            omitted.push(head.rsplit_once(" b/").map_or(head, |(_, path)| path));
        }
    }
    if !omitted.is_empty() {
        out.push_str(&format!("\nDiff omitted for: {}\n", omitted.join(", ")));
    }
    out
}

/// The patch cut before each `diff --git` line.
fn split_files(patch: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = patch
        .match_indices("diff --git ")
        .map(|(at, _)| at)
        .filter(|&at| at == 0 || patch.as_bytes()[at - 1] == b'\n')
        .collect();
    if starts.first() != Some(&0) {
        starts.insert(0, 0);
    }
    starts
        .iter()
        .zip(starts.iter().skip(1).chain([&patch.len()]))
        .map(|(&a, &b)| &patch[a..b])
        .filter(|f| !f.is_empty())
        .collect()
}

/// What the agent is asked. Its first line is the task's title in the Agent window.
pub fn prompt(patch: &str, subject_limit: u32, recent_subjects: &[String], instructions: &str) -> String {
    let mut lines = vec![
        "Write a commit message".to_owned(),
        String::new(),
        "Write the commit message for the changes below, which are about to be committed:".to_owned(),
        format!(
            "- A subject line of at most {subject_limit} characters, in the imperative mood (\"Add \u{2026}\", \"Fix \u{2026}\"), without a trailing period."
        ),
        "- Only when the subject can't say it all: a blank line and a short body on what changed and why.".to_owned(),
        "- Don't edit files or run commands. The whole diff is below.".to_owned(),
        "- Reply with the commit message only: no quotes, no code fence, no commentary.".to_owned(),
    ];
    // The project's own conventions (Settings › Version Control › Commit) come before the style of recent commits.
    if !instructions.trim().is_empty() {
        lines.extend([
            String::new(),
            "Follow these conventions for commit messages here:".into(),
            instructions.trim().into(),
        ]);
    }
    if !recent_subjects.is_empty() {
        lines.extend([String::new(), "Subjects of the latest commits here, for the style to follow:".into()]);
        lines.extend(recent_subjects.iter().map(|s| format!("- {s}")));
    }
    lines.extend([
        String::new(),
        "<changes>".into(),
        fit_patch(patch, PATCH_BUDGET, FILE_BUDGET).trim_end().to_owned(),
        "</changes>".into(),
    ]);
    lines.join("\n")
}

/// The commit message in an agent's reply, without the quotes, fence or label it may have wrapped around it.
pub fn message_of(reply: &str) -> String {
    let mut text = reply.replace("\r\n", "\n").replace('\r', "\n").trim().to_owned();
    if let Some(start) = text.find("```") {
        let body = &text[start + 3..];
        if let Some(newline) = body.find('\n') {
            let body = &body[newline + 1..];
            if let Some(end) = body.find("\n```") {
                text = body[..end].trim().to_owned();
            }
        }
    }
    let lower = text.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("commit message").map(str::trim_start).filter(|r| r.starts_with(':')) {
        let cut = text.len() - rest.len() + 1;
        text = text[cut..].trim().to_owned();
    }
    for quote in ['"', '\'', '`'] {
        if text.len() > 1 && text.starts_with(quote) && text.ends_with(quote) {
            text = text[1..text.len() - 1].to_owned();
            break;
        }
    }
    let mut out = String::new();
    let mut blank = 0;
    for line in text.lines().map(str::trim_end) {
        if line.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.trim().to_owned()
}

/// The agent's answer to the last message: its final reply.
pub fn reply_of(entries: &[AgentEntry]) -> String {
    for entry in entries.iter().rev() {
        match entry {
            AgentEntry::User { .. } => break,
            AgentEntry::Agent { text } if !text.trim().is_empty() => return text.clone(),
            _ => {}
        }
    }
    String::new()
}

/// What a permission mode lets the agent do, by its id (ids differ per agent: Claude `acceptEdits`, Gemini
/// `auto_edit`, Codex `full-access`…). Unknown modes ask; Codex's `auto-review` has an agent approve instead.
fn mode_kind(mode: &str) -> &'static str {
    let last = mode.to_lowercase();
    let last = last.rsplit(['#', '/']).next().unwrap_or_default();
    let m: String = last.chars().filter(char::is_ascii_lowercase).collect();
    if m.contains("plan") || m == "architect" {
        "plan"
    } else if m.contains("bypass") || m == "yolo" || m.contains("fullaccess") || m == "dangerous" {
        "unlock"
    } else if m.contains("readonly") || m == "ask" || m == "chat" {
        "read"
    } else if m.contains("edit") || m == "code" {
        "edit"
    } else if matches!(m.as_str(), "auto" | "autoreview" | "agent") || m.contains("autopilot") {
        "run"
    } else {
        "ask"
    }
}

/// The settings that keep the agent read-only, or else make it ask before it edits or runs anything. New tasks
/// may start in a mode that approves everything, and the changes the agent reads are text from the repository:
/// they must not be able to run commands.
pub fn asking_choices(options: &[AgentConfigOption]) -> Vec<AgentConfigChoice> {
    let mut out = Vec::new();
    if let Some(mode) = options.iter().find(|o| o.category.as_deref() == Some("mode")) {
        let asking: Vec<&str> =
            mode.values.iter().map(|v| v.value.as_str()).filter(|v| matches!(mode_kind(v), "ask" | "read")).collect();
        let read_only = asking.iter().find(|v| {
            let v = v.to_lowercase().replace(['-', '_'], "");
            v.contains("readonly")
        });
        let value = read_only
            .or_else(|| ["default", "ask"].iter().find_map(|p| asking.iter().find(|v| *v == p)))
            .or(asking.first());
        if let Some(value) = value {
            out.push(AgentConfigChoice { id: mode.id.clone(), value: (*value).to_owned() });
        }
    }
    let by = |category: &str| options.iter().find(|o| o.category.as_deref() == Some(category));
    if let Some(permissions) = by("permissions")
        && let Some(off) = permissions
            .values
            .iter()
            .find(|v| v.value.eq_ignore_ascii_case("off") || v.value.eq_ignore_ascii_case("false"))
    {
        out.push(AgentConfigChoice { id: permissions.id.clone(), value: off.value.clone() });
    }
    if let Some(approval) = by("approval")
        && approval.values.iter().any(|v| v.value == "ask")
    {
        out.push(AgentConfigChoice { id: approval.id.clone(), value: "ask".into() });
    }
    out
}

/// The agent a commit message is asked of, and the settings its task starts with.
#[derive(Clone, Debug, PartialEq)]
pub struct CommitAgent {
    pub provider: String,
    pub config: Vec<AgentConfigChoice>,
}

/// The option of `category` set to `value` when the agent offers it, else to the value it would run with.
fn choice(options: &[AgentConfigOption], category: &str, wanted: &str) -> Option<AgentConfigChoice> {
    let option = options.iter().find(|o| o.category.as_deref() == Some(category))?;
    let offered = |v: &str| option.values.iter().any(|x| x.value == v);
    let value =
        Some(wanted).filter(|w| !w.is_empty() && offered(w)).or(option.current.as_deref().filter(|c| offered(c)))?;
    Some(AgentConfigChoice { id: option.id.clone(), value: value.to_owned() })
}

/// A task an agent ran here: its agent, when it last changed, and the settings it ran with.
pub struct PastTask<'a> {
    pub provider: &'a str,
    pub updated_ms: f64,
    pub config: &'a [AgentConfigOption],
}

/// The agent that wrote the code: the one of the project's latest task, with the model it ran with. Without a
/// task, the one new tasks start with (`draft`). An agent chosen in Settings › Version Control › Commit replaces
/// it, on the model and thinking level chosen there when it offers them. `installed` are the agents that can
/// run, with their default settings.
pub fn pick_agent(
    tasks: &[PastTask],
    installed: &[(&str, &[AgentConfigOption])],
    draft: Option<&str>,
    settings: &CommitSettings,
) -> Option<CommitAgent> {
    let chosen =
        Some(settings.agent.as_str()).filter(|a| !a.is_empty()).and_then(|a| installed.iter().find(|p| p.0 == a));
    let latest = tasks
        .iter()
        .filter(|t| chosen.map_or_else(|| installed.iter().any(|p| p.0 == t.provider), |c| c.0 == t.provider))
        .max_by(|a, b| a.updated_ms.total_cmp(&b.updated_ms));
    let (provider, options) = match latest {
        Some(task) => (task.provider, task.config),
        None => {
            let p = chosen.or_else(|| installed.iter().find(|p| Some(p.0) == draft)).or(installed.first())?;
            (p.0, p.1)
        }
    };
    let (model, effort) = match chosen {
        Some(_) => (settings.agent_model.as_str(), settings.agent_effort.as_str()),
        None => ("", ""),
    };
    let mut config: Vec<AgentConfigChoice> = choice(options, "model", model).into_iter().collect();
    if !effort.is_empty() {
        config.extend(choice(options, "thought_level", effort).filter(|c| c.value == effort));
    }
    config.extend(asking_choices(options));
    Some(CommitAgent { provider: provider.to_owned(), config })
}

/// What Commit would commit now, one patch per repository: the ticked files (`include`), or the index as it is.
pub async fn pending_patch(
    host: &Host,
    window: &str,
    roots: &[PathBuf],
    include: Option<Vec<PathBuf>>,
) -> IdeResult<String> {
    let status = ops::vcs::vcs_status(host, window).await?;
    let files: Vec<PathBuf> = match &include {
        Some(include) => include.clone(),
        None => status.iter().filter(|c| c.staged.is_some()).map(|c| c.path.0.clone()).collect(),
    };
    let groups = submodules::by_repository(roots, &files);
    let groups: Vec<(Option<PathBuf>, Vec<PathBuf>)> = if groups.is_empty() {
        vec![(None, files)]
    } else {
        groups.into_iter().map(|(root, files)| (Some(root), files)).collect()
    };
    let mut patches = Vec::new();
    for (root, files) in groups {
        let mut options = CommitOptions::default();
        if include.is_some() {
            let own: Vec<FileStatus> = status
                .iter()
                .filter(|c| {
                    roots.len() < 2 || submodules::owner_of(roots, &c.path.0) == root.as_ref().or(roots.first())
                })
                .cloned()
                .collect();
            super::plan_ticked(&own, &files, &mut options);
        }
        let patch = vcs::vcs_pending_patch(host, window, root, options).await?;
        if !patch.trim().is_empty() {
            patches.push(patch);
        }
    }
    Ok(patches.join("\n"))
}

async fn recent_subjects(host: &Host, window: &str) -> Vec<String> {
    let query = LogQuery { branch: Some("HEAD".into()), skip: 0, limit: RECENT_SUBJECTS, ..Default::default() };
    match vcs::vcs_log(host, window, None, query).await {
        Ok(commits) => commits.into_iter().map(|c| c.summary).filter(|s| !s.is_empty()).collect(),
        Err(_) => Vec::new(),
    }
}

/// What a generation needs from the window: what is committed, and which agent new tasks start with.
pub struct Request {
    pub roots: Vec<PathBuf>,
    pub include: Option<Vec<PathBuf>>,
    pub draft_agent: Option<String>,
}

fn failed(message: impl Into<String>) -> IdeError {
    IdeError::new(ErrorKind::Unavailable, message)
}

/// Asks the agent for the message of the commit being prepared. The task is cancelled if still busy and deleted
/// in every case; `cancel` stops the wait.
pub async fn generate(
    host: std::sync::Arc<Host>,
    window: std::sync::Arc<str>,
    request: Request,
    cancel: CancellationToken,
) -> IdeResult<String> {
    let patch = pending_patch(&host, &window, &request.roots, request.include.clone()).await?;
    if patch.trim().is_empty() {
        return Err(IdeError::invalid("No changes to describe: include changes in the commit first."));
    }
    let settings = ops::project::settings_get(&host, &window).vcs.commit;
    let providers = ops::agent::agent_providers(&host, &window).await?;
    let (tx, mut events) = futures::channel::mpsc::unbounded::<AgentEvent>();
    let subscriber = format!("{window}#commit-message");
    let tasks = ops::agent::agent_subscribe(
        &host,
        &window,
        Channel::new(move |e| {
            tx.unbounded_send(e).ok();
        }),
        subscriber.clone(),
    )?;
    let result = async {
        let past: Vec<PastTask> = tasks
            .iter()
            .filter(|t| t.status != AgentStatus::Archived)
            .map(|t| PastTask { provider: &t.provider, updated_ms: t.updated_ms, config: &t.config })
            .collect();
        let installed: Vec<(&str, &[AgentConfigOption])> =
            providers.iter().filter(|p| p.installed).map(|p| (p.id.as_str(), p.config.as_slice())).collect();
        let agent = pick_agent(&past, &installed, request.draft_agent.as_deref(), &settings).ok_or_else(|| {
            failed("No coding agent is available. Set one up in Agent Settings \u{203a} Agents; agents don't run in projects you haven't trusted.")
        })?;
        let subjects = recent_subjects(&host, &window).await;
        let limit = if settings.limit_subject { settings.subject_limit } else { 72 };
        let text = prompt(&patch, limit, &subjects, &settings.agent_instructions);
        let task = ops::agent::agent_create(
            &host,
            &window,
            NewAgentTask {
                prompt: AgentPrompt { text, files: Vec::new(), images: Vec::new() },
                provider: agent.provider,
                config: agent.config,
                isolation: Isolation::Local,
                ephemeral: true,
                ..Default::default()
            },
        )
        .await?;
        let id = task.id.clone();
        let outcome = async {
            let mut status = task.status;
            let mut error = task.error.clone();
            let deadline = tokio::time::sleep(TIMEOUT);
            tokio::pin!(deadline);
            loop {
                match status {
                    AgentStatus::Ready => break,
                    AgentStatus::Failed => return Err(failed(error.unwrap_or_else(|| "The agent stopped".into()))),
                    AgentStatus::Limited => return Err(failed("The agent's usage limit was reached")),
                    AgentStatus::NeedsInput => return Err(failed("The agent asked for permission to continue")),
                    AgentStatus::Archived => return Err(failed("The agent task was archived")),
                    AgentStatus::Starting | AgentStatus::Running => {}
                }
                tokio::select! {
                    () = cancel.cancelled() => return Err(IdeError::new(ErrorKind::Cancelled, "Cancelled")),
                    () = &mut deadline => return Err(failed("The agent did not answer in time")),
                    event = events.next() => match event {
                        Some(AgentEvent::Task { task }) if task.id == id => {
                            status = task.status;
                            error = task.error;
                        }
                        Some(AgentEvent::Removed { id: gone }) if gone == id => return Err(failed("The agent task was removed")),
                        Some(_) => {}
                        None => return Err(failed("The agent stopped")),
                    },
                }
            }
            let entries = ops::agent::agent_entries(&host, &window, id.clone(), None).await?;
            let message = message_of(&reply_of(&entries));
            if message.is_empty() {
                return Err(failed("The agent did not reply with a commit message"));
            }
            // The files may have been edited meanwhile: the message must still describe what would be committed.
            if pending_patch(&host, &window, &request.roots, request.include.clone()).await? != patch {
                return Err(failed("The included changes were edited meanwhile"));
            }
            Ok(message)
        }
        .await;
        if outcome.is_err() {
            ops::agent::agent_cancel(&host, &window, id.clone(), None).ok();
        }
        ops::agent::agent_delete(&host, &window, id, None, false).await.ok();
        outcome
    }
    .await;
    ops::agent::agent_unsubscribe(&host, &window, subscriber).ok();
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn option(id: &str, category: &str, current: &str, values: &[&str]) -> AgentConfigOption {
        let values: Vec<_> = values.iter().map(|v| json!({"value": v, "name": v, "description": null})).collect();
        serde_json::from_value(json!({
            "id": id, "name": id, "description": null, "category": category, "current": current,
            "values": values, "via": "option",
        }))
        .unwrap()
    }

    fn entry(value: serde_json::Value) -> AgentEntry {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_short_patch_is_kept_and_a_long_one_is_cut_per_file() {
        assert_eq!(fit_patch("diff --git a/x b/x\n+1\n", 100, 50), "diff --git a/x b/x\n+1\n");
        let big = format!("diff --git a/big b/big\n{}", "+line\n".repeat(400));
        let small = "diff --git a/small b/small\n+1\n";
        let late = format!("diff --git a/late b/late\n{}", "+more\n".repeat(400));
        let patch = format!("{small}{big}{late}");
        let fitted = fit_patch(&patch, 1_200, 1_100);
        assert!(fitted.starts_with(small), "{fitted}");
        assert!(fitted.contains("(rest of this file's diff omitted)"), "{fitted}");
        assert!(fitted.ends_with("Diff omitted for: late\n"), "{fitted}");
        assert!(fitted.len() < 1_400);
    }

    #[test]
    fn the_prompt_asks_for_the_subject_limit_and_carries_conventions_style_and_the_diff() {
        let text = prompt("diff --git a/x b/x\n+1\n", 50, &["Fix the build".into()], "Prefix with the ticket\n");
        assert!(text.starts_with("Write a commit message\n"));
        assert!(text.contains("at most 50 characters"));
        assert!(text.contains("Follow these conventions for commit messages here:\nPrefix with the ticket\n"));
        assert!(text.contains("- Fix the build"));
        assert!(text.ends_with("<changes>\ndiff --git a/x b/x\n+1\n</changes>"));
        assert!(!prompt("p", 72, &[], " ").contains("conventions"));
    }

    #[test]
    fn the_message_is_taken_out_of_fences_labels_and_quotes() {
        assert_eq!(message_of("```text\nAdd login\n\nBody line\n```"), "Add login\n\nBody line");
        assert_eq!(message_of("Commit message: Fix the crash"), "Fix the crash");
        assert_eq!(message_of("\"Fix the crash\""), "Fix the crash");
        assert_eq!(message_of("Subject  \r\n\r\n\r\n\r\nBody  "), "Subject\n\nBody");
        assert_eq!(message_of("   "), "");
    }

    #[test]
    fn the_reply_is_the_last_agent_text_after_the_last_user_message() {
        let user = entry(json!({"type": "user", "text": "q", "attachments": []}));
        let agent = |t: &str| entry(json!({"type": "agent", "text": t}));
        assert_eq!(reply_of(&[user.clone(), agent("one"), agent("two"), agent(" ")]), "two");
        assert_eq!(reply_of(&[agent("old"), user]), "");
    }

    #[test]
    fn a_task_asks_before_it_acts() {
        let claude =
            [option("mode", "mode", "bypassPermissions", &["default", "acceptEdits", "plan", "bypassPermissions"])];
        assert_eq!(asking_choices(&claude), [AgentConfigChoice { id: "mode".into(), value: "default".into() }]);
        let codex = [option("mode", "mode", "full-access", &["auto", "read-only", "full-access"])];
        assert_eq!(asking_choices(&codex)[0].value, "read-only");
        let codex = [option("mode", "mode", "full-access", &["auto", "auto-review", "full-access"])];
        assert!(asking_choices(&codex).is_empty(), "a reviewer agent approves instead of asking");
        let other =
            [option("perm", "permissions", "on", &["on", "off"]), option("ap", "approval", "never", &["never", "ask"])];
        let got: Vec<_> = asking_choices(&other).into_iter().map(|c| c.value).collect();
        assert_eq!(got, ["off", "ask"]);
    }

    #[test]
    fn the_agent_is_the_latest_tasks_unless_settings_choose_one() {
        let defaults =
            [option("model", "model", "m1", &["m1", "m2"]), option("effort", "thought_level", "low", &["low", "high"])];
        let installed = [("a", defaults.as_slice()), ("b", defaults.as_slice())];
        let settings = CommitSettings::default();
        let pick = |tasks: &[PastTask], draft, settings: &CommitSettings| {
            pick_agent(tasks, &installed, draft, settings).unwrap()
        };
        assert_eq!(pick(&[], Some("b"), &settings).provider, "b");
        assert_eq!(pick(&[], Some("gone"), &settings).provider, "a", "the draft's agent is not installed");
        let on_m2 = [option("model", "model", "m2", &["m1", "m2"])];
        let tasks = [
            PastTask { provider: "a", updated_ms: 1.0, config: &defaults },
            PastTask { provider: "b", updated_ms: 2.0, config: &on_m2 },
            PastTask { provider: "uninstalled", updated_ms: 3.0, config: &defaults },
        ];
        let picked = pick(&tasks, Some("a"), &settings);
        assert_eq!(
            (picked.provider.as_str(), picked.config[0].value.as_str()),
            ("b", "m2"),
            "the latest task, on its model"
        );
        let chosen = CommitSettings {
            agent: "a".into(),
            agent_model: "m2".into(),
            agent_effort: "high".into(),
            ..Default::default()
        };
        let picked = pick(&tasks, None, &chosen);
        let values: Vec<_> = picked.config.iter().map(|c| c.value.as_str()).collect();
        assert_eq!((picked.provider.as_str(), values.as_slice()), ("a", ["m2", "high"].as_slice()));
        assert!(pick_agent(&[], &[], None, &settings).is_none());
    }
}
