//! What only Subversion has (`svn.tsx`): Update of files and folders, Cleanup, Lock and Unlock, svn:ignore,
//! Relocate, Create Branch or Tag, Reverse Merge and Properties. The rest of a working copy goes through the
//! same model and commands as a Git repository.

use super::Git;
use crate::locale;
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeResult, RequestId};
use ide_host::ops::Channel;
use ide_host::ops::svn::{self, SvnPropertyDiff, SvnUpdateOptions};
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::VcsKind;
use std::path::{Path, PathBuf};

/// `name` with the characters of a pattern matching only themselves.
pub fn ignore_literal(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '[' | ']' | '*' | '?' => out.extend(['[', c, ']']),
            _ => out.push(c),
        }
    }
    out
}

/// The line of development a typed name creates: a bare name is a branch, `tags/x` a tag.
pub fn line_name(name: &str) -> Option<String> {
    let name = name.trim();
    let line = match name.split_once('/') {
        Some(("branches" | "tags", _)) => name.to_owned(),
        _ => format!("branches/{name}"),
    };
    let rest = line.split_once('/')?.1;
    (!rest.is_empty() && !rest.starts_with('/') && !rest.contains(char::is_whitespace)).then_some(line)
}

fn count(n: u32, what: &str) -> Option<String> {
    (n > 0).then(|| locale::message(what, "n", &n.to_string()))
}

impl Git {
    /// The roots of the Subversion working copies of the project.
    pub fn svn_roots(&self) -> Vec<PathBuf> {
        self.roots.iter().filter(|r| r.kind == VcsKind::Subversion).map(|r| r.root.0.clone()).collect()
    }

    /// The working copy `path` is in, unless a deeper repository of another kind holds it.
    pub fn svn_root_of(&self, path: &Path) -> Option<PathBuf> {
        self.roots
            .iter()
            .filter(|r| path.starts_with(&r.root.0))
            .max_by_key(|r| r.root.0.components().count())
            .filter(|r| r.kind == VcsKind::Subversion)
            .map(|r| r.root.0.clone())
    }

    /// `paths` by the working copy that holds them; those of other repositories are left out.
    fn by_working_copy(&self, paths: Vec<PathBuf>) -> Vec<(PathBuf, Vec<PathBuf>)> {
        let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
        for path in paths {
            let Some(root) = self.svn_root_of(&path) else { continue };
            match groups.iter_mut().find(|(r, _)| *r == root) {
                Some((_, list)) => list.push(path),
                None => groups.push((root, vec![path])),
            }
        }
        groups
    }

    /// Update File / Update Directory: `svn update` of the selected paths only, one per working copy.
    pub fn svn_update(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let groups = self.by_working_copy(paths);
        if groups.is_empty() || self.busy.is_some() {
            return;
        }
        self.after_saving(move |this, cx| this.run_svn_update(groups, cx), cx);
    }

    fn run_svn_update(&mut self, groups: Vec<(PathBuf, Vec<PathBuf>)>, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let mut results = Vec::new();
            for (root, paths) in groups {
                let options =
                    SvnUpdateOptions { revision: None, depth: None, set_depth: false, ignore_externals: false };
                let (request, out) = (RequestId::next(), Channel::new(|_: String| {}));
                results.push(svn::svn_update_options(&host, &w, Some(root), request, paths, options, out).await?);
            }
            Ok(results)
        });
        self.exec("Updating\u{2026}", task, cx, |this, results, cx| {
            let sum = |f: fn(&svn::SvnUpdateResult) -> u32| results.iter().map(f).sum::<u32>();
            let parts: Vec<String> = [
                count(sum(|r| r.updated), "{n} updated"),
                count(sum(|r| r.added), "{n} added"),
                count(sum(|r| r.deleted), "{n} deleted"),
                count(sum(|r| r.merged), "{n} merged"),
                count(sum(|r| r.conflicted), "{n} in conflict"),
            ]
            .into_iter()
            .flatten()
            .collect();
            let revision = results.iter().filter_map(|r| r.revision).max().map_or(String::new(), |r| r.to_string());
            if sum(|r| r.conflicted) > 0 {
                let text = locale::messages(
                    "Updated to revision {revision} with conflicts: {files}",
                    &[("revision", &revision), ("files", &parts.join(", "))],
                );
                return this.fail(text, cx);
            }
            let text = if parts.is_empty() {
                locale::message("Already at revision {revision}", "revision", &revision)
            } else {
                locale::messages(
                    "Updated to revision {revision}: {files}",
                    &[("revision", &revision), ("files", &parts.join(", "))],
                )
            };
            this.done(text, cx);
        });
    }

    /// Cleanup: finishes or undoes an operation that was interrupted, and drops its locks.
    pub fn svn_cleanup(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        let task =
            self.backend.call_trusted(cx, move |host, w| async move { svn::svn_cleanup(&host, &w, Some(root)).await });
        self.exec("Cleaning up\u{2026}", task, cx, |this, (), cx| {
            this.done(locale::text("The working copy is cleaned up").to_string(), cx)
        });
    }

    /// Lock…: asks for the comment; Steal Lock takes the files from another working copy that holds them.
    pub fn ask_svn_lock(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let answer = |label: &'static str, steal: bool| {
            let (git, paths) = (cx.entity(), paths.clone());
            Choice::new(label, move |comment, _, cx| {
                git.update(cx, |g, cx| g.svn_lock(paths, comment.unwrap_or_default(), steal, cx))
            })
        };
        let choices = vec![answer("Lock", false).primary(), answer("Steal Lock", true).danger(), Choice::cancel()];
        let body = locale::text("Lock comment:").to_string();
        let title = locale::text("Lock Files").to_string();
        self.ask(Prompt { title, body, input: Some(String::new()), choices }, window, cx);
    }

    pub fn svn_lock(&mut self, paths: Vec<PathBuf>, comment: String, steal: bool, cx: &mut Context<Self>) {
        let groups = self.by_working_copy(paths);
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            for (_, paths) in groups {
                svn::svn_lock(&host, &w, paths, comment.clone(), steal).await?;
            }
            Ok(())
        });
        self.exec("Locking\u{2026}", task, cx, |this, (), cx| this.done(locale::text("Locked").to_string(), cx));
    }

    /// Unlock…: Break Lock also drops a lock that another user or working copy holds.
    pub fn ask_svn_unlock(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let answer = |label: &'static str, force: bool| {
            let (git, paths) = (cx.entity(), paths.clone());
            Choice::new(label, move |_, _, cx| git.update(cx, |g, cx| g.svn_unlock(paths, force, cx)))
        };
        let choices = vec![answer("Unlock", false).primary(), answer("Break Lock", true).danger(), Choice::cancel()];
        let body = match paths.as_slice() {
            [one] => one.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            _ => locale::message("{n} files", "n", &paths.len().to_string()),
        };
        self.ask(Prompt { title: locale::text("Unlock Files").to_string(), body, input: None, choices }, window, cx);
    }

    pub fn svn_unlock(&mut self, paths: Vec<PathBuf>, force: bool, cx: &mut Context<Self>) {
        let groups = self.by_working_copy(paths);
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            for (_, paths) in groups {
                svn::svn_unlock(&host, &w, paths, force).await?;
            }
            Ok(())
        });
        self.exec("Unlocking\u{2026}", task, cx, |this, (), cx| this.done(locale::text("Unlocked").to_string(), cx));
    }

    /// Add to svn:ignore: one path may be ignored by a pattern the user edits, several by their names.
    pub fn ask_svn_ignore(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let name = |p: &PathBuf| ignore_literal(&p.file_name().unwrap_or_default().to_string_lossy());
        let [path] = paths.as_slice() else {
            let items = paths.iter().map(|p| (p.clone(), name(p))).collect();
            return self.svn_ignore(items, cx);
        };
        let (git, target) = (cx.entity(), path.clone());
        let prompt = Prompt {
            title: locale::text("Add to svn:ignore").to_string(),
            body: locale::text("Name or pattern (like *.log) to ignore in the folder:").to_string(),
            input: Some(name(path)),
            choices: vec![
                Choice::new("Ignore", move |pattern, _, cx| {
                    let pattern = pattern.unwrap_or_default().trim().to_owned();
                    if !pattern.is_empty() {
                        git.update(cx, |g, cx| g.svn_ignore(vec![(target, pattern)], cx));
                    }
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    /// Adds each pattern to the `svn:ignore` property of the folder its path is in.
    pub fn svn_ignore(&mut self, items: Vec<(PathBuf, String)>, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            for (path, pattern) in items {
                svn::svn_ignore_pattern(&host, &w, path, pattern).await?;
            }
            Ok(())
        });
        self.exec("Ignoring\u{2026}", task, cx, |_, (), _| {});
    }

    /// Relocate…: the repository of the working copy moved to another address.
    pub fn ask_svn_relocate(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let of = root.clone();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { svn::svn_repository_info(&host, &w, Some(of)).await });
        cx.spawn_in(window, async move |this, cx| {
            let info = task.await;
            this.update_in(cx, |this, window, cx| {
                let info = match info {
                    Ok(info) => info,
                    Err(e) => return this.fail(e.message, cx),
                };
                let git = cx.entity();
                let was = info.url.clone();
                let prompt = Prompt {
                    title: locale::text("Relocate Working Copy").to_string(),
                    body: locale::text("New URL of the working copy:").to_string(),
                    input: Some(info.url),
                    choices: vec![
                        Choice::new("Relocate", move |url, _, cx| {
                            let url = url.unwrap_or_default().trim().to_owned();
                            if !url.is_empty() && url != was {
                                git.update(cx, |g, cx| g.svn_relocate(root, url, cx));
                            }
                        })
                        .primary(),
                        Choice::cancel(),
                    ],
                };
                this.ask(prompt, window, cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn svn_relocate(&mut self, root: PathBuf, url: String, cx: &mut Context<Self>) {
        let text = locale::message("Relocated to {url}", "url", &url);
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { svn::svn_relocate(&host, &w, Some(root), url).await });
        self.exec("Relocating\u{2026}", task, cx, |this, (), cx| this.done(text, cx));
    }

    /// Create Branch or Tag…: a copy on the server, then a switch to it.
    pub fn ask_svn_line(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let prompt = Prompt {
            title: locale::text("Create Branch or Tag").to_string(),
            body: locale::text("Name of the branch, or tags/<name> for a tag:").to_string(),
            input: Some(String::new()),
            choices: vec![
                Choice::new("Create", move |name, _, cx| {
                    git.update(cx, |g, cx| match line_name(&name.unwrap_or_default()) {
                        Some(line) => g.svn_create_line(root, line, cx),
                        None => g.fail(locale::text("Enter a branch name, or tags/<name> for a tag").into(), cx),
                    });
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    pub fn svn_create_line(&mut self, root: PathBuf, line: String, cx: &mut Context<Self>) {
        let text = locale::message("Created and switched to {line}", "line", &line);
        self.after_saving(
            move |this, cx| {
                let task = this.backend.call_trusted(cx, move |host, w| async move {
                    vcs::vcs_checkout(&host, &w, Some(root), line, true, None, None).await.map(|_| ())
                });
                this.exec("Creating the branch\u{2026}", task, cx, |this, (), cx| this.done(text, cx));
            },
            cx,
        );
    }

    /// Merge From…: asks for the branch, then merges what the working copy does not have of it yet.
    pub fn ask_svn_merge(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let git = cx.entity();
        let prompt = Prompt {
            title: locale::text("Merge From").to_string(),
            body: locale::text("Name of the branch to merge, trunk, or a repository URL:").to_string(),
            input: Some("trunk".into()),
            choices: vec![
                Choice::new("Merge", move |from, _, cx| {
                    let from = from.unwrap_or_default().trim().to_owned();
                    if !from.is_empty() {
                        git.update(cx, |g, cx| g.svn_merge_from(root, from, cx));
                    }
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    pub fn svn_merge_from(&mut self, root: PathBuf, from: String, cx: &mut Context<Self>) {
        self.after_saving(
            move |this, cx| {
                let source = from.clone();
                let task = this.backend.call_trusted(cx, move |host, w| async move {
                    let known = svn::svn_merge_sources(&host, &w, Some(root.clone())).await?;
                    let url = match known.into_iter().find(|s| s.name == source) {
                        Some(line) => line.url,
                        None if source.contains("://") || source.starts_with("^/") => source,
                        None => {
                            let text = locale::message("There is no branch {name}", "name", &source);
                            return Err(ide_core::IdeError::not_found(text));
                        }
                    };
                    let options = svn::SvnMergeOptions {
                        source_url: url,
                        revisions: None,
                        reintegrate: false,
                        dry_run: false,
                        record_only: false,
                        ignore_ancestry: false,
                        force: false,
                        ignore_whitespace: None,
                        depth: None,
                    };
                    let out = Channel::new(|_: String| {});
                    svn::svn_merge(&host, &w, Some(root), RequestId::next(), options, out).await
                });
                this.exec("Merging\u{2026}", task, cx, move |this, result, cx| {
                    let text = match (result.conflicted, result.updated + result.added + result.deleted) {
                        (0, 0) => "{branch} has nothing new to merge",
                        (0, _) => "Merged {branch} into the working copy",
                        _ => return this.fail(locale::message("Merging {branch} left conflicts", "branch", &from), cx),
                    };
                    this.done(locale::message(text, "branch", &from), cx);
                });
            },
            cx,
        );
    }

    /// Whether the log and the branches shown are those of a Subversion working copy.
    pub fn shows_svn(&self) -> bool {
        self.roots.first().is_some_and(|r| r.kind == VcsKind::Subversion)
    }

    /// Reverse Merge: takes the changes of `revisions` back out of the working copy; they are not committed.
    pub fn svn_reverse_merge(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let root = self.roots.first().map(|r| r.root.0.clone());
        let mut revisions: Vec<u64> = ids.iter().filter_map(|id| id.trim_start_matches('r').parse().ok()).collect();
        if revisions.is_empty() || self.busy.is_some() {
            return;
        }
        // The newest first, as each was made on top of the ones before it.
        revisions.sort_unstable_by(|a, b| b.cmp(a));
        self.after_saving(
            move |this, cx| {
                let shown = revisions.iter().map(u64::to_string).collect::<Vec<_>>().join(", ");
                let task = this.backend.call_trusted(cx, move |host, w| async move {
                    let mut conflicted = 0;
                    for revision in revisions {
                        let (request, out) = (RequestId::next(), Channel::new(|_: String| {}));
                        let done = svn::svn_revert_revision(&host, &w, root.clone(), request, revision, out).await?;
                        conflicted += done.conflicted;
                        if conflicted > 0 {
                            break;
                        }
                    }
                    Ok(conflicted)
                });
                this.exec("Merging\u{2026}", task, cx, move |this, conflicted, cx| {
                    let revision = shown;
                    if conflicted > 0 {
                        let text = "Taking back revision {revision} left conflicts";
                        return this.fail(locale::message(text, "revision", &revision), cx);
                    }
                    let text = "The changes of revision {revision} are taken back in the working copy";
                    this.done(locale::message(text, "revision", &revision), cx);
                });
            },
            cx,
        );
    }
}

/// Properties of a file or folder: what they are, what they were in the revision checked out, and an editor.
pub struct PropertiesDialog {
    git: Entity<Git>,
    path: PathBuf,
    rows: Vec<SvnPropertyDiff>,
    selected: Option<usize>,
    name: Entity<InputState>,
    value: Entity<TextareaState>,
    loading: bool,
    error: Option<String>,
    task: Option<Task<()>>,
}

pub fn open_properties(git: Entity<Git>, path: PathBuf, window: &mut Window, cx: &mut App) -> Entity<PropertiesDialog> {
    let title = locale::message(
        "Subversion Properties of {name}",
        "name",
        &path.file_name().unwrap_or_default().to_string_lossy(),
    );
    let dialog = cx.new(|cx| {
        let mut d = PropertiesDialog {
            git,
            path,
            rows: Vec::new(),
            selected: None,
            name: cx.new(|cx| InputState::new(window, cx).placeholder("svn:eol-style")),
            value: cx.new(|cx| TextareaState::new(window, cx)),
            loading: false,
            error: None,
            task: None,
        };
        d.load(cx);
        d
    });
    let body = dialog.clone();
    window.open_dialog(cx, move |d, _, _| d.title(title.clone()).w(px(600.)).child(body.clone()));
    dialog
}

impl PropertiesDialog {
    pub fn rows(&self) -> &[SvnPropertyDiff] {
        &self.rows
    }

    pub fn is_busy(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Runs `change` when there is one, then reads the properties again.
    fn run(&mut self, change: Option<(String, Option<String>)>, cx: &mut Context<Self>) {
        let path = self.path.clone();
        self.loading = true;
        let task = self.git.read(cx).backend().call_trusted(cx, move |host, w| async move {
            if let Some((name, value)) = change {
                svn::svn_set_property(&host, &w, path.clone(), name, value).await?;
            }
            svn::svn_properties_diff(&host, &w, path).await
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result: IdeResult<Vec<SvnPropertyDiff>> = task.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(rows) => {
                        let was = this.selected.and_then(|i| this.rows.get(i)).map(|r| r.name.clone());
                        this.selected = was.and_then(|n| rows.iter().position(|r| r.name == n));
                        (this.rows, this.error) = (rows, None);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                this.git.update(cx, |g, cx| g.refresh(cx));
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.run(None, cx);
    }

    /// Selects a property and puts it in the form.
    pub fn select(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(i) else { return };
        let (name, value) = (row.name.clone(), row.value.clone().or(row.base_value.clone()).unwrap_or_default());
        self.selected = Some(i);
        self.set_form(&name, &value, window, cx);
    }

    pub fn set_form(&mut self, name: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |s, cx| s.set_value(name.to_owned(), window, cx));
        self.value.update(cx, |s, cx| s.set_value(value.to_owned(), window, cx));
        cx.notify();
    }

    fn named(&self, cx: &App) -> Option<String> {
        let name = self.name.read(cx).value().trim().to_owned();
        (!name.is_empty() && !self.loading).then_some(name)
    }

    pub fn set(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.named(cx) else { return };
        let value = self.value.read(cx).value().to_string();
        self.run(Some((name, Some(value))), cx);
    }

    pub fn delete(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.named(cx).filter(|n| self.rows.iter().any(|r| r.name == *n && r.value.is_some())) else {
            return;
        };
        self.run(Some((name, None)), cx);
    }

    fn row(&self, i: usize, p: theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[i];
        let on = self.selected == Some(i);
        let color = match (&row.value, &row.base_value) {
            (Some(_), None) => p.vcs_added,
            (None, _) => p.vcs_deleted,
            (now, was) if now != was => p.vcs_modified,
            _ => p.fg,
        };
        let shown = row.value.as_deref().or(row.base_value.as_deref()).unwrap_or_default();
        div()
            .id(("svn-property", i))
            .debug_selector(move || format!("svn-property-{i}"))
            .h(px(22.))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .cursor_pointer()
            .when(on, |d| d.bg(p.selected))
            .when(!on, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().w(px(160.)).flex_none().truncate().text_color(color).child(row.name.clone()))
            .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(shown.replace('\n', " \u{23ce} ")))
            .on_click(cx.listener(move |this, _, window, cx| this.select(i, window, cx)))
            .into_any_element()
    }
}

impl Render for PropertiesDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let named = self.named(cx);
        let there = named.as_ref().is_some_and(|n| self.rows.iter().any(|r| r.name == *n && r.value.is_some()));
        let rows: Vec<AnyElement> = (0..self.rows.len()).map(|i| self.row(i, p, cx)).collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .id("svn-properties")
                    .h(px(180.))
                    .overflow_y_scroll()
                    .rounded(metrics::control_radius())
                    .border_1()
                    .border_color(p.border)
                    .when(rows.is_empty() && !self.loading, |d| {
                        d.child(div().p_2().text_color(p.fg_muted).child(locale::text("No properties")))
                    })
                    .children(rows),
            )
            .child(Input::new(&self.name).small())
            .child(Textarea::new(&self.value).h(px(90.)))
            .children(self.error.clone().map(|e| div().text_color(p.danger).child(e)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "svn-property-delete".to_owned()).child(
                            Button::new("svn-property-delete")
                                .small()
                                .label("Delete")
                                .disabled(!there)
                                .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "svn-property-set".to_owned()).child(
                            Button::new("svn-property-set")
                                .small()
                                .label("Set Property")
                                .disabled(named.is_none())
                                .on_click(cx.listener(|this, _, _, cx| this.set(cx))),
                        ),
                    )
                    .child(
                        Button::new("svn-properties-close")
                            .small()
                            .primary()
                            .label("Close")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{ignore_literal, line_name};

    #[test]
    fn an_ignored_name_matches_only_itself() {
        assert_eq!(ignore_literal("report[1]*.log"), "report[[]1[]][*].log");
        assert_eq!(ignore_literal("plain.txt"), "plain.txt");
    }

    #[test]
    fn a_bare_name_is_a_branch() {
        assert_eq!(line_name(" feature ").as_deref(), Some("branches/feature"));
        assert_eq!(line_name("team/feature").as_deref(), Some("branches/team/feature"));
        assert_eq!(line_name("tags/v1.0").as_deref(), Some("tags/v1.0"));
        assert_eq!(line_name("tags/"), None);
        assert_eq!(line_name("two words"), None);
        assert_eq!(line_name(""), None);
    }
}
