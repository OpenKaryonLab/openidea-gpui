//! Worktrees (the web's `vcs/WorktreesPanel.tsx` and `NewWorktreeDialog.tsx`): the Worktrees tab of the Git
//! window lists the repository's worktrees and opens, locks, removes (asking first; a locked one only once
//! unlocked) and prunes them; New Worktree from the branch menu checks a branch out in a folder of its own.

use super::{Git, RepoState};
use crate::ctxpop::{self, Row};
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::Worktree;
use std::path::{Path, PathBuf};

/// Where New Worktree puts `branch` of the repository at `root`: a sibling folder `<repo>-<branch>`.
pub fn default_location(root: &Path, branch: &str) -> PathBuf {
    let repo = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "worktree".into());
    let short = branch.rsplit('/').next().unwrap_or(branch);
    let name: String = short.chars().map(|c| if c.is_alphanumeric() || "-_.".contains(c) { c } else { '-' }).collect();
    root.parent().unwrap_or(root).join(format!("{repo}-{}", name.trim_matches('-')))
}

/// Why the New Worktree form cannot be submitted.
pub fn worktree_problem(root: &Path, location: &str, new_branch: Option<&str>, branches: &[String]) -> Option<String> {
    let location = location.trim();
    if location.is_empty() {
        return Some(crate::locale::text("Choose a location").to_string());
    }
    let path = Path::new(location);
    if !ide_core::host_path::is_absolute(path, root) {
        return Some(crate::locale::text("The location must be an absolute path").to_string());
    }
    if path.read_dir().is_ok_and(|mut d| d.next().is_some()) {
        return Some(crate::locale::text("The location is not an empty folder").to_string());
    }
    if let Some(name) = new_branch {
        let name = name.trim();
        if name.is_empty() {
            return Some(crate::locale::text("Enter a branch name").to_string());
        }
        if name.starts_with('-') || name.chars().any(|c| c.is_whitespace() || "~^:?*[\\".contains(c)) {
            return Some(crate::locale::text("Not a valid branch name").to_string());
        }
        if branches.iter().any(|b| b == name) {
            return Some(crate::locale::message("Branch '{name}' already exists", "name", name));
        }
    }
    None
}

impl Git {
    pub fn show_worktrees(&mut self, cx: &mut Context<Self>) {
        self.worktrees_shown = true;
        self.load_worktrees(cx);
        cx.notify();
    }

    pub fn load_worktrees(&mut self, cx: &mut Context<Self>) {
        if self.repo != RepoState::Repo {
            return;
        }
        let task = self.backend.call(cx, |host, w| async move { vcs::vcs_worktrees(&host, &w, None).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(list) => (this.worktrees, this.worktrees_error) = (list, None),
                    Err(e) => this.worktrees_error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `git worktree add`: `commitish` checked out at `path`, on `new_branch` when given; opened in a window of
    /// its own when `open`.
    pub fn add_worktree(
        &mut self,
        path: PathBuf,
        commitish: String,
        new_branch: Option<String>,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let at = path.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_add_worktree(&host, &w, None, at, commitish, new_branch, None, None).await
        });
        self.exec("Creating the worktree\u{2026}", task, cx, move |this, created, cx| {
            this.done(crate::locale::message("Created worktree at {path}", "path", &path.display().to_string()), cx);
            if let Some(warning) = created.copy_warning.or(created.setup_warning) {
                this.fail(warning, cx);
            }
            this.load_worktrees(cx);
            if open {
                cx.defer(move |cx| {
                    Workspace::open_target(path, cx);
                });
            }
        });
    }

    /// Asks, then removes the worktree and its folder; a worktree with changes asks again before Force Remove.
    pub fn confirm_remove_worktree(&mut self, tree: Worktree, window: &mut Window, cx: &mut Context<Self>) {
        if tree.main {
            return;
        }
        if tree.locked {
            return self.fail("The worktree is locked: unlock it first".into(), cx);
        }
        let git = cx.entity();
        let path = tree.path.to_path_buf();
        let prompt = Prompt {
            title: "Remove Worktree".into(),
            body: crate::locale::message(
                "Remove the worktree at {path}? Its folder is deleted.",
                "path",
                &path.display().to_string(),
            ),
            input: None,
            choices: vec![
                Choice::new("Remove", move |_, window, cx| {
                    git.update(cx, |g, cx| g.remove_worktree(path, false, window, cx));
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    pub fn remove_worktree(&mut self, path: PathBuf, force: bool, window: &mut Window, cx: &mut Context<Self>) {
        let at = path.clone();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { vcs::vcs_remove_worktree(&host, &w, None, at, force).await });
        self.busy = Some("Removing the worktree\u{2026}".into());
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Ok(()) => this.done(
                        crate::locale::message("Removed worktree {path}", "path", &path.display().to_string()),
                        cx,
                    ),
                    Err(e) if !force => {
                        let git = cx.entity();
                        let prompt = Prompt {
                            title: "Remove Worktree".into(),
                            body: crate::locale::message(
                                "{error}\n\nRemove it anyway, discarding its changes?",
                                "error",
                                &e.message,
                            ),
                            input: None,
                            choices: vec![
                                Choice::new("Force Remove", move |_, window, cx| {
                                    git.update(cx, |g, cx| g.remove_worktree(path, true, window, cx));
                                })
                                .danger(),
                                Choice::cancel(),
                            ],
                        };
                        this.ask(prompt, window, cx);
                    }
                    Err(e) => this.fail(e.message, cx),
                }
                this.load_worktrees(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn set_worktree_locked(&mut self, path: PathBuf, locked: bool, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_set_worktree_locked(&host, &w, None, path, locked).await
        });
        self.exec(if locked { "Locking\u{2026}" } else { "Unlocking\u{2026}" }, task, cx, |this, (), cx| {
            this.load_worktrees(cx)
        });
    }

    /// Prune Worktrees…: forgets the worktrees whose folders are gone, after asking.
    pub fn confirm_prune_worktrees(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let gone: Vec<String> =
            self.worktrees.iter().filter(|w| w.prunable).map(|w| w.path.display().to_string()).collect();
        if gone.is_empty() {
            return;
        }
        let git = cx.entity();
        let prompt = Prompt {
            title: "Prune Worktrees".into(),
            body: crate::locale::message(
                "Remove Git records for these missing worktrees?\n{paths}",
                "paths",
                &gone.join("\n"),
            ),
            input: None,
            choices: vec![
                Choice::new("Prune", move |_, _, cx| git.update(cx, |g, cx| g.prune_worktrees(cx))).primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    pub fn prune_worktrees(&mut self, cx: &mut Context<Self>) {
        let task =
            self.backend.call_trusted(cx, |host, w| async move { vcs::vcs_prune_worktrees(&host, &w, None).await });
        self.exec("Pruning\u{2026}", task, cx, |this, (), cx| this.load_worktrees(cx));
    }

    /// New Worktree… from the branch menu.
    pub fn new_worktree(&mut self, branch: ide_vcs::Branch, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        window.defer(cx, move |window, cx| {
            open_new_worktree(git, branch, window, cx);
        });
    }
}

/// The Worktrees tab of the Git window.
pub struct WorktreesView {
    git: Entity<Git>,
    selected: Option<PathBuf>,
    menu: Option<Point<Pixels>>,
}

const COPY_NAME: usize = 0;
const COPY_HEAD: usize = 1;
const COPY_PATH: usize = 2;

impl WorktreesView {
    pub fn new(git: Entity<Git>, cx: &mut Context<Self>) -> Self {
        cx.observe(&git, |_, _, cx| cx.notify()).detach();
        Self { git, selected: None, menu: None }
    }

    pub fn select(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.selected = Some(path);
        cx.notify();
    }

    fn current(&self, cx: &App) -> Option<Worktree> {
        let selected = self.selected.as_deref()?;
        self.git.read(cx).worktrees.iter().find(|w| w.path.as_ref() == selected).cloned()
    }

    /// The context menu of the selected worktree.
    fn menu_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (at, tree) = (self.menu?, self.current(cx)?);
        let head = match &tree.branch {
            Some(_) => Row::item(COPY_HEAD, "Copy Branch Name"),
            None => Row::item(COPY_HEAD, "Copy Revision Number").when(tree.head.is_some()),
        };
        let rows = [Row::item(COPY_NAME, "Copy Name"), head, Row::item(COPY_PATH, "Copy Path")];
        let me = cx.entity().downgrade();
        let pick = move |id| -> ctxpop::Pick {
            let (me, tree) = (me.clone(), tree.clone());
            Box::new(move |_, _, cx| {
                let text = match id {
                    COPY_NAME => tree.path.file_name().map(|n| n.to_string_lossy().into_owned()),
                    COPY_HEAD => tree.branch.clone().or(tree.head.clone()),
                    _ => Some(tree.path.display().to_string()),
                };
                if let Some(text) = text {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                me.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify();
                })
                .ok();
            })
        };
        let me = cx.entity().downgrade();
        let close = move |_: &mut Window, cx: &mut App| {
            me.update(cx, |this, cx| {
                this.menu = None;
                cx.notify();
            })
            .ok();
        };
        Some(ctxpop::menu("git-worktree-menu", at, &rows, pick, close, cx).into_any_element())
    }
}

impl Render for WorktreesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let git = self.git.read(cx);
        let remote = git.backend.is_remote();
        let busy = git.busy.is_some();
        let project = git.key.clone();
        let current = self.current(cx);
        let rows: Vec<AnyElement> = git
            .worktrees
            .iter()
            .enumerate()
            .map(|(i, w)| {
                let path = w.path.to_path_buf();
                let selected = self.selected.as_deref() == Some(path.as_path());
                let here = project.as_deref() == Some(path.as_path());
                let label = w.branch.clone().unwrap_or_else(|| match &w.head {
                    Some(head) => head.chars().take(8).collect(),
                    None => "(bare)".into(),
                });
                let flags: Vec<&str> = [
                    (w.main, "main"),
                    (here, "current"),
                    (w.locked, "locked"),
                    (w.prunable, "prunable"),
                    (w.submodule, "submodule"),
                ]
                .into_iter()
                .filter_map(|(on, f)| on.then_some(f))
                .collect();
                let (pick, open, menu) = (path.clone(), path.clone(), path.clone());
                div()
                    .id(("git-worktree", i))
                    .debug_selector(move || format!("git-worktree-{i}"))
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                    .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(p.fg).child(label))
                    .children((!flags.is_empty()).then(|| {
                        div().flex_none().text_size(metrics::fs_small()).text_color(p.fg_muted).child(flags.join(", "))
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_secondary)
                            .child(path.display().to_string()),
                    )
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        this.select(pick.clone(), cx);
                        if e.click_count() > 1 && !remote && open.is_dir() {
                            let path = open.clone();
                            cx.defer(move |cx| {
                                Workspace::open_target(path, cx);
                            });
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.menu = Some(e.position);
                            this.select(menu.clone(), cx);
                        }),
                    )
                    .into_any_element()
            })
            .collect();
        let note = git.worktrees_error.clone();
        let prunable = git.worktrees.iter().any(|w| w.prunable);
        let (can_open, can_lock, can_remove) = match &current {
            Some(w) => {
                let here = project.as_deref() == Some(w.path.as_ref());
                (!here && !remote && w.path.is_dir(), !w.main, !w.main && !w.locked && !here)
            }
            None => (false, false, false),
        };
        let locked = current.as_ref().is_some_and(|w| w.locked);
        let button = |id: &'static str, label: &'static str| {
            Button::new(id).ghost().small().label(crate::locale::text(label)).disabled(busy)
        };
        let toolbar = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(30.))
            .border_b_1()
            .border_color(p.border)
            .child(button("git-worktrees-refresh", "Refresh").on_click(cx.listener(|this, _, _, cx| {
                this.git.update(cx, |g, cx| g.load_worktrees(cx));
            })))
            .child(button("git-worktrees-open", "Open in New Window").disabled(busy || !can_open).on_click(
                cx.listener(|this, _, _, cx| {
                    if let Some(w) = this.current(cx) {
                        let path = w.path.to_path_buf();
                        cx.defer(move |cx| {
                            Workspace::open_target(path, cx);
                        });
                    }
                }),
            ))
            .child(
                button("git-worktrees-lock", if locked { "Unlock" } else { "Lock" })
                    .disabled(busy || !can_lock)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(w) = this.current(cx) {
                            this.git.update(cx, |g, cx| g.set_worktree_locked(w.path.to_path_buf(), !w.locked, cx));
                        }
                    })),
            )
            .child(button("git-worktrees-remove", "Remove\u{2026}").disabled(busy || !can_remove).on_click(
                cx.listener(|this, _, window, cx| {
                    if let Some(w) = this.current(cx) {
                        this.git.update(cx, |g, cx| g.confirm_remove_worktree(w, window, cx));
                    }
                }),
            ))
            .child(button("git-worktrees-prune", "Prune\u{2026}").disabled(busy || !prunable).on_click(
                cx.listener(|this, _, window, cx| this.git.update(cx, |g, cx| g.confirm_prune_worktrees(window, cx))),
            ))
            .children(locked.then(|| {
                div()
                    .pl_2()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(crate::locale::text("Unlock the worktree to remove it"))
            }));
        let menu = self.menu_view(cx);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                div()
                    .id("git-worktrees")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(note.map(|e| div().p_2().text_color(p.danger).child(e)))
                    .children(rows),
            )
            .children(menu)
    }
}

/// New Worktree: what to check out, an optional new branch and the folder.
pub struct NewWorktreeDialog {
    git: Entity<Git>,
    commitish: String,
    create_branch: bool,
    branch: Entity<InputState>,
    location: Entity<InputState>,
    error: Option<String>,
}

pub fn open_new_worktree(
    git: Entity<Git>,
    branch: ide_vcs::Branch,
    window: &mut Window,
    cx: &mut App,
) -> Entity<NewWorktreeDialog> {
    let dialog = cx.new(|cx| NewWorktreeDialog::new(git, branch, window, cx));
    let body = dialog.clone();
    window.open_dialog(cx, move |d, _, _| d.title(crate::locale::text("New Worktree")).w(px(560.)).child(body.clone()));
    dialog
}

impl NewWorktreeDialog {
    pub fn new(git: Entity<Git>, branch: ide_vcs::Branch, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // A checked out branch cannot be checked out again, and a remote branch gets a local one.
        let checked_out = git.read(cx).worktrees.iter().any(|w| w.branch.as_deref() == Some(branch.name.as_str()));
        let create_branch = branch.remote || branch.current || checked_out;
        let short = if branch.remote {
            branch.name.split_once('/').map_or(branch.name.as_str(), |(_, n)| n).to_owned()
        } else {
            format!("{}-worktree", branch.name)
        };
        let new_name = if create_branch { short } else { String::new() };
        let root = git.read(cx).key.clone().unwrap_or_default();
        let location = default_location(&root, if new_name.is_empty() { &branch.name } else { &new_name });
        let branch_input = cx.new(|cx| InputState::new(window, cx).default_value(new_name));
        let location = cx.new(|cx| InputState::new(window, cx).default_value(location.to_string_lossy().into_owned()));
        if !create_branch {
            Self::check_occupancy(&git, branch.name.clone(), window, cx);
        }
        Self { git, commitish: branch.name, create_branch, branch: branch_input, location, error: None }
    }

    /// The worktree list may not be loaded yet (the Worktrees tab fills it): reads it now, and when another worktree
    /// has the branch checked out, switches to a new branch unless the user already changed the form.
    fn check_occupancy(git: &Entity<Git>, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let task = git.read(cx).backend.call(cx, |host, w| async move { vcs::vcs_worktrees(&host, &w, None).await });
        let git = git.downgrade();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(list) = task.await else { return };
            let taken = list.iter().any(|w| w.branch.as_deref() == Some(name.as_str()));
            git.update(cx, |g, cx| {
                g.worktrees = list;
                cx.notify();
            })
            .ok();
            this.update_in(cx, |this, window, cx| {
                let untouched = this.branch.read(cx).value().is_empty();
                if taken && !this.create_branch && untouched {
                    let new_name = format!("{name}-worktree");
                    let root = this.git.read(cx).key.clone().unwrap_or_default();
                    let location = default_location(&root, &new_name).to_string_lossy().into_owned();
                    if this.location(cx) == default_location(&root, &name).to_string_lossy() {
                        this.set_location(&location, window, cx);
                    }
                    this.set_create_branch(true, &new_name, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn creates_branch(&self) -> bool {
        self.create_branch
    }

    pub fn set_create_branch(&mut self, on: bool, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.create_branch = on;
        self.branch.update(cx, |s, cx| s.set_value(name.to_owned(), window, cx));
        cx.notify();
    }

    pub fn set_location(&mut self, location: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.location.update(cx, |s, cx| s.set_value(location.to_owned(), window, cx));
        cx.notify();
    }

    pub fn location(&self, cx: &App) -> String {
        self.location.read(cx).value().to_string()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn problem(&self, cx: &App) -> Option<String> {
        let git = self.git.read(cx);
        let branches: Vec<String> = git.branches.iter().map(|b| b.name.clone()).collect();
        let root = git.key.clone().unwrap_or_default();
        let name = self.branch.read(cx).value().to_string();
        worktree_problem(&root, &self.location(cx), self.create_branch.then_some(name.as_str()), &branches)
    }

    /// Creates the worktree (and opens it with `open`); the dialog closes once the request is on its way.
    pub fn create(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(problem) = self.problem(cx) {
            self.error = Some(problem);
            return cx.notify();
        }
        let path = PathBuf::from(self.location(cx).trim());
        let branch = self.create_branch.then(|| self.branch.read(cx).value().trim().to_owned());
        let commitish = self.commitish.clone();
        self.git.update(cx, |g, cx| g.add_worktree(path, commitish, branch, open, cx));
        window.close_dialog(cx);
    }
}

impl Render for NewWorktreeDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let label = |text: &'static str| {
            div().w(px(110.)).flex_none().text_color(p.fg_secondary).child(crate::locale::text(text))
        };
        let row = || div().flex().flex_row().items_center().gap_2();
        let shown = self.error.clone().or_else(|| self.problem(cx));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row().child(label("Check out:")).child(div().text_color(p.fg).child(self.commitish.clone())))
            .child(
                row()
                    .child(
                        Checkbox::new("worktree-new-branch")
                            .label(crate::locale::text("Create a new branch"))
                            .checked(self.create_branch)
                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                this.create_branch = *on;
                                this.error = None;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().child(Input::new(&self.branch).small().disabled(!self.create_branch))),
            )
            .child(row().child(label("Location:")).child(div().flex_1().child(Input::new(&self.location).small())))
            .child(
                div()
                    .min_h(px(20.))
                    .text_size(metrics::fs_small())
                    .text_color(if self.error.is_some() { p.danger } else { p.fg_muted })
                    .children(shown.map(|e| crate::locale::text(&e))),
            )
            .child(
                row()
                    .justify_end()
                    .child(Button::new("worktree-cancel").small().label(crate::locale::text("Cancel")).on_click(
                        |_, window, cx| {
                            window.close_dialog(cx);
                        },
                    ))
                    .child(
                        Button::new("worktree-create")
                            .small()
                            .label(crate::locale::text("Create"))
                            .on_click(cx.listener(|this, _, window, cx| this.create(false, window, cx))),
                    )
                    .child(
                        Button::new("worktree-create-open")
                            .small()
                            .primary()
                            .label(crate::locale::text("Create and Open"))
                            .on_click(cx.listener(|this, _, window, cx| this.create(true, window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{default_location, worktree_problem};
    use std::path::Path;

    #[test]
    fn locations_and_problems() {
        assert_eq!(default_location(Path::new("/src/app"), "feature/x y"), Path::new("/src/app-x-y"));
        let root = Path::new(if cfg!(windows) { r"C:\p" } else { "/p" });
        assert_eq!(worktree_problem(root, "", None, &[]).as_deref(), Some("Choose a location"));
        assert_eq!(worktree_problem(root, "rel", None, &[]).as_deref(), Some("The location must be an absolute path"));
        let branches = ["main".to_owned()];
        let nowhere = if cfg!(windows) { r"C:\nowhere\x" } else { "/nowhere/x" };
        assert_eq!(
            worktree_problem(root, nowhere, Some("main"), &branches).as_deref(),
            Some("Branch 'main' already exists")
        );
        assert_eq!(worktree_problem(root, nowhere, Some("a b"), &branches).as_deref(), Some("Not a valid branch name"));
        assert_eq!(worktree_problem(root, nowhere, Some("topic"), &branches), None);
        let windows = Path::new("C:/src/app");
        assert_eq!(worktree_problem(windows, "C:/src/app-topic", None, &branches), None, "a Windows host");
    }
}
