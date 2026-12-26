//! Plugins in the commit being prepared: the draft a command reads and the message it writes, and the before-commit
//! checks.

use super::ui;
use crate::backend::Backend;
use crate::git::CommitPanel;
use crate::workspace::Workspace;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::*;
use ide_core::{IdeResult, Pos, RequestId};
use ide_host::plugins::ui_points::COMMIT_CHECKS;
use ide_host::plugins::{
    CommitAnswer, CommitRequest, CommitSelection, PluginCommitCheckRef, PluginCommitCheckResult, PluginHost,
};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::PathBuf;
use std::sync::Arc;

/// Answers one request; dropped without an answer it says that the draft could not be read.
struct Reply {
    host: Arc<PluginHost>,
    id: String,
    answer: CommitAnswer,
}

impl Reply {
    fn send(mut self, answer: CommitAnswer) {
        self.answer = answer;
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.host.answer_commit(&self.id, std::mem::replace(&mut self.answer, CommitAnswer::Stale));
    }
}

/// Changes with the message, the included files and Amend. 53 bits, as other hosts read it from JSON.
fn revision(panel: &CommitPanel, cx: &App) -> u64 {
    let request = panel.request(false, cx);
    let mut files = request
        .include
        .unwrap_or_else(|| panel.git().read(cx).staged().into_iter().map(|c| c.path.0.clone()).collect());
    files.sort();
    let mut hash = DefaultHasher::new();
    (request.message, request.amend, files).hash(&mut hash);
    hash.finish() >> 11
}

impl Workspace {
    pub(super) fn answer_plugin_commit(
        &mut self,
        id: &str,
        request: &CommitRequest,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.backend().plugins() else { return };
        let reply = Reply { host, id: id.to_owned(), answer: CommitAnswer::Stale };
        let panel = self.commit_panel();
        if panel.read(cx).git().read(cx).root_paths().is_empty() {
            return reply.send(CommitAnswer::NoRepository);
        }
        match request.clone() {
            CommitRequest::Selection => {
                let git = panel.read(cx).git().clone();
                let read = move |cx: &mut App| {
                    let (request, revision) = (panel.read(cx).request(false, cx), revision(panel.read(cx), cx));
                    let task = panel.read(cx).git().read(cx).commit_selection(request, revision, cx);
                    cx.spawn(async move |_| {
                        if let Ok(selection) = task.await {
                            reply.send(CommitAnswer::Selection { selection });
                        }
                    })
                    .detach();
                };
                // Saving asks the window, which is busy with this event, and may be over at once.
                cx.defer(move |cx| git.update(cx, |g, cx| g.after_saving(move |_, cx| cx.defer(read), cx)));
            }
            CommitRequest::SetMessage { revision: wanted, message } => {
                let window = window.window_handle();
                cx.defer(move |cx| {
                    if revision(panel.read(cx), cx) != wanted {
                        return;
                    }
                    let field = panel.read(cx).message().clone();
                    let written =
                        window.update(cx, |_, window, cx| field.update(cx, |m, cx| m.set_value(message, window, cx)));
                    if written.is_ok() {
                        reply.send(CommitAnswer::Done);
                    }
                });
            }
        }
    }
}

/// The before-commit checks plugins declare in `backend`'s window, each with its title and whether it is on.
fn declared_checks(backend: &Backend, cx: &App) -> Vec<(PluginCommitCheckRef, String, bool)> {
    let off = backend.effective().vcs.commit.disabled_plugin_checks;
    let checks = ui::declarations(COMMIT_CHECKS, &backend.window, cx).into_iter().map(|c| {
        let title = c.decl["title"].as_str().unwrap_or(&c.key).to_owned();
        let check = PluginCommitCheckRef { plugin_id: c.plugin_id, check: c.key };
        let on = !off.contains(&setting(&check));
        (check, title, on)
    });
    checks.collect()
}

/// How `vcs.commit.disabledPluginChecks` names a check.
fn setting(check: &PluginCommitCheckRef) -> String {
    format!("{}/{}", check.plugin_id, check.check)
}

pub(crate) fn enabled_checks(backend: &Backend, cx: &App) -> Vec<PluginCommitCheckRef> {
    declared_checks(backend, cx).into_iter().filter(|(_, _, on)| *on).map(|(check, _, _)| check).collect()
}

pub(crate) fn check(
    backend: &Backend,
    selection: CommitSelection,
    checks: Vec<PluginCommitCheckRef>,
    request: RequestId,
    cx: &App,
) -> Task<IdeResult<Vec<PluginCommitCheckResult>>> {
    let plugins = backend.plugins();
    backend.call_trusted(cx, move |host, w| async move {
        let Some(plugins) = plugins else { return Ok(Vec::new()) };
        ide_host::plugins::commit::plugin_commit_checks(&host, &plugins, &w, selection, checks, request).await
    })
}

/// What the checks found, a line each, and the first place they name. A check that could not run counts.
pub(crate) fn problems(results: &[PluginCommitCheckResult]) -> (Vec<String>, Option<(PathBuf, Pos)>) {
    let (mut lines, mut first) = (Vec::new(), None);
    for result in results {
        for problem in &result.problems {
            let mut line = format!("{}: ", result.title);
            if let Some(path) = problem.path.as_ref().map(PathBuf::from) {
                let at = problem.range.map(|r| r.start).unwrap_or_default();
                let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy();
                line.push_str(&format!("{name}:{}: ", at.line + 1));
                first.get_or_insert((path, at));
            }
            lines.push(line + &problem.message);
        }
        lines.extend(result.error.iter().map(|e| format!("{}: {e}", result.title)));
    }
    (lines, first)
}

/// The checks in Commit Options.
pub(crate) fn check_boxes(backend: &Backend, cx: &App) -> Vec<AnyElement> {
    let checks = declared_checks(backend, cx);
    let off: Vec<String> = backend.effective().vcs.commit.disabled_plugin_checks;
    checks
        .into_iter()
        .map(|(check, title, on)| {
            let name = setting(&check);
            let selector = format!("commit-check-{name}");
            let (backend, off) = (backend.clone(), off.clone());
            let box_ = Checkbox::new(SharedString::from(selector.clone())).label(title).checked(on).on_click(
                move |on: &bool, window, cx| {
                    let mut off = off.clone();
                    off.retain(|n| *n != name);
                    if !*on {
                        off.push(name.clone());
                        off.sort();
                    }
                    let value = serde_json::json!(off).to_string();
                    let saved = backend.call(cx, move |host, w| async move {
                        let key = "vcs.commit.disabledPluginChecks".into();
                        ide_host::ops::project::settings_set(
                            &host,
                            &w,
                            ide_workspace::SettingsScope::Global,
                            key,
                            value,
                        )
                        .map(drop)
                    });
                    let window = window.window_handle();
                    cx.spawn(async move |cx| {
                        saved.await.ok();
                        window.update(cx, |_, window, _| window.refresh()).ok();
                    })
                    .detach();
                },
            );
            div().debug_selector(move || selector.clone()).child(box_).into_any_element()
        })
        .collect()
}
