//! Manage Remotes (add, rename, change the URL, remove) and tag deletion with Restore and Delete on Remote: ports of
//! `RemotesDialog` in `gitMenuDialogs.tsx` and `deleteTag` / `pushTag` in `branchOps.ts`.

use super::{Git, GitEvent};
use crate::prompt::{Choice, Level, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use ide_host::ops::vcs::commands::{self as vcs, RemoteOp};
use ide_vcs::{DeletedTag, Remote, RemoteEdit};
use std::rc::Rc;

/// A button of a notification.
type NoticeAction = Rc<dyn Fn(&mut Window, &mut App)>;

/// Why `name` cannot name a remote (`existing`: the other remotes), as the web's `validateRemoteName`.
pub fn remote_problem(name: &str, existing: &[String]) -> Option<String> {
    let n = name.trim();
    if n.is_empty() {
        return Some(crate::locale::text("Enter a remote name").to_string());
    }
    if n.chars().any(|c| c.is_whitespace() || "~^:?*[\\".contains(c)) || n.starts_with('-') || n.contains("..") {
        return Some(crate::locale::text("Invalid remote name").to_string());
    }
    existing.iter().any(|e| e == n).then(|| crate::locale::message("Remote '{name}' already exists", "name", n))
}

/// The tags among a commit's refs (`tag: v1` → `v1`).
pub fn tags_of(refs: &[String]) -> Vec<String> {
    refs.iter().filter_map(|r| r.strip_prefix("tag: ")).map(str::to_owned).collect()
}

impl Git {
    /// Loads the remotes after a refresh, apart from it, so the status never waits for git.
    pub(super) fn refresh_remotes(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, w| async move { vcs::vcs_remotes(&host, &w, None).await });
        cx.spawn(async move |this, cx| {
            if let Ok(remotes) = task.await {
                this.update(cx, |this, cx| {
                    if this.remotes != remotes {
                        this.remotes = remotes;
                        cx.emit(GitEvent::RemotesChanged);
                    }
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn load_remotes(&self, cx: &App) -> Task<IdeResult<Vec<Remote>>> {
        self.backend.call(cx, |host, w| async move {
            let mut remotes = vcs::vcs_remotes(&host, &w, None).await?;
            for r in &mut remotes {
                let key = format!("remote.{}.url", r.name);
                if let Some(raw) = vcs::vcs_config_get(&host, &w, None, key).await.ok().flatten() {
                    r.url = raw;
                }
            }
            Ok(remotes)
        })
    }

    /// Applies one Manage Remotes edit; the branches are read again after it, as remote-tracking ones may change.
    pub fn edit_remote(&mut self, edit: RemoteEdit, cx: &mut Context<Self>) -> Task<IdeResult<()>> {
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { vcs::vcs_edit_remote(&host, &w, None, edit).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.refresh(cx)).ok();
            result
        })
    }

    /// Tag › Delete: deletes the local tag; the balloon restores it or deletes it on the remotes too.
    pub fn delete_tag(&mut self, name: String, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let tag = name.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let deleted = vcs::vcs_delete_tag(&host, &w, None, name).await?;
            let remotes = vcs::vcs_remotes(&host, &w, None).await.unwrap_or_default();
            Ok((deleted, remotes.len()))
        });
        self.exec("Deleting the tag\u{2026}", task, cx, move |this, (deleted, remotes), cx| {
            this.reload_log(cx);
            this.last_deleted_tag = Some(deleted.clone());
            let Ok(overlay) = this.workspace.read_with(cx, |w, _| w.overlay().clone()) else { return };
            let (restore, on_remote) = (cx.entity(), cx.entity());
            let kept = deleted.clone();
            let mut actions: Vec<(&'static str, NoticeAction)> =
                vec![("Restore", Rc::new(move |_, cx| restore.update(cx, |g, cx| g.restore_tag(kept.clone(), cx))))];
            if remotes > 0 {
                let label = if remotes == 1 { "Delete on Remote" } else { "Delete on Remotes" };
                actions.push((
                    label,
                    Rc::new(move |_, cx| on_remote.update(cx, |g, cx| g.delete_tag_on_remotes(deleted.clone(), cx))),
                ));
            }
            overlay.update(cx, |o, cx| {
                o.notify_with(Level::Info, crate::locale::message("Deleted tag {tag}", "tag", &tag), actions, cx)
            });
        });
    }

    pub fn restore_tag(&mut self, deleted: DeletedTag, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let name = deleted.name.clone();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { vcs::vcs_restore_tag(&host, &w, None, deleted).await });
        self.exec("Restoring the tag\u{2026}", task, cx, move |this, (), cx| {
            this.last_deleted_tag = None;
            this.done(crate::locale::message("Restored tag {tag}", "tag", &name), cx);
            this.reload_log(cx);
        });
    }

    /// Deletes the tag on every remote that still has it pointing where the local one did.
    pub fn delete_tag_on_remotes(&mut self, deleted: DeletedTag, cx: &mut Context<Self>) {
        let notice = crate::locale::message("Deleted tag {tag} on the remotes", "tag", &deleted.name);
        self.remote("Deleting the remote tag\u{2026}", RemoteOp::DeleteTagOnRemotes { deleted }, notice, cx);
    }

    /// Push Tag › Push to `remote`.
    pub fn push_tag(&mut self, tag: String, remote: String, cx: &mut Context<Self>) {
        let notice = crate::locale::messages("Pushed tag {tag} to {remote}", &[("tag", &tag), ("remote", &remote)]);
        self.remote("Pushing the tag\u{2026}", RemoteOp::PushTag { tag, remote }, notice, cx);
    }

    /// Delete Tag of the log: asks first, as the web's tag menu does for a destructive item.
    pub fn confirm_delete_tag(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let prompt = Prompt {
            title: "Delete Tag".into(),
            body: crate::locale::message(
                "Delete tag '{name}'? It can be restored from the notification.",
                "name",
                &name,
            ),
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, _, cx| git.update(cx, |g, cx| g.delete_tag(name, cx))).danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Editing {
    Add,
    Edit(String),
}

/// Git › Manage Remotes…: the remotes of the repository with Add, Remove and Edit.
pub struct RemotesDialog {
    git: Entity<Git>,
    remotes: Vec<Remote>,
    selected: Option<usize>,
    error: Option<String>,
    editing: Option<Editing>,
    name: Entity<InputState>,
    url: Entity<InputState>,
    saving: bool,
    _task: Option<Task<()>>,
}

pub fn open_remotes(git: Entity<Git>, window: &mut Window, cx: &mut App) -> Entity<RemotesDialog> {
    let dialog = cx.new(|cx| RemotesDialog::new(git, window, cx));
    let body = dialog.clone();
    window.open_dialog(cx, move |d, _, _| {
        d.title(crate::locale::text("Git Remotes")).w(px(600.)).on_ok(|_, _, _| true).child(body.clone())
    });
    dialog
}

impl RemotesDialog {
    pub fn new(git: Entity<Git>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        let url = cx.new(|cx| InputState::new(window, cx));
        let mut this = Self {
            git,
            remotes: Vec::new(),
            selected: None,
            error: None,
            editing: None,
            name,
            url,
            saving: false,
            _task: None,
        };
        this.reload(cx);
        this
    }

    pub fn remotes(&self) -> &[Remote] {
        &self.remotes
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn editing(&self) -> Option<&Editing> {
        self.editing.as_ref()
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let task = self.git.read(cx).load_remotes(cx);
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(list) => {
                        let keep = this.selected.and_then(|i| this.remotes.get(i)).map(|r| r.name.clone());
                        this.selected = keep
                            .and_then(|n| list.iter().position(|r| r.name == n))
                            .or((!list.is_empty()).then_some(0));
                        this.remotes = list;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = (index < self.remotes.len()).then_some(index);
        cx.notify();
    }

    pub fn start_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let initial = if self.remotes.iter().any(|r| r.name == "origin") { "" } else { "origin" };
        self.start(Editing::Add, initial.to_owned(), String::new(), window, cx);
    }

    pub fn start_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.selected.and_then(|i| self.remotes.get(i)).cloned() else { return };
        self.start(Editing::Edit(r.name.clone()), r.name, r.url, window, cx);
    }

    fn start(&mut self, editing: Editing, name: String, url: String, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |s, cx| s.set_value(name, window, cx));
        self.url.update(cx, |s, cx| s.set_value(url, window, cx));
        self.name.update(cx, |s, cx| s.focus(window, cx));
        (self.editing, self.error) = (Some(editing), None);
        cx.notify();
    }

    /// Types into the edit form.
    pub fn set_form(&mut self, name: &str, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |s, cx| s.set_value(name.to_owned(), window, cx));
        self.url.update(cx, |s, cx| s.set_value(url.to_owned(), window, cx));
        self.error = None;
        cx.notify();
    }

    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        cx.notify();
    }

    /// What blocks OK of the edit form.
    pub fn form_problem(&self, cx: &App) -> Option<String> {
        let editing = self.editing.as_ref()?;
        let others: Vec<String> = self
            .remotes
            .iter()
            .map(|r| r.name.clone())
            .filter(|n| !matches!(editing, Editing::Edit(old) if old == n))
            .collect();
        remote_problem(&self.name.read(cx).value(), &others).or_else(|| {
            self.url.read(cx).value().trim().is_empty().then(|| crate::locale::text("Enter the remote URL").to_string())
        })
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(editing) = self.editing.clone() else { return };
        if let Some(problem) = self.form_problem(cx) {
            self.error = Some(problem);
            return cx.notify();
        }
        let (name, url) = (self.name.read(cx).value().trim().to_owned(), self.url.read(cx).value().trim().to_owned());
        let edit = match editing {
            Editing::Add => RemoteEdit::Add { name: name.clone(), url },
            Editing::Edit(old) => RemoteEdit::Edit { name: old, new_name: name.clone(), url },
        };
        self.apply(edit, Some(name), cx);
    }

    fn apply(&mut self, edit: RemoteEdit, select: Option<String>, cx: &mut Context<Self>) {
        self.saving = true;
        let task = self.git.update(cx, |g, cx| g.edit_remote(edit, cx));
        self._task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(()) => {
                        this.editing = None;
                        this.error = None;
                        if let Some(name) = select {
                            this.remotes.push(Remote { name, url: String::new(), resolved_url: None });
                            this.selected = Some(this.remotes.len() - 1);
                        }
                    }
                    Err(e) => this.error = Some(e.message),
                }
                this.reload(cx);
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn confirm_remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.selected.and_then(|i| self.remotes.get(i)).map(|r| r.name.clone()) else { return };
        let dialog = cx.entity();
        let prompt = Prompt {
            title: "Remove Remote".into(),
            body: crate::locale::message(
                "Remove remote '{name}'? Its remote-tracking branches are deleted.",
                "name",
                &name,
            ),
            input: None,
            choices: vec![
                Choice::new("Remove", move |_, _, cx| {
                    dialog.update(cx, |d, cx| d.apply(RemoteEdit::Remove { name }, None, cx))
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.git.update(cx, |g, cx| g.ask(prompt, window, cx));
    }

    fn form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let problem = self.error.clone().or_else(|| {
            let typed = !self.name.read(cx).value().is_empty() || !self.url.read(cx).value().is_empty();
            self.form_problem(cx).filter(|_| typed)
        });
        let title = match &self.editing {
            Some(Editing::Edit(_)) => "Edit Remote",
            _ => "Define Remote",
        };
        let row = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(48.)).flex_none().child(crate::locale::text(label)))
                .child(div().flex_1().child(Input::new(input)))
        };
        div()
            .debug_selector(|| "remotes-form".to_owned())
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .border_1()
            .border_color(p.border_popup)
            .rounded(metrics::control_radius())
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.fg_strong).child(crate::locale::text(title)))
            .child(row("Name:", &self.name))
            .child(row("URL:", &self.url))
            .children(problem.map(|e| div().text_color(p.danger).child(crate::locale::text(&e))))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("remotes-form-cancel")
                            .label(crate::locale::text("Cancel"))
                            .disabled(self.saving)
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_edit(cx))),
                    )
                    .child(
                        Button::new("remotes-form-ok")
                            .primary()
                            .label(crate::locale::text("OK"))
                            .disabled(self.saving || self.form_problem(cx).is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            )
    }
}

impl Render for RemotesDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let has = self.selected.is_some();
        let rows: Vec<AnyElement> = self
            .remotes
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let on = self.selected == Some(i);
                div()
                    .id(("remote-row", i))
                    .debug_selector(move || format!("remote-row-{i}"))
                    .flex()
                    .flex_row()
                    .gap_2()
                    .px_2()
                    .py(px(2.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(p.selected))
                    .hover(|d| d.bg(p.toolbar_hover))
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        this.select(i, cx);
                        if e.click_count() == 2 {
                            this.start_edit(window, cx);
                        }
                    }))
                    .child(div().w(px(120.)).flex_none().truncate().child(r.name.clone()))
                    .child(div().flex_1().truncate().text_color(p.fg_muted).child(r.url.clone()))
                    .into_any_element()
            })
            .collect();
        let empty = rows.is_empty();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        crate::find::icon_button("remotes-add", "plus", "Add Remote\u{2026}".into(), false, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.start_add(window, cx))),
                    )
                    .child(
                        crate::find::icon_button("remotes-remove", "minus", "Remove Remote".into(), false, cx)
                            .when(!has, |d| d.opacity(0.4))
                            .on_click(cx.listener(|this, _, window, cx| this.confirm_remove(window, cx))),
                    )
                    .child(
                        Button::new("remotes-edit")
                            .small()
                            .label(format!("{}\u{2026}", crate::locale::text_in_context("button", "Edit")))
                            .disabled(!has)
                            .on_click(cx.listener(|this, _, window, cx| this.start_edit(window, cx))),
                    ),
            )
            .child(
                div()
                    .id("remotes-list")
                    .h(px(180.))
                    .overflow_y_scroll()
                    .border_1()
                    .border_color(p.border_popup)
                    .rounded(metrics::control_radius())
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .px_2()
                            .text_color(p.fg_muted)
                            .child(div().w(px(120.)).flex_none().child(crate::locale::text("Name")))
                            .child(div().flex_1().child(crate::locale::text("URL"))),
                    )
                    .when(empty, |d| {
                        d.child(div().px_2().text_color(p.fg_muted).child(crate::locale::text("No remotes")))
                    })
                    .children(rows),
            )
            .when(self.editing.is_some(), |d| d.child(self.form(cx)))
            .when(self.editing.is_none(), |d| {
                d.children(self.error.clone().map(|e| div().text_color(p.danger).child(e)))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{remote_problem, tags_of};

    #[test]
    fn remote_names_follow_the_web_rules() {
        let existing = vec!["origin".to_owned()];
        assert_eq!(remote_problem(" ", &existing).as_deref(), Some("Enter a remote name"));
        assert_eq!(remote_problem("a b", &existing).as_deref(), Some("Invalid remote name"));
        assert_eq!(remote_problem("-x", &existing).as_deref(), Some("Invalid remote name"));
        assert_eq!(remote_problem("a..b", &existing).as_deref(), Some("Invalid remote name"));
        assert_eq!(remote_problem("origin", &existing).as_deref(), Some("Remote 'origin' already exists"));
        assert_eq!(remote_problem(" upstream ", &existing), None);
    }

    #[test]
    fn tags_come_from_the_tag_refs() {
        let refs = vec!["HEAD".to_owned(), "main".to_owned(), "tag: v1".to_owned(), "tag: v2".to_owned()];
        assert_eq!(tags_of(&refs), ["v1", "v2"]);
    }
}
