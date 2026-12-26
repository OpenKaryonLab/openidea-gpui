//! The Stash tab of the Commit window (`StashesPanel.tsx`): the stashes of the repository, the files of the
//! selected one, Stash Changes, Apply, Pop and Drop.

use super::Git;
use super::commit::tool;
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::{ChangedFile, Stash, StashApplyOutcome};
use std::collections::{BTreeMap, HashSet};

impl Git {
    /// Asks for the message; Keep Index leaves the staged changes in the tree, the last choice stashes untracked files too.
    pub fn ask_stash(&self, window: &mut Window, cx: &mut Context<Self>) {
        let choice = |label: &'static str, keep_index: bool, untracked: bool, git: Entity<Git>| {
            Choice::new(label, move |text, _, cx| {
                let message = text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
                git.update(cx, |g, cx| g.stash_changes(message, keep_index, untracked, cx));
            })
        };
        let git = cx.entity();
        let prompt = Prompt {
            title: "Stash Changes".into(),
            body: "Message (optional)".into(),
            input: Some(String::new()),
            choices: vec![
                choice("Stash", false, false, git.clone()).primary(),
                choice("Keep Index", true, false, git.clone()),
                choice("Include Untracked", false, true, git),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    pub fn stash_changes(
        &mut self,
        message: Option<String>,
        keep_index: bool,
        untracked: bool,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.after_saving(
            move |this, cx| {
                if this.busy.is_some() {
                    return;
                }
                let task = this.backend.call_trusted(cx, move |host, w| async move {
                    vcs::vcs_stash_push(&host, &w, None, message, untracked, keep_index, None).await
                });
                this.exec("Stashing\u{2026}", task, cx, |this, (), cx| this.done("Changes stashed".into(), cx));
            },
            cx,
        );
    }

    pub fn apply_stash(&mut self, stash: Stash, pop: bool, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.after_saving(
            move |this, cx| {
                if this.busy.is_some() {
                    return;
                }
                let task = this.backend.call_trusted(cx, move |host, w| async move {
                    vcs::vcs_stash_apply(&host, &w, None, stash, pop, false, None).await
                });
                let label = if pop { "Popping\u{2026}" } else { "Applying\u{2026}" };
                this.exec(label, task, cx, |this, result, cx| match result.outcome {
                    StashApplyOutcome::Done => this.done("Stash applied".into(), cx),
                    StashApplyOutcome::Conflicts { .. } => this.fail("Stash applied with conflicts".into(), cx),
                });
            },
            cx,
        );
    }

    pub fn confirm_drop_stash(&mut self, stash: Stash, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let prompt = Prompt {
            title: "Drop Stash?".into(),
            body: crate::locale::message("{name} will be deleted.", "name", &stash.message),
            input: None,
            choices: vec![
                Choice::new("Drop", move |_, _, cx| git.update(cx, |g, cx| g.drop_stash(stash, cx))).danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    fn drop_stash(&mut self, stash: Stash, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { vcs::vcs_stash_drop(&host, &w, None, stash).await });
        self.exec("Dropping\u{2026}", task, cx, |_, _, _| {});
    }

    fn stash_files(&self, id: String, cx: &App) -> Task<ide_core::IdeResult<Vec<ChangedFile>>> {
        self.backend.call(cx, move |host, w| async move { vcs::vcs_commit_files(&host, &w, None, id).await })
    }
}

/// A row of the files of the selected stash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileRow {
    Dir { path: String, files: usize, closed: bool },
    File { index: usize, depth: usize },
}

/// `files` under a row for each folder, those of the repository's root last, or all in one list.
pub fn file_rows(files: &[ChangedFile], by_dir: bool, closed: &HashSet<String>) -> Vec<FileRow> {
    if !by_dir {
        return (0..files.len()).map(|index| FileRow::File { index, depth: 0 }).collect();
    }
    let mut dirs: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, f) in files.iter().enumerate() {
        dirs.entry(f.path.rsplit_once('/').map_or("", |(dir, _)| dir)).or_default().push(index);
    }
    let root = dirs.remove("").unwrap_or_default();
    let mut rows = Vec::new();
    for (dir, inside) in dirs {
        let closed = closed.contains(dir);
        rows.push(FileRow::Dir { path: dir.to_owned(), files: inside.len(), closed });
        if !closed {
            rows.extend(inside.into_iter().map(|index| FileRow::File { index, depth: 1 }));
        }
    }
    rows.extend(root.into_iter().map(|index| FileRow::File { index, depth: 0 }));
    rows
}

pub struct StashPanel {
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    selected: Option<String>,
    files: Vec<ChangedFile>,
    files_of: Option<String>,
    by_dir: bool,
    closed: HashSet<String>,
    _git: Subscription,
}

impl StashPanel {
    pub fn new(git: Entity<Git>, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&git, |this, _, cx| {
            this.load_files(cx);
            cx.notify();
        });
        Self {
            git,
            workspace,
            selected: None,
            files: Vec::new(),
            files_of: None,
            by_dir: false,
            closed: HashSet::new(),
            _git: subscription,
        }
    }

    /// The selected stash, else the newest.
    pub fn current(&self, cx: &App) -> Option<Stash> {
        let stashes = &self.git.read(cx).stashes;
        stashes.iter().find(|s| Some(&s.id) == self.selected.as_ref()).or(stashes.first()).cloned()
    }

    pub fn files(&self) -> &[ChangedFile] {
        &self.files
    }

    /// Group by Directory: the files of the stash under their folders.
    pub fn set_by_dir(&mut self, on: bool, cx: &mut Context<Self>) {
        self.by_dir = on;
        cx.notify();
    }

    pub fn select(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = Some(id);
        self.load_files(cx);
        cx.notify();
    }

    fn load_files(&mut self, cx: &mut Context<Self>) {
        let Some(stash) = self.current(cx) else {
            (self.files_of, self.files) = (None, Vec::new());
            return;
        };
        if self.files_of.as_ref() == Some(&stash.id) {
            return;
        }
        self.files_of = Some(stash.id.clone());
        self.files.clear();
        self.closed.clear();
        let task = self.git.read(cx).stash_files(stash.id.clone(), cx);
        cx.spawn(async move |this, cx| {
            let files = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if this.files_of.as_ref() == Some(&stash.id) {
                    this.files = files;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_diff(&mut self, file: &ChangedFile, cx: &mut Context<Self>) {
        let (Some(root), Some(stash)) = (self.git.read(cx).root().map(|r| r.to_path_buf()), self.current(cx)) else {
            return;
        };
        let (new, old) = (root.join(&file.path), file.old_path.as_ref().map(|o| root.join(o)));
        self.workspace.update(cx, |w, cx| w.open_commit_diff(new, old, stash.id, cx)).ok();
    }
}

impl Render for StashPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.load_files(cx);
        let p = *theme::palette(cx);
        let current = self.current(cx);
        let stashes = self.git.read(cx).stashes.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .h(px(28.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .child(tool("stash-new", "plus", "Stash Changes\u{2026}", false, cx).on_click(
                        cx.listener(|this, _, window, cx| this.git.update(cx, |g, cx| g.ask_stash(window, cx))),
                    ))
                    .child(tool("stash-apply", "check", "Apply Stash", false, cx).on_click(act(
                        current.clone(),
                        Some(false),
                        cx,
                    )))
                    .child(tool("stash-pop", "undo", "Pop Stash (Apply and Drop)", false, cx).on_click(act(
                        current.clone(),
                        Some(true),
                        cx,
                    )))
                    .child(tool("stash-drop", "trash", "Drop Stash", false, cx).on_click(act(
                        current.clone(),
                        None,
                        cx,
                    )))
                    .child(div().flex_1())
                    .child(
                        tool("stash-by-dir", "folder", "Group by Directory", self.by_dir, cx)
                            .on_click(cx.listener(|this, _, _, cx| this.set_by_dir(!this.by_dir, cx))),
                    ),
            )
            .when(stashes.is_empty(), |d| {
                d.child(div().p_2().text_color(p.fg_muted).child(crate::locale::text("No stashes")))
            })
            .child(div().id("stash-list").flex_none().max_h(relative(0.5)).overflow_y_scroll().children(
                stashes.iter().enumerate().map(|(i, s)| {
                    let id = s.id.clone();
                    let on = current.as_ref().is_some_and(|c| c.id == s.id);
                    div()
                        .id(("stash-row", i))
                        .debug_selector(move || format!("stash-row-{i}"))
                        .h(px(22.))
                        .px(px(8.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .cursor_pointer()
                        .when(on, |d| d.bg(p.selected))
                        .hover(|d| d.bg(p.hover))
                        .on_click(cx.listener(move |this, _, _, cx| this.select(id.clone(), cx)))
                        .child(div().truncate().child(s.message.clone()))
                }),
            ))
            .child(div().id("stash-files").flex_1().min_h_0().overflow_y_scroll().children(
                file_rows(&self.files, self.by_dir, &self.closed).into_iter().enumerate().map(|(n, row)| {
                    let base = div()
                        .id(("stash-file", n))
                        .h(px(20.))
                        .pr(px(8.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .cursor_pointer()
                        .hover(|d| d.bg(p.hover));
                    let note = |text: String| {
                        div().flex_1().truncate().text_size(metrics::fs_small()).text_color(p.fg_muted).child(text)
                    };
                    match row {
                        FileRow::Dir { path, files, closed } => {
                            let (selector, key) = (format!("stash-dir-{path}"), path.clone());
                            base.debug_selector(move || selector.clone())
                                .pl(px(8.))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.closed.remove(&key) {
                                        this.closed.insert(key.clone());
                                    }
                                    cx.notify();
                                }))
                                .child(crate::icons::icon(
                                    if closed { "chevron-right" } else { "chevron-down" },
                                    metrics::ICON,
                                    cx,
                                ))
                                .child(div().truncate().child(path))
                                .child(note(super::commit::file_count(files)))
                        }
                        FileRow::File { index, depth } => {
                            let file = self.files[index].clone();
                            let (dir, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
                            let (dir, name) = (if self.by_dir { "" } else { dir }.to_owned(), name.to_owned());
                            base.debug_selector(move || format!("stash-file-{index}"))
                                .pl(px(8. + 16. * depth as f32))
                                .on_click(cx.listener(move |this, _, _, cx| this.open_diff(&file, cx)))
                                .child(crate::icons::file_icon(&name, metrics::ICON, cx))
                                .child(div().truncate().child(name))
                                .child(note(dir))
                        }
                    }
                }),
            ))
    }
}

/// Apply (`Some(false)`), Pop (`Some(true)`) or Drop (`None`) of `stash`.
fn act(
    stash: Option<Stash>,
    pop: Option<bool>,
    cx: &mut Context<StashPanel>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this, _, window, cx| {
        let Some(stash) = stash.clone() else { return };
        this.git.update(cx, |g, cx| match pop {
            Some(pop) => g.apply_stash(stash, pop, cx),
            None => g.confirm_drop_stash(stash, window, cx),
        });
    })
}
