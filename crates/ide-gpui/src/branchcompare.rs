//! Compare with Branch or Revision: the files under the selected paths that differ between a revision and the
//! working tree, the selected file's diff below them, and Get, which gives the selected files the content they
//! have in the revision.

use crate::backend::Backend;
use crate::difftab::{ChainFile, DiffTab, WORKING_TREE};
use crate::git::Git;
use crate::locale;
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::base::actions::Confirm;
use gpui_kit::base::input::{MoveDown, MoveUp};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeResult, RequestId};
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::{ChangeKind, CompareResult, WorkingTreeChange};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// A file that differs, with its repository and the commit it was compared with there.
#[derive(Clone, Debug)]
pub struct Row {
    pub root: PathBuf,
    pub revision: String,
    pub change: WorkingTreeChange,
}

impl Row {
    pub fn path(&self) -> PathBuf {
        self.root.join(&self.change.path)
    }

    fn old(&self) -> Option<PathBuf> {
        self.change.old_path.as_ref().map(|p| self.root.join(p))
    }
}

/// What Get does to the working tree for one repository and revision.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Take {
    pub revision: String,
    pub restored: Vec<PathBuf>,
    pub removed: Vec<PathBuf>,
}

/// The files Get writes and removes: one the revision lacks is removed, a renamed one goes back to its old name.
/// With several files selected the untracked ones are left alone, for the question names no file then.
pub fn takes(rows: &[&Row]) -> Vec<Take> {
    let mut out: Vec<Take> = Vec::new();
    for row in rows.iter().filter(|r| rows.len() == 1 || r.change.kind != ChangeKind::Untracked) {
        let at = out.iter().position(|t| t.revision == row.revision).unwrap_or_else(|| {
            out.push(Take { revision: row.revision.clone(), ..Take::default() });
            out.len() - 1
        });
        match (row.change.kind, row.old()) {
            (ChangeKind::Added | ChangeKind::Untracked, _) => out[at].removed.push(row.path()),
            (_, Some(old)) => {
                out[at].restored.push(old);
                out[at].removed.push(row.path());
            }
            _ => out[at].restored.push(row.path()),
        }
    }
    out
}

/// The rows of `result`, and what kept a repository from being compared.
fn read_result(result: CompareResult) -> (Vec<Row>, Option<String>) {
    let (mut rows, mut errors) = (Vec::new(), Vec::new());
    let missing = !result.repositories.is_empty() && result.repositories.iter().all(|r| r.missing_revision);
    for repo in result.repositories {
        if let Some(error) = repo.error.filter(|_| missing || !repo.missing_revision) {
            errors.push(if repo.missing_revision { locale::text("No such branch or revision").into() } else { error });
        }
        let revision = repo.revision.unwrap_or_default();
        rows.extend(repo.files.into_iter().map(|change| Row {
            root: repo.root.0.clone(),
            revision: revision.clone(),
            change,
        }));
    }
    errors.dedup();
    (rows, (!errors.is_empty()).then(|| errors.join("; ")))
}

pub struct BranchCompareDialog {
    backend: Backend,
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    paths: Vec<PathBuf>,
    revision: Entity<InputState>,
    /// Branches, then tags, of the repository of the first path.
    refs: Vec<SharedString>,
    choice: usize,
    /// The revision that was compared; none while one is being chosen.
    compared: Option<String>,
    rows: Vec<Row>,
    selected: BTreeSet<usize>,
    lead: usize,
    loading: bool,
    error: Option<String>,
    diff: Option<Entity<DiffTab>>,
    focus: FocusHandle,
    task: Option<Task<()>>,
    _refs: Task<()>,
    _typed: Subscription,
}

/// Opens Compare with Branch or Revision for the files and folders `paths`.
pub fn open_branch_compare(
    backend: Backend,
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    paths: Vec<PathBuf>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<BranchCompareDialog> {
    let dialog = cx.new(|cx| BranchCompareDialog::new(backend, git, workspace, paths, window, cx));
    let body = dialog.clone();
    window.open_dialog(cx, move |d, _, _| {
        // Enter picks the revision; it does not close the dialog.
        d.title("Compare with Branch or Revision").w(px(880.)).on_ok(|_, _, _| false).child(body.clone())
    });
    let focus = dialog.read(cx).revision.focus_handle(cx);
    window.defer(cx, move |window, cx| window.focus(&focus, cx));
    dialog
}

impl BranchCompareDialog {
    fn new(
        backend: Backend,
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let revision =
            cx.new(|cx| InputState::new(window, cx).placeholder(locale::text("Branch, tag or commit").to_string()));
        let typed = cx.subscribe_in(&revision, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::Change => {
                (this.compared, this.choice, this.error) = (None, 0, None);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => this.choose(window, cx),
            _ => {}
        });
        let asked = paths.clone();
        let refs = backend.call(cx, move |host, w| async move {
            let repo = vcs::vcs_compare_scope(&host, &w, asked).await?.repositories.into_iter().next().map(|r| r.0);
            let mut names: Vec<SharedString> = vcs::vcs_branches(&host, &w, repo.clone())
                .await?
                .into_iter()
                .map(|b| SharedString::from(b.name))
                .collect();
            names.extend(vcs::vcs_tags(&host, &w, repo).await?.into_iter().map(SharedString::from));
            Ok(names)
        });
        let refs = cx.spawn(async move |this, cx| {
            let result = refs.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(names) => this.refs = names,
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        });
        Self {
            backend,
            git,
            workspace,
            paths,
            revision,
            refs: Vec::new(),
            choice: 0,
            compared: None,
            rows: Vec::new(),
            selected: BTreeSet::new(),
            lead: 0,
            loading: false,
            error: None,
            diff: None,
            focus: cx.focus_handle(),
            task: None,
            _refs: refs,
            _typed: typed,
        }
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn is_busy(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn diff(&self) -> Option<&Entity<DiffTab>> {
        self.diff.as_ref()
    }

    pub fn compared(&self) -> Option<&str> {
        self.compared.as_deref()
    }

    /// The branches and tags the typed text matches.
    pub fn choices(&self, cx: &App) -> Vec<SharedString> {
        let typed = self.revision.read(cx).value().trim().to_lowercase();
        self.refs.iter().filter(|r| r.to_lowercase().contains(&typed)).cloned().collect()
    }

    /// Enter in the revision field: the branch or tag highlighted in the list, else the text as a revision.
    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.compared.is_some() {
            return window.focus(&self.focus, cx);
        }
        let typed = self.revision.read(cx).value().trim().to_owned();
        let choices = self.choices(cx);
        let name = match choices.iter().any(|c| *c == typed) {
            true => typed,
            false => choices.get(self.choice).map_or(typed, |c| c.to_string()),
        };
        self.compare(name, window, cx);
    }

    /// Compares the paths with `revision` and lists what differs.
    pub fn compare(&mut self, revision: String, window: &mut Window, cx: &mut Context<Self>) {
        if revision.is_empty() {
            return;
        }
        // Setting the value raises no Change event, so the list stays on the comparison.
        self.revision.update(cx, |i, cx| i.set_value(revision.clone(), window, cx));
        self.compared = Some(revision);
        (self.rows, self.selected, self.diff) = (Vec::new(), BTreeSet::new(), None);
        self.load(cx);
        window.focus(&self.focus, cx);
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        let Some(revision) = self.compared.clone() else { return };
        let paths = self.paths.clone();
        (self.loading, self.error) = (true, None);
        let task = self.backend.call(cx, move |host, w| async move {
            vcs::vcs_compare_paths(&host, &w, paths, revision, None, RequestId::next()).await
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.loaded(result, cx)).ok();
        }));
        cx.notify();
    }

    fn loaded(&mut self, result: IdeResult<CompareResult>, cx: &mut Context<Self>) {
        self.loading = false;
        (self.selected, self.lead) = (BTreeSet::new(), 0);
        match result {
            Ok(result) => (self.rows, self.error) = read_result(result),
            Err(e) => (self.rows, self.error) = (Vec::new(), Some(e.message)),
        }
        match self.rows.len() {
            0 => self.diff = None,
            _ => self.select(0, cx),
        }
        cx.notify();
    }

    /// Selects row `i` alone and shows its diff.
    pub fn select(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.rows.len() {
            (self.selected, self.lead) = (BTreeSet::from([i]), i);
            self.show(i, cx);
        }
    }

    pub fn click(&mut self, i: usize, modifiers: Modifiers, cx: &mut Context<Self>) {
        if modifiers.shift {
            self.selected = (self.lead.min(i)..=self.lead.max(i)).collect();
        } else if modifiers.secondary(cx) {
            if !self.selected.remove(&i) {
                self.selected.insert(i);
            }
            self.lead = i;
        } else {
            return self.select(i, cx);
        }
        cx.notify();
    }

    fn show(&mut self, i: usize, cx: &mut Context<Self>) {
        let revision = self.rows[i].revision.clone();
        // The diff steps through the files of one revision; another repository has its own commit.
        let same = |r: &&Row| r.root == self.rows[i].root;
        let chain: Vec<ChainFile> =
            self.rows.iter().filter(same).map(|r| ChainFile { path: r.path(), old: r.old() }).collect();
        let at = self.rows[..i].iter().filter(same).count();
        let (git, ws) = (self.git.clone(), self.workspace.clone());
        self.diff = Some(cx.new(|cx| DiffTab::between(git, ws, chain, at, revision, WORKING_TREE.to_owned(), cx)));
        cx.notify();
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let last = self.rows.len().saturating_sub(1);
        self.select(if down { (self.lead + 1).min(last) } else { self.lead.saturating_sub(1) }, cx);
    }

    fn step_choice(&mut self, down: bool, cx: &mut Context<Self>) {
        let last = self.choices(cx).len().saturating_sub(1);
        self.choice = if down { (self.choice + 1).min(last) } else { self.choice.saturating_sub(1) };
        cx.notify();
    }

    fn taken(&self) -> Vec<Take> {
        takes(&self.selected.iter().filter_map(|i| self.rows.get(*i)).collect::<Vec<_>>())
    }

    pub fn can_get(&self) -> bool {
        !self.loading && !self.taken().is_empty()
    }

    /// Get: asks, for the local changes of the selected files are replaced.
    pub fn ask_get(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_get() {
            return;
        }
        let takes = self.taken();
        let several = self.selected.len() > 1;
        let n = self
            .selected
            .iter()
            .filter(|i| self.rows.get(**i).is_some_and(|r| !several || r.change.kind != ChangeKind::Untracked))
            .count();
        let body = match self.selected.first().and_then(|i| self.rows.get(*i)).filter(|_| n == 1 && !several) {
            Some(row) => locale::message(
                "Replace {name} with its content from the revision? Local changes to it are lost.",
                "name",
                &row.change.path,
            ),
            None => locale::message(
                "Replace {n} files with their content from the revision? Local changes to them are lost.",
                "n",
                &n.to_string(),
            ),
        };
        let dialog = cx.entity();
        let prompt = Prompt {
            title: locale::text("Get from Revision").to_string(),
            body,
            input: None,
            choices: vec![
                Choice::new("Get", move |_, _, cx| dialog.update(cx, |d, cx| d.get(takes, cx))).danger(),
                Choice::cancel(),
            ],
        };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    fn get(&mut self, takes: Vec<Take>, cx: &mut Context<Self>) {
        self.loading = true;
        let dialog = cx.weak_entity();
        self.git.update(cx, |g, cx| {
            g.get_from_revision(
                takes,
                move |error, cx| {
                    dialog
                        .update(cx, |d, cx| {
                            d.load(cx);
                            // Said until the next comparison, which `load` has just started.
                            d.error = error;
                        })
                        .ok();
                },
                cx,
            )
        });
        cx.notify();
    }

    fn key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match e.keystroke.key.as_str() {
            "up" => self.step(false, cx),
            "down" => self.step(true, cx),
            "a" if e.keystroke.modifiers.secondary(cx) => {
                self.selected = (0..self.rows.len()).collect();
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn status(&self, p: theme::Palette) -> Option<(Hsla, String)> {
        if self.loading {
            return Some((p.fg_muted, locale::text("Comparing\u{2026}").to_string()));
        }
        if let Some(e) = &self.error {
            return Some((p.danger, e.clone()));
        }
        let revision = self.compared.as_deref()?;
        Some((
            p.fg_muted,
            match self.rows.len() {
                0 => locale::message("No changes against {revision}", "revision", revision),
                n => locale::messages(
                    "{n} files differ from {revision}",
                    &[("n", &n.to_string()), ("revision", revision)],
                ),
            },
        ))
    }

    fn choice_row(&self, i: usize, name: SharedString, p: theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        let picked = name.to_string();
        div()
            .id(("branchcompare-ref", i))
            .debug_selector(move || format!("branchcompare-ref-{i}"))
            .h(px(22.))
            .px_2()
            .flex()
            .items_center()
            .cursor_pointer()
            .when(i == self.choice, |d| d.bg(p.selected))
            .when(i != self.choice, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().min_w_0().truncate().child(name))
            .on_click(cx.listener(move |this, _, window, cx| this.compare(picked.clone(), window, cx)))
            .into_any_element()
    }

    fn row(&self, i: usize, p: theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.rows[i];
        let color = match row.change.kind {
            ChangeKind::Added => p.vcs_added,
            ChangeKind::Untracked => p.vcs_untracked,
            ChangeKind::Deleted => p.vcs_deleted,
            _ => p.vcs_modified,
        };
        let (dir, name) = row.change.path.rsplit_once('/').unwrap_or(("", &row.change.path));
        let on = self.selected.contains(&i);
        div()
            .id(("branchcompare-row", i))
            .debug_selector(move || format!("branchcompare-row-{i}"))
            .h(px(22.))
            .px_2()
            .flex()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .when(on, |d| d.bg(p.selected))
            .when(!on, |d| d.hover(|d| d.bg(p.hover)))
            .child(crate::icons::file_icon(name, metrics::ICON, cx))
            .child(div().flex_none().text_color(color).child(name.to_owned()))
            .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(match &row.change.old_path {
                Some(old) => format!("{dir}  \u{2190} {old}"),
                None => dir.to_owned(),
            }))
            .child(
                div()
                    .flex_none()
                    .text_color(p.fg_muted)
                    .child(format!("+{} \u{2212}{}", row.change.added, row.change.removed)),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.click(i, e.modifiers(), cx);
            }))
            .into_any_element()
    }
}

impl Render for BranchCompareDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let choosing = self.compared.is_none();
        let choices = if choosing { self.choices(cx) } else { Vec::new() };
        let count = if choosing { choices.len() } else { self.rows.len() };
        let list = uniform_list(
            "branchcompare-rows",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|i| match choices.get(i) {
                        Some(name) => this.choice_row(i, name.clone(), p, cx),
                        None => this.row(i, p, cx),
                    })
                    .collect()
            }),
        )
        .h(px(220.));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .debug_selector(|| "branchcompare-revision".to_owned())
                    .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step_choice(false, cx)))
                    .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step_choice(true, cx)))
                    .child(Input::new(&self.revision).small()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "branchcompare-get".to_owned()).child(
                            Button::new("branchcompare-get")
                                .small()
                                .label("Get")
                                .tooltip("Replace the selected files with their content from the revision")
                                .disabled(!self.can_get())
                                .on_click(cx.listener(|this, _, window, cx| this.ask_get(window, cx))),
                        ),
                    )
                    .child(
                        Button::new("branchcompare-refresh")
                            .small()
                            .label("Refresh")
                            .disabled(choosing || self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                    )
                    .children(self.status(p).map(|(color, text)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(color)
                            .debug_selector(|| "branchcompare-status".to_owned())
                            .child(text)
                    })),
            )
            .child(
                div()
                    .track_focus(&self.focus)
                    .key_context("BranchCompare")
                    .on_key_down(cx.listener(Self::key))
                    .on_action(cx.listener(|_, _: &Confirm, _, _| {}))
                    .rounded(metrics::control_radius())
                    .border_1()
                    .border_color(p.border)
                    .child(list),
            )
            .child(
                div()
                    .h(px(320.))
                    .flex()
                    .flex_col()
                    .rounded(metrics::control_radius())
                    .border_1()
                    .border_color(p.border)
                    .overflow_hidden()
                    .map(|d| match &self.diff {
                        Some(diff) => d.child(diff.clone()),
                        None => d.items_center().justify_center().text_color(p.fg_muted).child(if choosing {
                            "Choose a branch or type a revision to compare with"
                        } else {
                            "Select a file to see its diff"
                        }),
                    }),
            )
            .child(
                div().flex().justify_end().child(
                    Button::new("branchcompare-close")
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
    use super::{Row, Take, takes};
    use ide_vcs::{ChangeKind, WorkingTreeChange};
    use std::path::{Path, PathBuf};

    fn row(path: &str, kind: ChangeKind, old: Option<&str>) -> Row {
        let change = WorkingTreeChange { path: path.into(), kind, old_path: old.map(Into::into), added: 0, removed: 0 };
        Row { root: "/r".into(), revision: "c1".into(), change }
    }

    #[test]
    fn get_restores_removes_and_moves_back() {
        let at = |p: &str| -> PathBuf { Path::new("/r").join(p) };
        let rows = [
            row("m.txt", ChangeKind::Modified, None),
            row("gone.txt", ChangeKind::Deleted, None),
            row("new.txt", ChangeKind::Added, None),
            row("to.txt", ChangeKind::Renamed, Some("from.txt")),
            row("mine.txt", ChangeKind::Untracked, None),
        ];
        let want = Take {
            revision: "c1".into(),
            restored: vec![at("m.txt"), at("gone.txt"), at("from.txt")],
            removed: vec![at("new.txt"), at("to.txt")],
        };
        assert_eq!(takes(&rows.iter().collect::<Vec<_>>()), [want], "an untracked file among others stays");
        let alone = Take { revision: "c1".into(), restored: Vec::new(), removed: vec![at("mine.txt")] };
        assert_eq!(takes(&[&rows[4]]), [alone], "named in the question, it is removed");
    }
}
