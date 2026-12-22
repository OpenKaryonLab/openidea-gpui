//! Compare Directories (`DirectoryCompare.tsx`): the files that differ between two folders and the ones only one
//! of them has, as a tree; the selected file's diff below it, and Copy to Left / Copy to Right to make a side
//! match the other.

use crate::backend::Backend;
use crate::difftab::DiffTab;
use crate::git::Git;
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::base::actions::Confirm;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeResult, RequestId};
use ide_host::ops::Channel;
use ide_host::ops::fs as fs_ops;
use ide_vfs::{
    DirectoryCompareEntry, DirectoryCompareMode, DirectoryCompareProgress, DirectoryCompareStatus as Status,
    DirectorySyncAction, DirectorySyncOperation, DirectorySyncProgress, EntryKind,
};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// A line of the tree: an entry that differs, or a folder on the way to one.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Relative to both folders, `/`-separated.
    pub path: String,
    pub depth: usize,
    pub dir: bool,
    pub status: Status,
}

impl Row {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
}

pub fn status_label(status: Status) -> &'static str {
    match status {
        Status::Different => "Different",
        Status::LeftOnly => "Only on the left",
        Status::RightOnly => "Only on the right",
        Status::Equal => "",
    }
}

/// The entries that are not equal, each under the folders that lead to it, in tree order.
pub fn tree_rows(entries: &[DirectoryCompareEntry]) -> Vec<Row> {
    let mut shown: HashSet<&str> = HashSet::new();
    for e in entries.iter().filter(|e| e.status != Status::Equal) {
        let mut at = e.path.as_str();
        shown.insert(at);
        while let Some((parent, _)) = at.rsplit_once('/') {
            shown.insert(parent);
            at = parent;
        }
    }
    let mut rows: Vec<Row> = entries
        .iter()
        .filter(|e| shown.contains(e.path.as_str()))
        .map(|e| Row {
            path: e.path.clone(),
            depth: e.path.matches('/').count(),
            dir: e.left_kind.or(e.right_kind) == Some(EntryKind::Dir),
            status: e.status,
        })
        .collect();
    rows.sort_by(|a, b| a.path.split('/').cmp(b.path.split('/')));
    rows
}

/// Whether `path` is inside the folder `dir`, both relative.
fn below(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'))
}

/// The entry `rel` of one side: a file in a folder, or in an archive.
fn entry_path(root: &Path, rel: &str) -> PathBuf {
    if ide_vfs::is_archive_file(root) && root.is_file() {
        return ide_vfs::archive_entry_path(root, rel);
    }
    match ide_vfs::split_archive_path(root) {
        Some((archive, dir)) => ide_vfs::archive_entry_path(&archive, format!("{dir}/{rel}").trim_start_matches('/')),
        None => root.join(rel),
    }
}

/// How many entries differ, and how many each side has alone.
fn summary(rows: &[Row]) -> String {
    let count = |s: Status| rows.iter().filter(|r| !r.dir && r.status == s).count();
    let (different, left, right) = (count(Status::Different), count(Status::LeftOnly), count(Status::RightOnly));
    if different + left + right == 0 {
        return "The folders have the same files".into();
    }
    format!("{different} different \u{b7} {left} only on the left \u{b7} {right} only on the right")
}

pub struct DirCompareDialog {
    backend: Backend,
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    pub left: PathBuf,
    pub right: PathBuf,
    rows: Vec<Row>,
    /// The row the keys move from; `marked` holds every selected row, this one included.
    selected: Option<usize>,
    marked: BTreeSet<usize>,
    loading: bool,
    syncing: bool,
    error: Option<String>,
    diff: Option<Entity<DiffTab>>,
    /// The row the diff shows.
    diffed: Option<String>,
    focus: FocusHandle,
    task: Option<Task<()>>,
}

/// Opens Compare Directories for `left` and `right`.
pub fn open_dir_compare(
    backend: Backend,
    git: Entity<Git>,
    workspace: WeakEntity<Workspace>,
    left: PathBuf,
    right: PathBuf,
    window: &mut Window,
    cx: &mut App,
) -> Entity<DirCompareDialog> {
    let dialog = cx.new(|cx| {
        let mut d = DirCompareDialog {
            backend,
            git,
            workspace,
            left,
            right,
            rows: Vec::new(),
            selected: None,
            marked: BTreeSet::new(),
            loading: false,
            syncing: false,
            error: None,
            diff: None,
            diffed: None,
            focus: cx.focus_handle(),
            task: None,
        };
        d.load(cx);
        d
    });
    let body = dialog.clone();
    window.open_dialog(cx, move |d, _, _| d.title("Compare Directories").w(px(880.)).child(body.clone()));
    let focus = dialog.read(cx).focus.clone();
    window.defer(cx, move |window, cx| window.focus(&focus, cx));
    dialog
}

impl DirCompareDialog {
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn selected(&self) -> Option<usize> {
        self.selected
    }

    pub fn is_busy(&self) -> bool {
        self.loading || self.syncing
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn diff(&self) -> Option<&Entity<DiffTab>> {
        self.diff.as_ref()
    }

    /// Compares the folders again, keeping the selected row when it is still there.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        let (left, right) = (self.left.clone(), self.right.clone());
        self.loading = true;
        let request = RequestId::next();
        let task = self.backend.call(cx, move |host, w| async move {
            let progress = Channel::new(|_: DirectoryCompareProgress| {});
            fs_ops::fs_compare_directories(&host, &w, left, right, DirectoryCompareMode::Content, request, progress)
                .await
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.loaded(result, cx)).ok();
        }));
        cx.notify();
    }

    fn loaded(&mut self, result: IdeResult<Vec<DirectoryCompareEntry>>, cx: &mut Context<Self>) {
        self.loading = false;
        match result {
            Ok(entries) => {
                let was = self.selected.and_then(|i| self.rows.get(i)).map(|r| r.path.clone());
                self.rows = tree_rows(&entries);
                self.selected = was.and_then(|p| self.rows.iter().position(|r| r.path == p));
                self.marked = self.selected.into_iter().collect();
                self.error = None;
                if self.diffed.as_ref().is_some_and(|d| !self.rows.iter().any(|r| r.path == *d)) {
                    (self.diff, self.diffed) = (None, None);
                }
            }
            Err(e) => self.error = Some(e.message),
        }
        cx.notify();
    }

    pub fn select(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.rows.len() {
            (self.selected, self.marked) = (Some(i), BTreeSet::from([i]));
            cx.notify();
        }
    }

    /// A click on row `i`: Shift selects up to it, Ctrl or Cmd adds or removes it.
    pub fn click(&mut self, i: usize, modifiers: Modifiers, cx: &mut Context<Self>) {
        let from = self.selected.unwrap_or(i);
        if modifiers.shift {
            self.marked = (from.min(i)..=from.max(i)).collect();
        } else if modifiers.secondary(cx) {
            if !self.marked.remove(&i) {
                self.marked.insert(i);
            }
            self.selected = Some(i);
        } else {
            return self.select(i, cx);
        }
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let last = self.rows.len().saturating_sub(1) as isize;
        let at = self.selected.map_or(0, |i| (i as isize + by).clamp(0, last));
        self.select(at as usize, cx);
    }

    /// Shows the diff of row `i` below the tree; a file one side lacks diffs against nothing.
    pub fn open_diff(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(i).filter(|r| !r.dir).cloned() else { return };
        (self.selected, self.marked) = (Some(i), BTreeSet::from([i]));
        let (left, right) = (entry_path(&self.left, &row.path), entry_path(&self.right, &row.path));
        let (read_left, read_right) = (row.status != Status::RightOnly, row.status != Status::LeftOnly);
        let task = self.backend.call(cx, move |_, _| async move {
            let read = |path: PathBuf| async move {
                ide_host::ops::blocking(move || Ok(ide_vfs::load_text(&path)?.text)).await
            };
            let old = if read_left { read(left).await? } else { String::new() };
            let new = if read_right { read(right).await? } else { String::new() };
            Ok((old, new))
        });
        let path = entry_path(if read_right { &self.right } else { &self.left }, &row.path);
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(sides) => {
                        let (git, ws) = (this.git.clone(), this.workspace.clone());
                        this.diff = Some(cx.new(|cx| DiffTab::two_files(git, ws, path, sides, cx)));
                        this.diffed = Some(row.path);
                        this.error = None;
                    }
                    Err(e) => this.error = Some(format!("Cannot show the diff: {}", e.message)),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// What Copy to Right (`true`) or to the left does with the selected rows: a folder one side lacks goes over
    /// whole, so what is selected inside it is not named again.
    fn copied(&self, to_right: bool) -> Vec<Row> {
        let mut out: Vec<Row> = Vec::new();
        for row in self.marked.iter().filter_map(|i| self.rows.get(*i)) {
            let fits = match row.status {
                Status::Different => !row.dir,
                Status::LeftOnly => to_right,
                Status::RightOnly => !to_right,
                Status::Equal => false,
            };
            if fits && !out.iter().any(|r| r.dir && below(&row.path, &r.path)) {
                out.push(row.clone());
            }
        }
        out
    }

    /// The selected entries that only one side has: what Delete removes.
    fn deleted(&self) -> Vec<Row> {
        let mut out: Vec<Row> = Vec::new();
        for row in self.marked.iter().filter_map(|i| self.rows.get(*i)) {
            let alone = matches!(row.status, Status::LeftOnly | Status::RightOnly);
            if alone && !out.iter().any(|r| r.dir && below(&row.path, &r.path)) {
                out.push(row.clone());
            }
        }
        out
    }

    /// Neither side is an archive, which is read-only.
    fn writable(&self) -> bool {
        ![&self.left, &self.right].into_iter().any(|p| ide_vfs::is_archive_file(p) || ide_vfs::is_archive_path(p))
    }

    /// Whether a selected row can be copied to the right (`true`) or to the left.
    pub fn can_copy(&self, to_right: bool) -> bool {
        !self.is_busy() && self.writable() && !self.copied(to_right).is_empty()
    }

    pub fn can_delete(&self) -> bool {
        !self.is_busy() && self.writable() && !self.deleted().is_empty()
    }

    fn ask(&self, title: String, body: String, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = Prompt { title, body, input: None, choices: vec![choice.danger(), Choice::cancel()] };
        if let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
    }

    /// Copy to Right / Left: asks first when it replaces an entry of the other side.
    pub fn ask_copy(&mut self, to_right: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_copy(to_right) {
            return;
        }
        let replaced: Vec<Row> = self.copied(to_right).into_iter().filter(|r| r.status == Status::Different).collect();
        let (title, body) = match replaced.as_slice() {
            [] => return self.copy(to_right, cx),
            [row] => (
                crate::locale::messages(
                    if to_right { "Replace {name} on the right?" } else { "Replace {name} on the left?" },
                    &[("name", row.name())],
                ),
                crate::locale::messages(
                    if to_right {
                        "{path} on the right is replaced by the one on the left; this cannot be undone."
                    } else {
                        "{path} on the left is replaced by the one on the right; this cannot be undone."
                    },
                    &[("path", &row.path)],
                ),
            ),
            rows => {
                let n = rows.len().to_string();
                (
                    crate::locale::message(
                        if to_right { "Replace {n} files on the right?" } else { "Replace {n} files on the left?" },
                        "n",
                        &n,
                    ),
                    crate::locale::text("They are replaced by the ones on the other side; this cannot be undone.")
                        .to_string(),
                )
            }
        };
        let dialog = cx.entity();
        let choice = Choice::new("Replace", move |_, _, cx| dialog.update(cx, |d, cx| d.copy(to_right, cx)));
        self.ask(title, body, choice, window, cx);
    }

    /// Copies the selected entries over to the other side, replacing what is there, then compares again.
    pub fn copy(&mut self, to_right: bool, cx: &mut Context<Self>) {
        if !self.can_copy(to_right) {
            return;
        }
        let action = if to_right { DirectorySyncAction::CopyToRight } else { DirectorySyncAction::CopyToLeft };
        let ops = self
            .copied(to_right)
            .into_iter()
            .map(|r| DirectorySyncOperation { path: r.path, action, overwrite: true })
            .collect();
        self.synchronize(ops, cx);
    }

    /// Delete: asks, then moves the selected entries that only one side has to the Trash.
    pub fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_delete() {
            return;
        }
        let rows = self.deleted();
        let title = match rows.as_slice() {
            [row] => crate::locale::message("Delete {name}?", "name", row.name()),
            rows => crate::locale::message("Delete {name}?", "name", &{
                crate::locale::message("{n} files", "n", &rows.len().to_string())
            }),
        };
        let body = rows.iter().take(10).map(|r| r.path.as_str()).collect::<Vec<_>>().join("\n");
        let dialog = cx.entity();
        let choice = Choice::new("Delete", move |_, _, cx| dialog.update(cx, |d, cx| d.delete(cx)));
        self.ask(title, body, choice, window, cx);
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        if !self.can_delete() {
            return;
        }
        let ops = self
            .deleted()
            .into_iter()
            .map(|r| {
                let left = r.status == Status::LeftOnly;
                let action = if left { DirectorySyncAction::DeleteLeft } else { DirectorySyncAction::DeleteRight };
                DirectorySyncOperation { path: r.path, action, overwrite: false }
            })
            .collect();
        self.synchronize(ops, cx);
    }

    fn synchronize(&mut self, ops: Vec<DirectorySyncOperation>, cx: &mut Context<Self>) {
        let changed: Vec<String> = ops.iter().map(|o| o.path.clone()).collect();
        let (left, right) = (self.left.clone(), self.right.clone());
        self.syncing = true;
        let task = self.backend.call(cx, move |host, w| async move {
            let progress = Channel::new(|_: DirectorySyncProgress| {});
            fs_ops::fs_synchronize_directories(&host, &w, left, right, ops, RequestId::next(), progress).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.syncing = false;
                match result {
                    Ok(failures) if failures.is_empty() => this.error = None,
                    Ok(failures) => {
                        this.error = Some(failures.into_iter().map(|f| f.message).collect::<Vec<_>>().join("; "))
                    }
                    Err(e) => this.error = Some(e.message),
                }
                if this.diffed.as_ref().is_some_and(|d| changed.iter().any(|c| c == d || below(d, c))) {
                    (this.diff, this.diffed) = (None, None);
                }
                this.load(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Swap Sides: the left folder on the right, and the other way round.
    pub fn swap(&mut self, cx: &mut Context<Self>) {
        if self.is_busy() {
            return;
        }
        std::mem::swap(&mut self.left, &mut self.right);
        (self.diff, self.diffed) = (None, None);
        self.load(cx);
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match e.keystroke.key.as_str() {
            "up" => self.step(-1, cx),
            "down" => self.step(1, cx),
            "delete" | "backspace" => self.ask_delete(window, cx),
            "a" if e.keystroke.modifiers.secondary(cx) => {
                self.marked = (0..self.rows.len()).collect();
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn side(&self, path: &Path, label: &'static str, p: theme::Palette) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .gap_1()
            .child(div().flex_none().text_color(p.fg_muted).child(label))
            .child(div().min_w_0().truncate().child(path.display().to_string()))
    }
}

impl Render for DirCompareDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let rows = self.rows.clone();
        let count = rows.len();
        let list = uniform_list(
            "dircompare-rows",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range.map(|i| this.row(i, &rows[i], this.marked.contains(&i), p, cx)).collect()
            }),
        )
        .h(px(220.));
        let status = if self.loading {
            Some((p.fg_muted, "Comparing\u{2026}".to_owned()))
        } else if self.syncing {
            Some((p.fg_muted, "Copying\u{2026}".to_owned()))
        } else if let Some(e) = &self.error {
            Some((p.danger, e.clone()))
        } else {
            Some((p.fg_muted, summary(&self.rows)))
        };
        let (to_left, to_right) = (self.can_copy(false), self.can_copy(true));
        div()
            .track_focus(&self.focus)
            .key_context("DirCompare")
            .on_key_down(cx.listener(Self::key))
            // Enter is the dialog's Confirm: here it shows the selected file's diff.
            .on_action(cx.listener(|this, _: &Confirm, _, cx| {
                if let Some(i) = this.selected {
                    this.open_diff(i, cx);
                }
            }))
            .flex()
            .flex_col()
            .gap_2()
            .text_size(metrics::fs_ui())
            .child(div().flex().flex_row().gap_4().child(self.side(&self.left, "Left:", p)).child(self.side(
                &self.right,
                "Right:",
                p,
            )))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "dircompare-refresh".to_owned()).child(
                            Button::new("dircompare-refresh")
                                .small()
                                .label("Refresh")
                                .disabled(self.is_busy())
                                .on_click(cx.listener(|this, _, _, cx| this.load(cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "dircompare-to-right".to_owned()).child(
                            Button::new("dircompare-to-right")
                                .small()
                                .label("Copy to Right")
                                .disabled(!to_right)
                                .on_click(cx.listener(|this, _, window, cx| this.ask_copy(true, window, cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "dircompare-to-left".to_owned()).child(
                            Button::new("dircompare-to-left")
                                .small()
                                .label("Copy to Left")
                                .disabled(!to_left)
                                .on_click(cx.listener(|this, _, window, cx| this.ask_copy(false, window, cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "dircompare-delete".to_owned()).child(
                            Button::new("dircompare-delete")
                                .small()
                                .label("Delete")
                                .tooltip("Delete the selected entries that only one side has")
                                .disabled(!self.can_delete())
                                .on_click(cx.listener(|this, _, window, cx| this.ask_delete(window, cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "dircompare-swap".to_owned()).child(
                            Button::new("dircompare-swap")
                                .small()
                                .label("Swap Sides")
                                .disabled(self.is_busy())
                                .on_click(cx.listener(|this, _, _, cx| this.swap(cx))),
                        ),
                    )
                    .children(status.map(|(color, text)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(color)
                            .debug_selector(|| "dircompare-status".to_owned())
                            .child(text)
                    })),
            )
            .child(
                div()
                    .rounded(metrics::control_radius())
                    .border_1()
                    .border_color(p.border)
                    .debug_selector(|| "dircompare-tree".to_owned())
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
                    .debug_selector(|| "dircompare-diff".to_owned())
                    .map(|d| match &self.diff {
                        Some(diff) => d.child(diff.clone()),
                        None => d
                            .items_center()
                            .justify_center()
                            .text_color(p.fg_muted)
                            .child("Double-click a file or press Enter to see its diff"),
                    }),
            )
            .child(
                div().flex().flex_row().justify_end().child(
                    Button::new("dircompare-close")
                        .small()
                        .primary()
                        .label("Close")
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                ),
            )
    }
}

impl DirCompareDialog {
    fn row(&self, i: usize, row: &Row, on: bool, p: theme::Palette, cx: &mut Context<Self>) -> AnyElement {
        let color = match row.status {
            Status::Different => p.vcs_modified,
            Status::LeftOnly => p.vcs_deleted,
            Status::RightOnly => p.vcs_added,
            Status::Equal => p.fg,
        };
        let icon = if row.dir {
            crate::icons::icon("folder", metrics::ICON, cx).into_any_element()
        } else {
            crate::icons::file_icon(row.name(), metrics::ICON, cx).into_any_element()
        };
        div()
            .id(("dircompare-row", i))
            .debug_selector(move || format!("dircompare-row-{i}"))
            .h(px(22.))
            .pl(px(8. + 16. * row.depth as f32))
            .pr_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .cursor_pointer()
            .when(on, |d| d.bg(p.selected))
            .when(!on, |d| d.hover(|d| d.bg(p.hover)))
            .child(icon)
            .child(div().flex_1().min_w_0().truncate().text_color(color).child(row.name().to_owned()))
            .child(div().flex_none().text_color(p.fg_muted).child(status_label(row.status)))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                if e.click_count() >= 2 {
                    this.open_diff(i, cx);
                } else {
                    this.click(i, e.modifiers(), cx);
                }
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Status, tree_rows};
    use ide_vfs::{DirectoryCompareEntry, EntryKind};

    fn entry(path: &str, status: Status, dir: bool) -> DirectoryCompareEntry {
        let kind = Some(if dir { EntryKind::Dir } else { EntryKind::File });
        DirectoryCompareEntry {
            path: path.into(),
            status,
            left_kind: (status != Status::RightOnly).then_some(kind).flatten(),
            right_kind: (status != Status::LeftOnly).then_some(kind).flatten(),
            left_link: None,
            right_link: None,
            left_size: None,
            right_size: None,
            left_modified: None,
            right_modified: None,
        }
    }

    #[test]
    fn the_tree_keeps_what_differs_and_the_folders_above_it() {
        let entries = vec![
            entry("a.txt", Status::Equal, false),
            entry("src", Status::Equal, true),
            entry("src/main.rs", Status::Different, false),
            entry("src/same.rs", Status::Equal, false),
            entry("src.txt", Status::RightOnly, false),
            entry("docs", Status::LeftOnly, true),
            entry("docs/x.md", Status::LeftOnly, false),
        ];
        let rows: Vec<(String, usize, bool)> =
            tree_rows(&entries).into_iter().map(|r| (r.path, r.depth, r.dir)).collect();
        let want = [
            ("docs", 0, true),
            ("docs/x.md", 1, false),
            ("src", 0, true),
            ("src/main.rs", 1, false),
            ("src.txt", 0, false),
        ];
        let want: Vec<(String, usize, bool)> = want.iter().map(|(p, d, k)| (p.to_string(), *d, *k)).collect();
        assert_eq!(rows, want);
    }
}
