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
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let confirmation = crate::backend::effective_settings(&host, &w).vcs.confirmation;
            let policy = if created { confirmation.on_create } else { confirmation.on_delete };
            if !matches!(policy.as_str(), "ask" | "silently") {
                return Ok((policy, Vec::new()));
            }
            let project = host.project(&w)?;
            let paths: Vec<PathBuf> = paths.into_iter().filter(|p| project.backend_of(p).is_none()).collect();
            if paths.is_empty() {
                return Ok((policy, Vec::new()));
            }
            let wanted = if created { ChangeKind::Untracked } else { ChangeKind::Deleted };
            let files = ops::vcs::vcs_status_paths(&host, &w, paths)
                .await?
                .into_iter()
                .filter(|f| f.unstaged == Some(wanted))
                .map(|f| f.path.0)
                .collect::<Vec<_>>();
            Ok((policy, files))
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok((policy, files)) = task.await else { return };
            if files.is_empty() {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                this.pending.push((created, policy != "silently", files));
                this.wake_when_idle(window, cx);
                this.flush(window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Staging while another operation runs would replace its label, and a question replaces an open one:
    /// the oldest request goes on when the operation ends or the question closes.
    fn flush(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&(created, ask, _)) = self.pending.first() else { return };
        if self.busy.is_some() || (ask && self.prompt_open(cx)) {
            return;
        }
        let (_, _, files) = self.pending.remove(0);
        if ask {
            self.offer_stage(created, files, window, cx);
        } else {
            self.do_stage(files, cx);
        }
    }

    fn wake_when_idle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.wakers.is_empty() {
            return;
        }
        self.wakers.push(cx.observe_in(&cx.entity(), window, |this, _, window, cx| this.flush(window, cx)));
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            self.wakers.push(cx.observe_in(&overlay, window, |this, _, window, cx| this.flush(window, cx)));
        }
    }

    fn prompt_open(&self, cx: &App) -> bool {
        self.workspace.read_with(cx, |w, cx| w.overlay().read(cx).is_open()).unwrap_or(false)
    }

    fn offer_stage(&mut self, created: bool, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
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
                        g.pending.push((created, false, files));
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
