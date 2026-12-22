//! Version Control › Confirmation: files the user created or deleted in the IDE are added to Git or have their
//! deletion staged, asked first or silently, as the settings say.

use super::Git;
use crate::prompt::{Choice, Prompt};
use gpui_kit::*;
use ide_host::ops;
use ide_vcs::ChangeKind;
use std::path::PathBuf;

impl Git {
    /// Files the user just created (Project view, Save As, paste): those Git sees as new are added or offered.
    pub fn created(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.settle(true, paths, window, cx);
    }

    /// Files the user just deleted: the tracked ones get their deletion staged or offered.
    pub fn deleted(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.settle(false, paths, window, cx);
    }

    fn settle(&mut self, created: bool, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        let root = self.project_root(cx);
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let confirmation = crate::backend::effective_settings(&host, &w).vcs.confirmation;
            let policy = if created { confirmation.on_create } else { confirmation.on_delete };
            if !matches!(policy.as_str(), "ask" | "silently") {
                return Ok((policy, Vec::new()));
            }
            let paths: Vec<PathBuf> = if host.remote_link().is_some() {
                paths
            } else {
                let project = host.project(&w)?;
                paths.into_iter().filter(|p| project.backend_of(p).is_none()).collect()
            };
            let files = still_wanted(&host, &w, created, paths).await?;
            Ok((policy, files))
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok((policy, files)) = task.await else { return };
            if files.is_empty() {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                this.pending.push(Request { created, ask: policy != "silently", root, files });
                this.wake_when_idle(window, cx);
                this.flush(window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn project_root(&self, cx: &App) -> Option<PathBuf> {
        self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten()
    }

    /// Staging while another operation runs would replace its label, and a question replaces an open one:
    /// the oldest request goes on when the operation ends or the question closes. A request of a project
    /// that is no longer open is dropped.
    fn flush(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.project_root(cx);
        self.pending.retain(|r| r.root == current);
        let Some(first) = self.pending.first() else { return };
        if self.busy.is_some() || (first.ask && self.prompt_open(cx)) {
            return;
        }
        let request = self.pending.remove(0);
        if request.ask {
            self.offer_stage(request, window, cx);
        } else {
            self.stage_request(request, cx);
        }
    }

    /// Stages what the user still has as created or deleted: the files may have changed while the request waited.
    /// The text of an operation that just failed stays.
    fn stage_request(&mut self, request: Request, cx: &mut Context<Self>) {
        let Request { created, files, .. } = request;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let files = still_wanted(&host, &w, created, files).await?;
            if !files.is_empty() {
                ops::vcs::vcs_stage(&host, &w, files).await?;
            }
            Ok(())
        });
        let kept = std::mem::take(&mut self.output);
        self.exec("Staging\u{2026}", task, cx, |_, (), _| {});
        self.output = kept;
    }

    fn wake_when_idle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.wakers.is_empty() {
            return;
        }
        self.wakers.push(cx.observe_in(&cx.entity(), window, |this, _, window, cx| this.flush(window, cx)));
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            // The chosen answer runs after the prompt is gone; flushing first would put it behind the next question.
            self.wakers.push(cx.observe_in(&overlay, window, |_, _, window, cx| {
                let this = cx.weak_entity();
                window.defer(cx, move |window, cx| {
                    this.update(cx, |this, cx| this.flush(window, cx)).ok();
                });
            }));
        }
    }

    fn prompt_open(&self, cx: &App) -> bool {
        self.workspace.read_with(cx, |w, cx| w.overlay().read(cx).is_open()).unwrap_or(false)
    }

    fn offer_stage(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        let Request { created, files, .. } = &request;
        let created = *created;
        let name = match files.as_slice() {
            [one] => {
                let shown = self.key.as_deref().and_then(|r| one.strip_prefix(r).ok()).unwrap_or(one);
                format!("'{}'", shown.display())
            }
            many => format!("{} files", many.len()),
        };
        let git = cx.entity();
        let (title, body, action) = if created {
            ("Add to Git", format!("Add {name} to Git?"), "Add")
        } else {
            ("Stage the Deletion", format!("Stage the deletion of {name}?"), "Stage")
        };
        let prompt = Prompt {
            title: title.into(),
            body,
            input: None,
            choices: vec![
                Choice::new(action, move |_, window, cx| {
                    git.update(cx, |g, cx| {
                        g.pending.insert(0, Request { ask: false, ..request });
                        g.flush(window, cx);
                    })
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }
}

/// A created or deleted file Git still sees as new (or deleted), among `paths`.
async fn still_wanted(
    host: &ide_host::Host,
    w: &str,
    created: bool,
    paths: Vec<PathBuf>,
) -> ide_core::IdeResult<Vec<PathBuf>> {
    if paths.is_empty() {
        return Ok(paths);
    }
    let wanted = if created { ChangeKind::Untracked } else { ChangeKind::Deleted };
    Ok(ops::vcs::vcs_status_paths(host, w, paths)
        .await?
        .into_iter()
        .filter(|f| f.unstaged == Some(wanted))
        .map(|f| f.path.0)
        .collect())
}

/// Created or deleted files waiting for their question or staging, with the project they belong to.
#[derive(Clone)]
pub(super) struct Request {
    created: bool,
    ask: bool,
    root: Option<PathBuf>,
    files: Vec<PathBuf>,
}
