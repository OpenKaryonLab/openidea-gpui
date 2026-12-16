//! Log actions that rewrite history (Drop Commit, Squash Commits) and the ones that only add to it (Create Patch,
//! New Tag). Ports of `rebasePlan.ts` and `rebase.tsx`: a rewrite refuses while a merge, rebase, cherry-pick or revert
//! is running, refuses commits already on a protected remote branch, asks first when the range is published to the
//! upstream, and asks before it drops.

use super::Git;
use crate::prompt::{Choice, Level, Prompt};
use gpui_kit::*;
use ide_core::{IdeError, IdeResult, RequestId};
use ide_host::Host;
use ide_host::ops::Channel;
use ide_host::ops::vcs::commands::{self as vcs, GitOperation, PatchSource};
use ide_vcs::{BranchInfo, Commit, LogQuery, RebaseAction, RebaseEntry};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

/// The commits a rewrite touches, oldest first, and the commit before them (`None` = from the root).
#[derive(Clone, Debug)]
pub struct Range {
    pub base: Option<String>,
    pub commits: Vec<Commit>,
}

/// `target..HEAD` plus `target`, given `history` = HEAD's history, newest first.
pub fn rebase_range(target: &Commit, history: &[Commit]) -> Result<Range, &'static str> {
    let index = history.iter().position(|c| c.id == target.id).ok_or("The commit is not in the current branch")?;
    let commits = &history[..=index];
    if commits.iter().any(|c| c.parents.len() > 1) {
        return Err("Interactive rebase is not supported for a range that contains merge commits");
    }
    Ok(Range { base: target.parents.first().cloned(), commits: commits.iter().rev().cloned().collect() })
}

fn entry(c: &Commit, action: RebaseAction, message: Option<String>) -> RebaseEntry {
    RebaseEntry { commit: c.id.clone(), action, message }
}

pub fn drop_plan(range: &Range, ids: &HashSet<String>) -> Vec<RebaseEntry> {
    let action = |c: &Commit| if ids.contains(&c.id) { RebaseAction::Drop } else { RebaseAction::Pick };
    range.commits.iter().map(|c| entry(c, action(c), None)).collect()
}

/// The selected commits become one at the position of the oldest; the others keep their order.
pub fn squash_plan(range: &Range, ids: &HashSet<String>, message: &str) -> Vec<RebaseEntry> {
    let first = range.commits.iter().position(|c| ids.contains(&c.id)).unwrap_or(0);
    let selected: Vec<&Commit> = range.commits.iter().filter(|c| ids.contains(&c.id)).collect();
    let mut plan: Vec<RebaseEntry> =
        range.commits[..first].iter().map(|c| entry(c, RebaseAction::Pick, None)).collect();
    for (i, c) in selected.iter().enumerate() {
        let last = i == selected.len() - 1 && i > 0;
        plan.push(entry(
            c,
            if i == 0 { RebaseAction::Pick } else { RebaseAction::Squash },
            last.then(|| message.trim().to_owned()),
        ));
    }
    plan.extend(
        range.commits[first + 1..].iter().filter(|c| !ids.contains(&c.id)).map(|c| entry(c, RebaseAction::Pick, None)),
    );
    plan
}

pub(super) fn autosquash_target(subject: &str) -> Option<&str> {
    ["fixup! ", "squash! ", "amend! "].iter().find_map(|p| subject.strip_prefix(p)).filter(|t| !t.is_empty())
}

/// The suggested message of a squash: the messages oldest first, without the `fixup! x` line when `x` is among them.
pub fn combined_message(messages: &[String]) -> String {
    let subjects: Vec<&str> = messages.iter().map(|m| m.lines().next().unwrap_or("")).collect();
    let targets: HashSet<&str> = subjects.iter().copied().filter(|s| autosquash_target(s).is_none()).collect();
    let mut seen = HashSet::new();
    let mut parts = Vec::new();
    for (m, subject) in messages.iter().zip(&subjects) {
        let body = match autosquash_target(subject) {
            Some(t) if targets.contains(t) => m.split_once('\n').map_or("", |(_, rest)| rest),
            _ => m.as_str(),
        };
        let body = body.trim();
        if !body.is_empty() && seen.insert(body.to_owned()) {
            parts.push(body.to_owned());
        }
    }
    parts.join("\n\n\n")
}

/// Settings > Version Control > Git > Protected branches: `;`, `,` or space separated patterns with `*` and `?`.
pub fn is_protected(patterns: &str, branch: &str) -> bool {
    patterns.split(|c: char| c == ';' || c == ',' || c.is_whitespace()).filter(|p| !p.is_empty()).any(|p| {
        let re = regex::escape(p).replace("\\*", ".*").replace("\\?", ".");
        regex::Regex::new(&format!("^{re}$")).is_ok_and(|re| re.is_match(branch))
    })
}

/// Why a tag name cannot be used, as the web's `validateTagName`.
pub fn tag_problem(name: &str, existing: &[String]) -> Option<String> {
    let n = name.trim();
    if n.is_empty() {
        return Some("Tag name must not be empty".into());
    }
    let bad_char = n.chars().any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c));
    if bad_char
        || n.starts_with('-')
        || n.ends_with('.')
        || n.ends_with('/')
        || n.ends_with(".lock")
        || n.contains("..")
        || n.contains("//")
        || n.contains("@{")
        || n == "@"
    {
        return Some("Invalid tag name".into());
    }
    existing.iter().any(|t| t == n).then(|| format!("Tag '{n}' already exists"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Verb {
    Drop,
    Squash,
    Interactive,
}

#[derive(Clone)]
pub(super) struct Prepared {
    pub(super) range: Range,
    ids: HashSet<String>,
    branch: Option<String>,
    tip: String,
    /// The upstream the range was already pushed to.
    pushed: Option<String>,
    confirm_drop: bool,
    /// Full messages of the selected commits (every commit of the range for a plan), oldest first.
    pub(super) messages: Vec<String>,
}

/// What Undo of a rewrite needs: the repository, the branch that was rewritten and its tip before and after.
#[derive(Clone)]
struct Rewritten {
    root: Option<PathBuf>,
    branch: Option<String>,
    before: String,
    after: String,
}

struct Refusal {
    title: &'static str,
    body: String,
}

fn in_progress(op: &Option<String>) -> Option<&str> {
    op.as_deref().filter(|o| matches!(*o, "rebase" | "merge" | "cherry-pick" | "revert" | "am"))
}

async fn protected_problem(host: &Host, w: &str, revision: &str) -> IdeResult<Option<String>> {
    let patterns = crate::backend::effective_settings(host, w).vcs.git.protected_branches;
    let protected: Vec<String> = vcs::vcs_branches(host, w, None)
        .await?
        .into_iter()
        .filter(|b| b.remote && is_protected(&patterns, b.name.split_once('/').map_or(b.name.as_str(), |(_, n)| n)))
        .map(|b| b.name)
        .collect();
    if protected.is_empty() {
        return Ok(None);
    }
    let details = vcs::vcs_log_details(host, w, None, revision.to_owned()).await?;
    Ok(protected
        .into_iter()
        .find(|name| details.containing_branches.contains(name))
        .map(|name| format!("The commit has already been pushed to protected branch '{name}'.")))
}

/// The branch HEAD is on and the commit it points at.
async fn head_of(host: &Host, w: &str) -> IdeResult<(Option<String>, Option<String>)> {
    let info = vcs::vcs_branch_info(host, w, None).await?;
    Ok((info.head, info.head_commit))
}

async fn history(host: &Host, w: &str, tip: &str, base: Option<&str>) -> IdeResult<Vec<Commit>> {
    let query = LogQuery {
        branch: Some(tip.to_owned()),
        range: base.map(|b| format!("{b}..{tip}")),
        skip: 0,
        limit: 0,
        ..Default::default()
    };
    vcs::vcs_log(host, w, None, query).await
}

/// Whether the range reaches commits the upstream already has: its oldest commit is at or below the merge base.
async fn touches_upstream(host: &Host, w: &str, info: &BranchInfo, range: &Range) -> IdeResult<bool> {
    let Some(upstream) = &info.upstream else { return Ok(false) };
    if info.ahead == 0 {
        return Ok(true);
    }
    let Some(base) = vcs::vcs_merge_base(host, w, None, "HEAD".into(), upstream.clone()).await.ok().flatten() else {
        return Ok(false);
    };
    let oldest = &range.commits[0].id;
    let query = LogQuery { range: Some(format!("{base}..{oldest}")), limit: 1, ..Default::default() };
    Ok(vcs::vcs_log(host, w, None, query).await.map(|l| l.is_empty()).unwrap_or(false))
}

async fn prepare(host: &Host, w: &str, selected: Vec<Commit>, verb: Verb) -> IdeResult<Result<Prepared, Refusal>> {
    let title = match (verb, selected.len()) {
        (Verb::Drop, 1) => "Cannot drop commit",
        (Verb::Drop, _) => "Cannot drop commits",
        (Verb::Squash, _) => "Cannot squash commits",
        (Verb::Interactive, _) => "Cannot rebase",
    };
    let refuse = |body: &str| Ok(Err(Refusal { title, body: body.to_owned() }));
    let info = vcs::vcs_branch_info(host, w, None).await?;
    if let Some(op) = in_progress(&info.operation) {
        return refuse(&format!("A {op} is in progress"));
    }
    let Some(tip) = info.head_commit.clone() else { return refuse("There are no commits on this branch") };
    // The log is newest first: the last selected row is the oldest commit.
    let oldest = selected.last().cloned().ok_or_else(|| IdeError::invalid("no commit selected"))?;
    let commits = history(host, w, &tip, oldest.parents.first().map(String::as_str)).await?;
    let range = match rebase_range(&oldest, &commits) {
        Ok(range) => range,
        Err(e) => return refuse(e),
    };
    let ids: HashSet<String> = selected.iter().map(|c| c.id.clone()).collect();
    let in_range: HashSet<&String> = range.commits.iter().map(|c| &c.id).collect();
    if !ids.iter().all(|id| in_range.contains(id)) {
        return refuse("All selected commits must be on the current branch");
    }
    let ids = if verb == Verb::Interactive { range.commits.iter().map(|c| c.id.clone()).collect() } else { ids };
    if verb == Verb::Drop && range.base.is_none() && range.commits.iter().all(|c| ids.contains(&c.id)) {
        return refuse(if ids.len() == 1 {
            "It is the only commit of the branch"
        } else {
            "At least one commit of the branch must be kept"
        });
    }
    if let Some(problem) = protected_problem(host, w, &range.commits[0].id).await? {
        return refuse(&problem);
    }
    let pushed = if touches_upstream(host, w, &info, &range).await? { info.upstream.clone() } else { None };
    let mut messages = Vec::new();
    for c in range.commits.iter().filter(|c| ids.contains(&c.id)) {
        messages.push(if c.message_truncated {
            vcs::vcs_log_details(host, w, None, c.id.clone()).await?.message
        } else {
            c.message.clone()
        });
    }
    Ok(Ok(Prepared {
        range,
        ids,
        branch: info.head,
        tip,
        pushed,
        confirm_drop: crate::backend::effective_settings(host, w).vcs.confirmation.confirm_drop_commits,
        messages,
    }))
}

/// Looks again just before the rewrite: the branch must be where the plan was made and nothing may run.
async fn recheck(host: &Host, w: &str, prep: &Prepared) -> IdeResult<()> {
    let info = vcs::vcs_branch_info(host, w, None).await?;
    if info.head != prep.branch || info.head_commit.as_deref() != Some(prep.tip.as_str()) || info.operation.is_some() {
        return Err(IdeError::invalid("The branch changed while this history rewrite was being prepared."));
    }
    match protected_problem(host, w, &prep.range.commits[0].id).await? {
        Some(problem) => Err(IdeError::invalid(problem)),
        None => Ok(()),
    }
}

impl Git {
    fn refuse(&self, title: &str, body: String, window: &mut Window, cx: &mut Context<Self>) {
        let prompt =
            Prompt { title: title.to_owned(), body, input: None, choices: vec![Choice::new("OK", |_, _, _| {})] };
        self.ask(prompt, window, cx);
    }

    /// The selection in log order (newest first).
    fn selection(&self, ids: &[String]) -> Vec<Commit> {
        self.log.iter().filter(|c| ids.contains(&c.id)).cloned().collect()
    }

    pub fn drop_commits(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.rewrite(ids, Verb::Drop, window, cx);
    }

    pub fn squash_commits(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if ids.len() > 1 {
            self.rewrite(ids, Verb::Squash, window, cx);
        }
    }

    /// Interactively Rebase from Here: the plan dialog for `id` and the commits above it.
    pub fn interactive_rebase(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.rewrite(vec![id], Verb::Interactive, window, cx);
    }

    fn rewrite(&mut self, ids: Vec<String>, verb: Verb, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selection(&ids);
        if self.busy.is_some() || selected.is_empty() {
            return;
        }
        let task = self.backend.call(cx, move |host, w| async move { prepare(&host, &w, selected, verb).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Err(e) => this.fail(e.message, cx),
                Ok(Err(refusal)) => this.refuse(refusal.title, refusal.body, window, cx),
                Ok(Ok(prep)) => this.confirm_published(prep, verb, window, cx),
            })
            .ok();
        })
        .detach();
    }

    fn confirm_published(&mut self, prep: Prepared, verb: Verb, window: &mut Window, cx: &mut Context<Self>) {
        let Some(upstream) = prep.pushed.clone() else { return self.confirm_verb(prep, verb, window, cx) };
        let what = match verb {
            Verb::Drop => "Drop",
            Verb::Squash => "Squash",
            Verb::Interactive => "Rebase",
        };
        let git = cx.entity();
        let prompt = Prompt {
            title: what.to_owned(),
            body: crate::locale::messages(
                "The commit is already pushed to {upstream}. {what} rewrites published history; pushing afterwards needs a force push.",
                &[("upstream", &upstream), ("what", &crate::locale::text(what))],
            ),
            input: None,
            choices: vec![
                Choice::new("Continue", move |_, window, cx| {
                    git.update(cx, |g, cx| g.confirm_verb(prep, verb, window, cx))
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    fn confirm_verb(&mut self, prep: Prepared, verb: Verb, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        match verb {
            Verb::Interactive => window.defer(cx, move |window, cx| {
                super::rebaseplan::open_rebase_plan(git, prep, window, cx);
            }),
            Verb::Drop if !prep.confirm_drop => self.run_rewrite(prep, verb, None, cx),
            Verb::Drop => {
                let count = prep.ids.len();
                let body = match prep.range.commits.iter().find(|c| prep.ids.contains(&c.id)) {
                    Some(c) if count == 1 => crate::locale::messages(
                        "Drop commit {id} \u{201c}{summary}\u{201d} from the current branch? Its changes are removed.",
                        &[("id", &c.id.chars().take(8).collect::<String>()), ("summary", &c.summary)],
                    ),
                    _ => crate::locale::message(
                        "Drop {count} commits from the current branch? Their changes are removed.",
                        "count",
                        &count.to_string(),
                    ),
                };
                let prompt = Prompt {
                    title: if count == 1 { "Drop Commit" } else { "Drop Commits" }.into(),
                    body,
                    input: None,
                    choices: vec![
                        Choice::new("Drop", move |_, _, cx| {
                            git.update(cx, |g, cx| g.run_rewrite(prep, verb, None, cx))
                        })
                        .danger(),
                        Choice::cancel(),
                    ],
                };
                self.ask(prompt, window, cx);
            }
            Verb::Squash => {
                let initial = combined_message(&prep.messages);
                let prompt = Prompt {
                    title: "Squashed Commit Message".into(),
                    body: "Edit message for squashed commit".into(),
                    input: None,
                    choices: vec![
                        Choice::new("Squash", move |text, _, cx| {
                            let text = text.unwrap_or_default();
                            if !text.trim().is_empty() {
                                git.update(cx, |g, cx| g.run_rewrite(prep, verb, Some(text), cx));
                            }
                        })
                        .primary(),
                        Choice::cancel(),
                    ],
                };
                if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
                    overlay.update(cx, |o, cx| o.ask_message(prompt, &initial, window, cx));
                }
            }
        }
    }

    fn run_rewrite(&mut self, prep: Prepared, verb: Verb, message: Option<String>, cx: &mut Context<Self>) {
        self.after_saving(move |this, cx| this.rewrite_now(prep, verb, message, cx), cx);
    }

    fn rewrite_now(&mut self, prep: Prepared, verb: Verb, message: Option<String>, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let (plan, label, notice) = match verb {
            Verb::Drop => (
                drop_plan(&prep.range, &prep.ids),
                "Dropping\u{2026}",
                if prep.ids.len() == 1 {
                    crate::locale::text("Dropped commit").to_string()
                } else {
                    crate::locale::message("Dropped {count} commits", "count", &prep.ids.len().to_string())
                },
            ),
            Verb::Squash => (
                squash_plan(&prep.range, &prep.ids, message.as_deref().unwrap_or_default()),
                "Squashing\u{2026}",
                crate::locale::message("Squashed {count} commits", "count", &prep.ids.len().to_string()),
            ),
            Verb::Interactive => return,
        };
        self.start_plan(prep, plan, label, notice, cx);
    }

    /// Runs the rebase `plan` once the branch is still where `prep` found it; Undo goes back.
    pub(super) fn start_plan(
        &mut self,
        prep: Prepared,
        plan: Vec<RebaseEntry>,
        label: &str,
        notice: String,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let base = prep.range.base.clone();
        let (before, branch) = (prep.tip.clone(), prep.branch.clone());
        let root = self.key.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            recheck(&host, &w, &prep).await?;
            let sink = Channel::new(|_: String| {});
            let op = GitOperation::InteractiveRebase { base, entries: plan };
            vcs::vcs_operation(&host, &w, None, RequestId::next(), op, sink).await?;
            let (on, after) = head_of(&host, &w).await?;
            // Undo is offered only while the rebased branch is the one checked out.
            Ok(after.filter(|_| on == branch).map(|after| Rewritten { root, branch, before, after }))
        });
        self.exec(label, task, cx, move |this, rewritten, cx| this.done_with_undo(notice, rewritten, cx));
    }

    /// The web's balloon of a rewrite: Undo goes back to the old HEAD while the branch is still at the new one.
    fn done_with_undo(&self, text: String, rewritten: Option<Rewritten>, cx: &mut Context<Self>) {
        let (Some(rewritten), Ok(overlay)) = (rewritten, self.workspace.read_with(cx, |w, _| w.overlay().clone()))
        else {
            return self.done(text, cx);
        };
        let git = cx.entity();
        let undo = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
            git.update(cx, |g, cx| g.restore_head(rewritten.clone(), cx))
        });
        overlay.update(cx, |o, cx| o.notify_with(Level::Info, text, vec![("Undo", undo)], cx));
    }

    fn restore_head(&mut self, rewritten: Rewritten, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        if self.key != rewritten.root {
            return self.fail("The project's repository changed since; undo is no longer possible".into(), cx);
        }
        let Rewritten { branch, before, after, .. } = rewritten;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_restore_head(&host, &w, None, before, after, branch, None).await
        });
        self.exec("Undoing\u{2026}", task, cx, |this, (), cx| this.done("Undone".into(), cx));
    }

    /// Create Patch: the web's dialog reduced to the destination (a file or the clipboard).
    pub fn ask_patch(&mut self, ids: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selection(&ids);
        let (Some(first), Some(root)) = (selected.first(), self.key.clone()) else { return };
        let file = root.join(super::patch::patch_file_name(&first.summary));
        let body = if selected.len() == 1 {
            format!("{} {}", first.short_id, first.summary)
        } else {
            crate::locale::message("{count} commits", "count", &selected.len().to_string())
        };
        let make: super::patch::MakePatch = Rc::new(move |g, file, cx| g.create_patch(ids.clone(), file, cx));
        self.ask_patch_target(body, file, make, window, cx);
    }

    /// The patch of the commits, oldest first, written to `file` or put on the clipboard.
    pub fn create_patch(&mut self, ids: Vec<String>, file: Option<PathBuf>, cx: &mut Context<Self>) {
        let mut commits = self.selection(&ids);
        commits.sort_by(|a, b| a.time_ms.total_cmp(&b.time_ms));
        if commits.is_empty() {
            return;
        }
        let commits: Vec<String> = commits.into_iter().map(|c| c.id).collect();
        self.save_patch(
            file,
            move |host, w| async move {
                vcs::vcs_create_patch(&host, &w, None, PatchSource::Commits { commits, reverse: false }, None).await
            },
            cx,
        );
    }

    pub fn ask_new_tag(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let short: String = id.chars().take(8).collect();
        let prompt = Prompt {
            title: crate::locale::message("Create New Tag On {commit}", "commit", &short),
            body: "Enter the name of new tag:".into(),
            input: Some(String::new()),
            choices: vec![
                Choice::new("Create", move |name, _, cx| {
                    git.update(cx, |g, cx| g.create_tag(id, name.unwrap_or_default().trim().to_owned(), cx))
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    /// A lightweight tag; an invalid or taken name is refused before git is asked.
    pub fn create_tag(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let short: String = id.chars().take(8).collect();
        let tag = name.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let existing = vcs::vcs_tags(&host, &w, None).await.unwrap_or_default();
            if let Some(problem) = tag_problem(&name, &existing) {
                return Err(IdeError::invalid(problem));
            }
            vcs::vcs_create_tag(&host, &w, None, name, id, None, false).await
        });
        self.exec("Creating the tag\u{2026}", task, cx, move |this, (), cx| {
            this.done(
                crate::locale::messages("Created tag {tag} on {commit}", &[("tag", &tag), ("commit", &short)]),
                cx,
            );
            this.reload_log(cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{Range, combined_message, drop_plan, is_protected, rebase_range, squash_plan, tag_problem};
    use ide_vcs::{Commit, RebaseAction, RebaseEntry};
    use std::collections::HashSet;

    fn commit(id: &str, parents: &[&str], message: &str) -> Commit {
        let mut c: Commit = serde_json::from_value(serde_json::json!({
            "id": id, "shortId": id, "parents": parents, "author": "", "email": "", "timeMs": 0.0,
            "summary": message.lines().next().unwrap_or(""), "message": message, "refs": []
        }))
        .unwrap();
        c.message = message.to_owned();
        c
    }

    fn range() -> Range {
        let history =
            [commit("d", &["c"], "d"), commit("c", &["b"], "c"), commit("b", &["a"], "b"), commit("a", &[], "a")];
        rebase_range(&history[2], &history).unwrap()
    }

    #[test]
    fn a_range_runs_from_the_target_to_head_and_refuses_merges() {
        let r = range();
        assert_eq!(r.base.as_deref(), Some("a"));
        assert_eq!(r.commits.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "c", "d"]);
        let merge = [commit("m", &["x", "y"], "m"), commit("x", &[], "x")];
        assert!(rebase_range(&merge[1], &merge).is_err());
        assert!(rebase_range(&commit("z", &[], "z"), &merge).is_err());
    }

    #[test]
    fn plans_drop_and_squash_in_the_order_of_the_branch() {
        let r = range();
        let ids: HashSet<String> = ["b".to_owned(), "d".to_owned()].into();
        let acts = |p: Vec<RebaseEntry>| p.into_iter().map(|e| (e.commit, e.action, e.message)).collect::<Vec<_>>();
        assert_eq!(
            acts(drop_plan(&r, &ids)),
            [
                ("b".into(), RebaseAction::Drop, None),
                ("c".into(), RebaseAction::Pick, None),
                ("d".into(), RebaseAction::Drop, None)
            ]
        );
        assert_eq!(
            acts(squash_plan(&r, &ids, " both ")),
            [
                ("b".into(), RebaseAction::Pick, None),
                ("d".into(), RebaseAction::Squash, Some("both".into())),
                ("c".into(), RebaseAction::Pick, None)
            ]
        );
    }

    #[test]
    fn the_squash_message_leaves_out_a_fixup_line_of_a_commit_that_is_there() {
        let m = |s: &str| s.to_owned();
        assert_eq!(combined_message(&[m("one\n\nbody"), m("two")]), "one\n\nbody\n\n\ntwo");
        assert_eq!(combined_message(&[m("one"), m("fixup! one\n\nmore"), m("one")]), "one\n\n\nmore");
        assert_eq!(combined_message(&[m("fixup! gone")]), "fixup! gone");
    }

    #[test]
    fn protected_patterns_and_tag_names() {
        assert!(is_protected("master; main", "main"));
        assert!(is_protected("release/*", "release/1.0"));
        assert!(!is_protected("master; main", "mainline"));
        assert_eq!(tag_problem("", &[]).as_deref(), Some("Tag name must not be empty"));
        assert_eq!(tag_problem("a b", &[]).as_deref(), Some("Invalid tag name"));
        assert_eq!(tag_problem("v1", &["v1".into()]).as_deref(), Some("Tag 'v1' already exists"));
        assert_eq!(tag_problem("v2", &["v1".into()]), None);
    }
}
