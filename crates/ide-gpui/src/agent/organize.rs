//! The task list's sections and filter (`model.ts` `groupTasks`, `taskSearch.ts`): what waits for the user first, the
//! archived last; search matches the title loosely and the folder and branch by word.

use ide_agent::{AgentAttentionReason, AgentStatus, AgentTask};

/// A section of the task list, in attention order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Group {
    NeedsInput,
    Failed,
    Limited,
    Running,
    Interrupted,
    Ready,
    /// Runs of automations that wait for nothing.
    Automated,
    Archived,
}

impl Group {
    pub const ALL: [Group; 8] = [
        Group::NeedsInput,
        Group::Failed,
        Group::Limited,
        Group::Running,
        Group::Interrupted,
        Group::Ready,
        Group::Automated,
        Group::Archived,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Group::NeedsInput => "Needs Input",
            Group::Failed => "Failed",
            Group::Limited => "Usage Limit",
            Group::Running => "Running",
            Group::Interrupted => "Interrupted",
            Group::Ready => "Ready to Review",
            Group::Automated => "Automations",
            Group::Archived => "Archived",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Group::NeedsInput => "needs-input",
            Group::Failed => "failed",
            Group::Limited => "limited",
            Group::Running => "running",
            Group::Interrupted => "interrupted",
            Group::Ready => "ready",
            Group::Automated => "automations",
            Group::Archived => "archived",
        }
    }
}

/// What `task` is doing (a ready task whose last turn was cut off is interrupted).
pub fn group_of(task: &AgentTask) -> Group {
    match task.status {
        AgentStatus::Ready if task.interrupted.is_some() => Group::Interrupted,
        AgentStatus::NeedsInput => Group::NeedsInput,
        AgentStatus::Failed => Group::Failed,
        AgentStatus::Limited => Group::Limited,
        AgentStatus::Running | AgentStatus::Starting => Group::Running,
        AgentStatus::Ready => Group::Ready,
        AgentStatus::Archived => Group::Archived,
    }
}

/// The section `task` is listed in: the runs of automations have their own, unless they wait for the user.
pub fn section_of(task: &AgentTask) -> Group {
    match group_of(task) {
        group @ (Group::Archived | Group::NeedsInput | Group::Failed | Group::Limited) => group,
        _ if task.automation.is_some() => Group::Automated,
        group => group,
    }
}

/// The title in the list: without the `(#3)` an automated run's ends with, as the row shows its number.
pub fn display_title(task: &AgentTask) -> &str {
    let run = task.automation.as_ref().and_then(|auto| {
        let number = task.title.strip_prefix(auto.automation_name.as_str())?.strip_prefix(" (#")?.strip_suffix(')')?;
        (!number.is_empty() && number.bytes().all(|b| b.is_ascii_digit())).then_some(auto.automation_name.as_str())
    });
    run.unwrap_or(&task.title)
}

/// The non-empty sections of `tasks` that match `query`: active ones newest first, archived ones by last change,
/// automated runs that work first, then by last change.
pub fn sections<'a>(tasks: &'a [AgentTask], query: &str) -> Vec<(Group, Vec<&'a AgentTask>)> {
    Group::ALL
        .into_iter()
        .map(|group| {
            let mut members: Vec<&AgentTask> =
                tasks.iter().filter(|t| section_of(t) == group && matches(t, query)).collect();
            if group == Group::Archived {
                members.sort_by(|a, b| b.updated_ms.total_cmp(&a.updated_ms));
            } else if group == Group::Automated {
                members.sort_by(|a, b| group_of(a).cmp(&group_of(b)).then(b.updated_ms.total_cmp(&a.updated_ms)));
            } else {
                members
                    .sort_by(|a, b| b.created_ms.total_cmp(&a.created_ms).then(b.updated_ms.total_cmp(&a.updated_ms)));
            }
            (group, members)
        })
        .filter(|(_, members)| !members.is_empty())
        .collect()
}

/// Whether `task` matches the filter: its title holds the query's letters in order, or its folder or branch has a
/// word starting with it.
pub fn matches(task: &AgentTask, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let title = task.title.to_lowercase();
    if title.contains(&q) || subsequence(&title, &q) {
        return true;
    }
    let folder =
        task.project_root.as_ref().unwrap_or(&task.cwd).0.file_name().map(|n| n.to_string_lossy().into_owned());
    [folder, task.branch.clone()].into_iter().flatten().any(|text| word_start(&text, &q))
}

fn subsequence(text: &str, query: &str) -> bool {
    let mut chars = text.chars();
    query.chars().filter(|c| !c.is_whitespace()).all(|q| chars.any(|c| c == q))
}

fn word_start(text: &str, query: &str) -> bool {
    let lower = text.to_lowercase();
    lower
        .match_indices(query)
        .any(|(at, _)| at == 0 || lower[..at].ends_with(|c: char| c.is_whitespace() || "_-./\\:".contains(c)))
}

/// Whether `task` waits for the user: input, a failure, an interrupted turn, or a reply not seen yet.
pub fn wants_attention(task: &AgentTask) -> bool {
    task.status != AgentStatus::Archived
        && (task.unread || matches!(group_of(task), Group::NeedsInput | Group::Failed | Group::Interrupted))
}

/// What the notification of an attention event says.
pub fn attention_text(title: &str, reason: AgentAttentionReason) -> String {
    match reason {
        AgentAttentionReason::Finished => format!("Agent task \u{201c}{title}\u{201d} finished."),
        AgentAttentionReason::Input => format!("Agent task \u{201c}{title}\u{201d} needs your input."),
        AgentAttentionReason::Failed => format!("Agent task \u{201c}{title}\u{201d} failed."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_core::IpcPath;

    fn task(id: &str, title: &str, status: AgentStatus, created: f64) -> AgentTask {
        let mut t: AgentTask = serde_json::from_value(serde_json::json!({
            "id": id, "title": title, "provider": "p", "model": null, "status": status, "isolation": "local",
            "cwd": "/work/shop", "branch": "agent/fix-login", "base": null, "baseCommit": null, "error": null,
            "createdMs": created, "updatedMs": created, "config": [], "commands": [], "usage": null, "queue": []
        }))
        .unwrap();
        t.cwd = IpcPath("/work/shop".into());
        t
    }

    #[test]
    fn sections_put_waiting_tasks_first() {
        let tasks = vec![
            task("a", "Old ready", AgentStatus::Ready, 1.),
            task("b", "Asks", AgentStatus::NeedsInput, 2.),
            task("c", "New ready", AgentStatus::Ready, 3.),
            task("d", "Gone", AgentStatus::Archived, 4.),
        ];
        let shown: Vec<_> = sections(&tasks, "")
            .into_iter()
            .map(|(g, m)| (g, m.iter().map(|t| t.id.as_str()).collect::<Vec<_>>()))
            .collect();
        assert_eq!(
            shown,
            [(Group::NeedsInput, vec!["b"]), (Group::Ready, vec!["c", "a"]), (Group::Archived, vec!["d"])]
        );
    }

    #[test]
    fn automated_runs_have_their_own_section_until_they_wait_for_the_user() {
        let run = |id: &str, title: &str, status, created| {
            let mut t = task(id, title, status, created);
            t.automation = serde_json::from_value(serde_json::json!({
                "automationId": "auto", "automationName": "Triage", "runId": id, "runNumber": 3,
                "triggerSummary": "Manual"
            }))
            .unwrap();
            t
        };
        let tasks = vec![
            run("done", "Triage (#3)", AgentStatus::Ready, 3.),
            run("works", "Triage (#4)", AgentStatus::Running, 1.),
            run("asks", "Triage (#5)", AgentStatus::NeedsInput, 2.),
            task("own", "Mine", AgentStatus::Ready, 1.),
        ];
        let shown: Vec<_> = sections(&tasks, "")
            .into_iter()
            .map(|(g, m)| (g, m.iter().map(|t| t.id.as_str()).collect::<Vec<_>>()))
            .collect();
        assert_eq!(
            shown,
            [(Group::NeedsInput, vec!["asks"]), (Group::Ready, vec!["own"]), (Group::Automated, vec!["works", "done"])]
        );
        assert_eq!(display_title(&tasks[0]), "Triage");
        assert_eq!(display_title(&run("x", "Triage (#a)", AgentStatus::Ready, 1.)), "Triage (#a)");
        assert_eq!(display_title(&tasks[3]), "Mine");
    }

    #[test]
    fn search_matches_title_folder_and_branch() {
        let t = task("a", "Fix the login form", AgentStatus::Ready, 1.);
        assert!(matches(&t, "login"));
        assert!(matches(&t, "fxlgn"), "letters in order");
        assert!(matches(&t, "shop"), "the folder");
        assert!(matches(&t, "fix-l"), "the branch");
        assert!(!matches(&t, "ogin-x"));
        assert!(!matches(&t, "hop"), "not a word start of the folder, and not in the title");
    }
}
