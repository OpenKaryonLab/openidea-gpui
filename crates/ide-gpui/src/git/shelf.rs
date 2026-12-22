//! The Shelf tab of the Commit window (`ShelfPanel.tsx`): the shelved change lists, the files of the selected one,
//! Unshelve, Rename and Delete; Shelve Changes is asked from the Commit tab.

use super::Git;
use super::commit::tool;
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::{ChangedFile, ShelvedChangeList};
use std::path::PathBuf;

impl Git {
    pub fn ask_shelve(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if files.is_empty() {
            return self.fail("Check the changes to shelve".into(), cx);
        }
        let git = cx.entity();
        let prompt = Prompt {
            title: "Shelve Changes".into(),
            body: "Name".into(),
            input: Some(
                self.lists
                    .lists
                    .iter()
                    .find(|l| l.id == self.lists.active)
                    .map_or_else(String::new, |l| l.name.clone()),
            ),
            choices: vec![
                Choice::new("Shelve", move |text, _, cx| {
                    let name = text.unwrap_or_default().trim().to_owned();
                    if !name.is_empty() {
                        git.update(cx, |g, cx| g.shelve(name, files.clone(), cx));
                    }
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    pub fn shelve(&mut self, name: String, files: Vec<PathBuf>, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.after_saving(
            move |this, cx| {
                if this.busy.is_some() {
                    return;
                }
                let task = this
                    .backend
                    .call_trusted(cx, move |host, w| async move { vcs::vcs_shelve(&host, &w, name, files).await });
                this.exec("Shelving\u{2026}", task, cx, |this, _, cx| this.done("Changes shelved".into(), cx));
            },
            cx,
        );
    }

    /// The changelist an unshelve goes to by default: the one named like the shelf, else the active one.
    fn shelf_list(&self, id: &str) -> String {
        let name = self.shelves.iter().find(|s| s.id == id).map(|s| &s.name);
        let lists = &self.lists.lists;
        lists
            .iter()
            .find(|l| Some(&l.name) == name)
            .or_else(|| lists.iter().find(|l| l.id == self.lists.active))
            .map_or_else(String::new, |l| l.name.clone())
    }

    pub fn unshelve(&mut self, id: String, remove: bool, cx: &mut Context<Self>) {
        let list = self.shelf_list(&id);
        self.unshelve_into(id, remove, list, cx);
    }

    /// Asks for the changelist the changes go to; a new name makes a new one.
    fn ask_unshelve(&self, shelf: ShelvedChangeList, window: &mut Window, cx: &mut Context<Self>) {
        let choice = |label: &'static str, remove: bool| {
            let (git, id) = (cx.entity(), shelf.id.clone());
            Choice::new(label, move |text, _, cx| {
                let list = text.unwrap_or_default().trim().to_owned();
                if !list.is_empty() {
                    git.update(cx, |g, cx| g.unshelve_into(id.clone(), remove, list, cx));
                }
            })
        };
        let prompt = Prompt {
            title: "Unshelve Changes".into(),
            body: "Changelist (a new name adds one)".into(),
            input: Some(self.shelf_list(&shelf.id)),
            choices: vec![choice("Unshelve", false).primary(), choice("Unshelve and Delete", true), Choice::cancel()],
        };
        self.ask(prompt, window, cx);
    }

    /// The paths of a shelf, relative to its `base`, as the changes list them: relative to their own repository.
    fn shelved_rels(&self, base: Option<&std::path::Path>, paths: &[String]) -> Vec<String> {
        let roots = self.root_paths();
        let rel = |path: &String| {
            let full = base.or_else(|| self.root())?.join(path);
            let root = roots.iter().filter(|r| full.starts_with(r)).max_by_key(|r| r.components().count())?;
            Some(full.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/"))
        };
        paths.iter().map(|p| rel(p).unwrap_or_else(|| p.clone())).collect()
    }

    /// Unshelves into the changelist named `list`, which is added when there is none and something was applied.
    pub fn unshelve_into(&mut self, id: String, remove: bool, list: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.after_saving(
            move |this, cx| {
                if this.busy.is_some() {
                    return;
                }
                let shelf = this.shelves.iter().find(|s| s.id == id);
                let base = shelf.and_then(|s| s.repo.clone()).map(|r| r.into_path_buf());
                let task = this.backend.call_trusted(cx, move |host, w| async move {
                    vcs::vcs_unshelve(&host, &w, id, remove, None).await
                });
                this.exec("Unshelving\u{2026}", task, cx, move |this, outcome, cx| {
                    let paths = [outcome.applied.as_slice(), &outcome.conflicts].concat();
                    let rels = this.shelved_rels(base.as_deref(), &paths);
                    if !rels.is_empty() {
                        this.edit_lists(|s| super::move_to_named(s, &rels, &list), cx);
                    }
                    if outcome.conflicts.is_empty() {
                        this.done("Changes unshelved".into(), cx)
                    } else {
                        this.fail("Unshelved with conflicts".into(), cx)
                    }
                });
            },
            cx,
        );
    }

    fn shelf_diff(&self, id: String, cx: &App) -> Task<ide_core::IdeResult<Vec<ide_vcs::shelf::ShelfDiffFile>>> {
        self.backend.call(cx, move |host, w| async move { vcs::vcs_shelf_diff(&host, &w, id).await })
    }

    fn ask_rename_shelf(&self, shelf: ShelvedChangeList, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let prompt = Prompt {
            title: "Rename Shelf".into(),
            body: String::new(),
            input: Some(shelf.name.clone()),
            choices: vec![
                Choice::new("OK", move |text, _, cx| {
                    let name = text.unwrap_or_default().trim().to_owned();
                    if !name.is_empty() {
                        git.update(cx, |g, cx| g.rename_shelf(shelf.id.clone(), name, cx));
                    }
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    fn rename_shelf(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { vcs::vcs_shelf_rename(&host, &w, id, name).await });
        self.exec("Renaming\u{2026}", task, cx, |_, (), _| {});
    }

    fn confirm_delete_shelf(&self, shelf: ShelvedChangeList, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let prompt = Prompt {
            title: "Delete Shelf?".into(),
            body: crate::locale::message("{name} will be deleted.", "name", &shelf.name),
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, _, cx| git.update(cx, |g, cx| g.delete_shelf(shelf.id.clone(), cx)))
                    .danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    fn delete_shelf(&mut self, id: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { vcs::vcs_shelf_delete(&host, &w, id, None).await });
        self.exec("Deleting\u{2026}", task, cx, |_, (), _| {});
    }
}

pub struct ShelfPanel {
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    selected: Option<String>,
    _git: Subscription,
}

impl ShelfPanel {
    pub fn new(git: Entity<Git>, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&git, |_, _, cx| cx.notify());
        Self { git, workspace, selected: None, _git: subscription }
    }

    /// The selected shelf, else the newest.
    pub fn current(&self, cx: &App) -> Option<ShelvedChangeList> {
        let shelves = &self.git.read(cx).shelves;
        shelves.iter().find(|s| Some(&s.id) == self.selected.as_ref()).or(shelves.first()).cloned()
    }

    pub fn files(&self, cx: &App) -> Vec<ChangedFile> {
        self.current(cx).map(|s| s.files).unwrap_or_default()
    }

    pub fn select(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected = Some(id);
        cx.notify();
    }

    fn open_diff(&mut self, file: &ChangedFile, cx: &mut Context<Self>) {
        let Some(shelf) = self.current(cx) else { return };
        let git = self.git.read(cx);
        let Some(root) = shelf.repo.clone().map(|r| r.into_path_buf()).or_else(|| git.root().map(|r| r.to_path_buf()))
        else {
            return;
        };
        let rel = file.path.clone();
        let task = git.shelf_diff(shelf.id, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let found = match result {
                    Ok(files) => files.into_iter().find(|f| f.path == rel),
                    Err(e) => return this.git.update(cx, |g, cx| g.fail(e.message, cx)),
                };
                let Some(found) = found.filter(|f| f.before.is_some() || f.after.is_some()) else {
                    return this.git.update(cx, |g, cx| {
                        g.fail(crate::locale::message("No text diff for {file}", "file", &rel), cx)
                    });
                };
                let (before, after) = (found.before.unwrap_or_default(), found.after.unwrap_or_default());
                this.workspace.update(cx, |w, cx| w.open_shelf_diff(root.join(&rel), before, after, cx)).ok();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for ShelfPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let current = self.current(cx);
        let shelves = self.git.read(cx).shelves.clone();
        let files = self.files(cx);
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
                    .child(tool("shelf-unshelve", "unshelve", "Unshelve (Keep the Shelf)", false, cx).on_click(act(
                        current.clone(),
                        Act::Unshelve(false),
                        cx,
                    )))
                    .child(tool("shelf-pop", "check", "Unshelve and Delete", false, cx).on_click(act(
                        current.clone(),
                        Act::Unshelve(true),
                        cx,
                    )))
                    .child(
                        tool("shelf-unshelve-into", "layers", "Unshelve into Changelist\u{2026}", false, cx)
                            .on_click(act(current.clone(), Act::UnshelveInto, cx)),
                    )
                    .child(tool("shelf-rename", "changelist", "Rename Shelf\u{2026}", false, cx).on_click(act(
                        current.clone(),
                        Act::Rename,
                        cx,
                    )))
                    .child(tool("shelf-delete", "trash", "Delete Shelf", false, cx).on_click(act(
                        current.clone(),
                        Act::Delete,
                        cx,
                    )))
                    .child(tool("shelf-export", "export", "Create Patch\u{2026}", false, cx).on_click(act(
                        current.clone(),
                        Act::Export,
                        cx,
                    )))
                    .child(tool("shelf-import", "folder-open", "Import Patches\u{2026}", false, cx).on_click(
                        cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.choose_shelf_import(cx))),
                    )),
            )
            .children(self.git.read(cx).shelf_error.clone().map(|e| div().p_2().text_color(p.fg_muted).child(e)))
            .when(shelves.is_empty() && self.git.read(cx).shelf_error.is_none(), |d| {
                d.child(div().p_2().text_color(p.fg_muted).child(crate::locale::text("No shelved changes")))
            })
            .child(div().id("shelf-list").flex_none().max_h(relative(0.5)).overflow_y_scroll().children(
                shelves.iter().enumerate().map(|(i, s)| {
                    let id = s.id.clone();
                    let on = current.as_ref().is_some_and(|c| c.id == s.id);
                    div()
                        .id(("shelf-row", i))
                        .debug_selector(move || format!("shelf-row-{i}"))
                        .h(px(22.))
                        .px(px(8.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(p.selected))
                        .hover(|d| d.bg(p.hover))
                        .on_click(cx.listener(move |this, _, _, cx| this.select(id.clone(), cx)))
                        .child(div().flex_1().truncate().child(s.name.clone()))
                        .child(div().flex_none().text_color(p.fg_muted).child(crate::difftab::stamp(s.time_ms)))
                }),
            ))
            .child(div().id("shelf-files").flex_1().min_h_0().overflow_y_scroll().children(
                files.into_iter().enumerate().map(|(n, f)| {
                    let name = f.path.rsplit('/').next().unwrap_or(&f.path).to_owned();
                    div()
                        .id(("shelf-file", n))
                        .debug_selector(move || format!("shelf-file-{n}"))
                        .h(px(20.))
                        .px(px(8.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .cursor_pointer()
                        .hover(|d| d.bg(p.hover))
                        .on_click(cx.listener(move |this, _, _, cx| this.open_diff(&f, cx)))
                        .child(crate::icons::file_icon(&name, metrics::ICON, cx))
                        .child(div().truncate().child(name.clone()))
                }),
            ))
    }
}

#[derive(Clone, Copy)]
enum Act {
    Unshelve(bool),
    UnshelveInto,
    Rename,
    Delete,
    Export,
}

fn act(
    shelf: Option<ShelvedChangeList>,
    what: Act,
    cx: &mut Context<ShelfPanel>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |this, _, window, cx| {
        let Some(shelf) = shelf.clone() else { return };
        this.git.update(cx, |g, cx| match what {
            Act::Unshelve(remove) => g.unshelve(shelf.id, remove, cx),
            Act::UnshelveInto => g.ask_unshelve(shelf, window, cx),
            Act::Rename => g.ask_rename_shelf(shelf, window, cx),
            Act::Delete => g.confirm_delete_shelf(shelf, window, cx),
            Act::Export => g.ask_export_shelf(shelf, window, cx),
        });
    })
}
