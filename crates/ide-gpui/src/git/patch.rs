//! Patches (`ApplyPatch.tsx` and the patch actions of `vcs/actions.tsx`): Apply Patch from a file or the clipboard
//! with a preview of its files and the hunks that do not apply, Create Patch from Local Changes, and a shelf
//! exported as a patch or imported from one.

use super::Git;
use crate::prompt::{Choice, Level, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeError, IdeResult};
use ide_host::Host;
use ide_host::ops::vcs::commands::{self as vcs, PatchSource};
use ide_vcs::{ApplyOutcome, PatchDiffContent, PatchFile, PatchPathMapping, ShelvedChangeList};
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// A file name for a patch made of `text` (a commit summary, a shelf or changelist name).
pub fn patch_file_name(text: &str) -> String {
    let name: String = text
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .chars()
        .take(60)
        .collect();
    format!("{}.patch", if name.is_empty() { "changes" } else { &name })
}

/// The section of `patch` that changes `path` (its `diff --git` header and hunks).
pub fn patch_section(patch: &str, path: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff ") {
            let header = line.trim_end();
            inside = header.ends_with(&format!(" b/{path}")) || header.ends_with(&format!(" {path}"));
        }
        if inside {
            out.push_str(line);
        }
    }
    out
}

thread_local! {
    /// The file the user agreed to replace, for the next `save_patch` on it.
    static REPLACING: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

pub(super) type MakePatch = Rc<dyn Fn(&mut Git, Option<PathBuf>, &mut Context<Git>)>;

impl Git {
    /// Asks where a patch goes: the file (prefilled with `file`) or the clipboard; `make` writes it there.
    pub(super) fn ask_patch_target(
        &mut self,
        body: String,
        file: PathBuf,
        make: MakePatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (to_file, to_clip) = (cx.entity(), cx.entity());
        let make_clip = make.clone();
        let prompt = Prompt {
            title: "Create Patch".into(),
            body: format!("{body}\nSave to file:"),
            input: Some(file.to_string_lossy().into_owned()),
            choices: vec![
                Choice::new("Create", move |path, window, cx| {
                    let path = PathBuf::from(path.unwrap_or_default().trim());
                    to_file.update(cx, |g, cx| g.write_patch_unless_there(path, make, window, cx));
                })
                .primary(),
                Choice::new("Copy to Clipboard", move |_, _, cx| {
                    to_clip.update(cx, |g, cx| make_clip(g, None, cx));
                }),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    /// Runs `make` for `path`, after a question when a file is already there.
    fn write_patch_unless_there(
        &mut self,
        path: PathBuf,
        make: MakePatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !path.exists() {
            return make(self, Some(path), cx);
        }
        let git = cx.entity();
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let prompt = Prompt {
            title: format!("Replace {name}?"),
            body: format!("{} already exists; its contents are lost.", path.display()),
            input: None,
            choices: vec![
                Choice::new("Replace", move |_, _, cx| {
                    REPLACING.set(Some(path.clone()));
                    git.update(cx, |g, cx| make(g, Some(path), cx))
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.ask(prompt, window, cx);
    }

    /// The patch `make` builds, written to `file` or put on the clipboard.
    pub(super) fn save_patch<Fut>(
        &mut self,
        file: Option<PathBuf>,
        make: impl FnOnce(Arc<Host>, Arc<str>) -> Fut + Send + 'static,
        cx: &mut Context<Self>,
    ) where
        Fut: Future<Output = IdeResult<String>> + Send + 'static,
    {
        let replace = REPLACING.take().is_some_and(|p| file.as_ref() == Some(&p));
        if self.busy.is_some() || file.as_ref().is_some_and(|f| f.as_os_str().is_empty()) {
            return;
        }
        let target = file.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let patch = make(host.clone(), w.clone()).await?;
            if patch.is_empty() {
                return Err(IdeError::invalid("There are no changes to put in a patch"));
            }
            if let Some(path) = target {
                vcs::vcs_write_patch(&host, &w, path, patch.clone(), None, Some(!replace)).await?;
            }
            let after = crate::backend::effective_settings(&host, &w).vcs.confirmation.on_patch_created;
            Ok((patch, after))
        });
        self.exec("Creating the patch\u{2026}", task, cx, move |this, (patch, after), cx| match file {
            Some(path) => this.patch_saved(path, &after, cx),
            None => {
                cx.write_to_clipboard(ClipboardItem::new_string(patch));
                this.done("Patch copied to the clipboard".into(), cx);
            }
        });
    }

    /// The notice of a patch written to `path`; `after` is the setting that says whether to reveal it.
    fn patch_saved(&mut self, path: PathBuf, after: &str, cx: &mut Context<Self>) {
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let text = format!("Patch saved to {name}");
        match after {
            "ask" => {
                let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) else { return };
                let reveal = Rc::new(move |_: &mut Window, cx: &mut App| cx.reveal_path(&path));
                overlay.update(cx, |o, cx| o.notify_with(Level::Info, text, vec![("Finder", reveal)], cx));
            }
            "reveal" => {
                cx.reveal_path(&path);
                self.done(text, cx);
            }
            _ => self.done(text, cx),
        }
    }

    /// Create Patch from Local Changes: `files` (the checked or selected changes, else every change).
    pub fn ask_changes_patch(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let files = if files.is_empty() { self.changes.iter().map(|c| c.path.0.clone()).collect() } else { files };
        let Some(root) = self.key.clone() else { return };
        if files.is_empty() {
            return self.fail("There are no local changes to put in a patch".into(), cx);
        }
        let list = self.lists.lists.iter().find(|l| l.id == self.lists.active).map(|l| l.name.clone());
        let body = match files.as_slice() {
            [one] => one.strip_prefix(&root).unwrap_or(one).to_string_lossy().into_owned(),
            _ => format!("{} files", files.len()),
        };
        let file = root.join(patch_file_name(list.as_deref().unwrap_or_default()));
        let make: MakePatch = Rc::new(move |g, file, cx| g.create_changes_patch(files.clone(), file, cx));
        self.ask_patch_target(body, file, make, window, cx);
    }

    pub fn create_changes_patch(&mut self, files: Vec<PathBuf>, file: Option<PathBuf>, cx: &mut Context<Self>) {
        let paths = files.into_iter().map(Into::into).collect();
        self.save_patch(
            file,
            move |host, w| async move {
                vcs::vcs_create_patch(&host, &w, None, PatchSource::Changes { paths, reverse: false }, None).await
            },
            cx,
        );
    }

    /// Create Patch of a shelf (the shelf's patch, as IDEA exports it).
    pub(super) fn ask_export_shelf(&mut self, shelf: ShelvedChangeList, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.key.clone() else { return };
        let file = root.join(patch_file_name(&shelf.name));
        let id = shelf.id.clone();
        let make: MakePatch = Rc::new(move |g, file, cx| g.export_shelf(id.clone(), file, cx));
        self.ask_patch_target(shelf.name, file, make, window, cx);
    }

    pub fn export_shelf(&mut self, id: String, file: Option<PathBuf>, cx: &mut Context<Self>) {
        self.save_patch(file, move |host, w| async move { vcs::vcs_shelf_patch(&host, &w, id, None, None).await }, cx);
    }

    /// Import Patches: a patch file chosen on disk becomes a shelf named after the file.
    pub(super) fn choose_shelf_import(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |g, cx| g.import_shelf(path, cx)).ok();
            }
        })
        .detach();
    }

    pub fn import_shelf(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let name = path.file_stem().map_or_else(|| "Imported".to_owned(), |n| n.to_string_lossy().into_owned());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let patch = vcs::vcs_read_patch(&host, &w, path).await?;
            vcs::vcs_shelf_import(&host, &w, None, name, patch).await
        });
        self.exec("Importing the patch\u{2026}", task, cx, |this, (), cx| {
            this.done("Patch imported to the shelf".into(), cx)
        });
    }
}

/// A file of the patch that does not apply, with its hunks as the patch has them.
pub struct Failing {
    pub path: String,
    pub hunks: String,
}

pub struct ApplyPatchDialog {
    git: Entity<Git>,
    path: Entity<InputState>,
    /// The patch came from the clipboard (no file field).
    clipboard: bool,
    patch: Option<String>,
    files: Vec<PatchFile>,
    /// The folder the paths of the patch start from when it spans repositories.
    base: Option<PathBuf>,
    /// The mappings the preview found for files that moved; Apply carries them.
    mappings: Vec<PatchPathMapping>,
    /// Counts source changes; a read or preview of an older source is dropped.
    seq: u64,
    /// Files that do not apply as they are but merge three-way.
    merging: Vec<String>,
    failing: Vec<Failing>,
    loading: bool,
    applying: bool,
    error: Option<String>,
    _path: Subscription,
}

/// Apply Patch: from `text` (the clipboard), else from a file chosen in the dialog.
pub fn open_apply_patch(
    git: Entity<Git>,
    text: Option<String>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ApplyPatchDialog> {
    let clipboard = text.is_some();
    let dialog = cx.new(|cx| ApplyPatchDialog::new(git, clipboard, window, cx));
    if let Some(text) = text {
        dialog.update(cx, |d, cx| d.load_text(text, cx));
    }
    let body = dialog.clone();
    window.open_dialog(cx, move |d, _, _| {
        d.title(if clipboard { "Apply Patch from Clipboard" } else { "Apply Patch" }).w(px(640.)).child(body.clone())
    });
    if !clipboard {
        let focus = dialog.read(cx).path.clone();
        window.defer(cx, move |window, cx| focus.update(cx, |s, cx| s.focus(window, cx)));
    }
    dialog
}

impl ApplyPatchDialog {
    fn new(git: Entity<Git>, clipboard: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = cx.new(|cx| InputState::new(window, cx).placeholder("Path to a .patch or .diff file"));
        let sub = cx.subscribe(&path, |this, input, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => {
                let path = input.read(cx).value().trim().to_owned();
                this.load_file(PathBuf::from(path), cx);
            }
            InputEvent::Change => this.invalidate(cx),
            _ => {}
        });
        Self {
            git,
            path,
            clipboard,
            patch: None,
            files: Vec::new(),
            base: None,
            mappings: Vec::new(),
            seq: 0,
            merging: Vec::new(),
            failing: Vec::new(),
            loading: false,
            applying: false,
            error: None,
            _path: sub,
        }
    }

    pub fn loading(&self) -> bool {
        self.loading
    }

    pub fn applying(&self) -> bool {
        self.applying
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn files(&self) -> &[PatchFile] {
        &self.files
    }

    pub fn failing(&self) -> &[Failing] {
        &self.failing
    }

    /// How a file of the patch meets the working tree.
    pub fn state(&self, file: &PatchFile) -> &'static str {
        if file.applies {
            "Applies"
        } else if self.merging.contains(&file.path) {
            "Needs merge"
        } else {
            "Does not apply"
        }
    }

    /// The files Apply changes: those that apply or merge.
    fn applicable(&self) -> Vec<String> {
        self.files.iter().filter(|f| f.applies || self.merging.contains(&f.path)).map(|f| f.path.clone()).collect()
    }

    /// Sets the file field and previews that file.
    pub fn set_path(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.path.update(cx, |s, cx| s.set_value(path.to_owned(), window, cx));
        self.load_file(PathBuf::from(path), cx);
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update_in(cx, |this, window, cx| this.set_path(&path.to_string_lossy(), window, cx)).ok();
            }
        })
        .detach();
    }

    fn reset(&mut self, cx: &mut Context<Self>) {
        self.invalidate(cx);
        self.loading = true;
    }

    fn invalidate(&mut self, cx: &mut Context<Self>) {
        self.seq += 1;
        (self.patch, self.base, self.error) = (None, None, None);
        self.files.clear();
        self.mappings.clear();
        self.merging.clear();
        self.failing.clear();
        self.loading = false;
        cx.notify();
    }

    fn load_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if path.as_os_str().is_empty() || self.applying {
            return;
        }
        self.reset(cx);
        let seq = self.seq;
        let task = self
            .git
            .read(cx)
            .backend
            .call(cx, move |host, w| async move { vcs::vcs_read_patch(&host, &w, path).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                _ if this.seq != seq => {}
                Ok(text) => this.load_text(text, cx),
                Err(e) => this.failed(e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    fn failed(&mut self, message: String, cx: &mut Context<Self>) {
        self.loading = false;
        self.error = Some(message);
        cx.notify();
    }

    /// Previews `text`: its files, how each meets the working tree, and the hunks of those that do not apply.
    pub fn load_text(&mut self, text: String, cx: &mut Context<Self>) {
        self.reset(cx);
        if text.trim().is_empty() {
            return self.failed("The patch is empty".into(), cx);
        }
        let seq = self.seq;
        let patch = text.clone();
        let task = self.git.read(cx).backend.call_trusted(cx, move |host, w| async move {
            let preview = vcs::vcs_patch_preview(&host, &w, None, patch.clone(), None, None).await?;
            let base: Option<PathBuf> = preview.base.map(Into::into);
            let mappings = preview.automatic_mappings;
            let (mut merging, mut failing) = (Vec::new(), Vec::new());
            for file in preview.files.iter().filter(|f| !f.applies) {
                let diff = vcs::vcs_patch_file_diff(
                    &host,
                    &w,
                    None,
                    base.clone(),
                    patch.clone(),
                    file.path.clone(),
                    (!mappings.is_empty()).then(|| mappings.clone()),
                )
                .await
                .map(|d| d.content);
                match diff {
                    Ok(PatchDiffContent::Conflict { .. }) => merging.push(file.path.clone()),
                    Ok(PatchDiffContent::Raw { patch, .. }) => {
                        failing.push(Failing { path: file.path.clone(), hunks: patch })
                    }
                    _ => failing.push(Failing { path: file.path.clone(), hunks: patch_section(&patch, &file.path) }),
                }
            }
            Ok((preview.files, base, mappings, merging, failing))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                _ if this.seq != seq => {}
                Ok((files, base, mappings, merging, failing)) => {
                    this.loading = false;
                    if files.is_empty() {
                        return this.failed("No file changes found in the patch".into(), cx);
                    }
                    (this.patch, this.files, this.base, this.mappings) = (Some(text), files, base, mappings);
                    (this.merging, this.failing) = (merging, failing);
                    cx.notify();
                }
                Err(e) => this.failed(e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Applies the files that apply or merge; files with conflicts are left for the Commit window to resolve.
    pub fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.applicable();
        let Some(patch) = self.patch.clone().filter(|_| !paths.is_empty() && !self.applying && !self.loading) else {
            return;
        };
        let partial = paths.len() < self.files.len();
        let base = self.base.clone();
        let mappings = self.mappings.clone();
        self.applying = true;
        self.error = None;
        cx.notify();
        let task = self.git.read(cx).backend.call_trusted(cx, move |host, w| async move {
            let project = |out: vcs::ProjectPatchOutcome| match out.failures.into_iter().next() {
                Some(failure) => Err(failure.error),
                None => Ok(out.outcome),
            };
            if !mappings.is_empty() {
                return project(
                    vcs::vcs_apply_mapped_patch(&host, &w, None, base, patch, Some(paths), mappings).await?,
                );
            }
            match base {
                Some(base) => project(vcs::vcs_apply_project_patch(&host, &w, base, patch, Some(paths)).await?),
                None => vcs::vcs_apply_patch(&host, &w, None, patch, partial.then_some(paths)).await,
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.applying = false;
                match result {
                    Ok(outcome) => {
                        window.close_dialog(cx);
                        this.git.update(cx, |g, cx| applied(g, outcome, cx));
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn applied(git: &mut Git, outcome: ApplyOutcome, cx: &mut Context<Git>) {
    if outcome.conflicts.is_empty() {
        git.done("Patch applied".into(), cx);
    } else {
        git.fail(
            format!(
                "Patch applied with conflicts in {}: resolve them in the Commit window",
                outcome.conflicts.join(", ")
            ),
            cx,
        );
    }
    git.refresh(cx);
}

fn split(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (name, dir),
        None => (path, ""),
    }
}

impl Render for ApplyPatchDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let busy = self.loading || self.applying;
        let applicable = self.applicable().len();
        let row = || div().flex().flex_row().items_center().gap_2();
        let source = if self.clipboard {
            row().text_color(p.fg_secondary).child("The patch on the clipboard").into_any_element()
        } else {
            row()
                .child(div().flex_none().text_color(p.fg_secondary).child("Patch file:"))
                .child(div().flex_1().child(Input::new(&self.path).small().disabled(self.applying)))
                .child(
                    Button::new("patch-browse")
                        .small()
                        .label("Browse\u{2026}")
                        .disabled(self.applying)
                        .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                )
                .into_any_element()
        };
        let files = div().id("patch-files").max_h(px(220.)).overflow_y_scroll().children(
            self.files.iter().enumerate().map(|(i, f)| {
                let (name, dir) = split(&f.path);
                let state = self.state(f);
                let color = match state {
                    "Applies" => p.fg_muted,
                    "Needs merge" => p.warning,
                    _ => p.danger,
                };
                row()
                    .id(("patch-file", i))
                    .debug_selector(move || format!("patch-file-{i}"))
                    .h(px(22.))
                    .px_2()
                    .child(crate::icons::file_icon(name, metrics::ICON, cx))
                    .child(div().flex_none().child(name.to_owned()))
                    .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(dir.to_owned()))
                    .when(!f.binary, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_color(p.fg_muted)
                                .child(format!("+{} \u{2212}{}", f.added, f.removed)),
                        )
                    })
                    .child(div().flex_none().w(px(110.)).text_color(color).child(state))
            }),
        );
        let hunks = (!self.failing.is_empty()).then(|| {
            div().flex().flex_col().gap_1().child(div().text_color(p.danger).child("Hunks that do not apply:")).child(
                div()
                    .id("patch-failing")
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .p_2()
                    .rounded(metrics::control_radius())
                    .bg(p.island)
                    .border_1()
                    .border_color(p.border)
                    .font_family(theme::CODE_FONT)
                    .text_size(metrics::fs_small())
                    .children(self.failing.iter().map(|f| {
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_color(p.fg_strong).child(f.path.clone()))
                            .children(f.hunks.lines().map(|l| div().whitespace_nowrap().child(l.to_owned())))
                    })),
            )
        });
        let status = if self.loading {
            Some((p.fg_muted, "Reading the patch\u{2026}".to_owned()))
        } else if self.applying {
            Some((p.fg_muted, "Applying\u{2026}".to_owned()))
        } else if let Some(e) = &self.error {
            Some((p.danger, e.clone()))
        } else if !self.files.is_empty() && applicable == 0 {
            Some((p.danger, "The patch does not apply: nothing will be changed".to_owned()))
        } else if applicable < self.files.len() {
            Some((p.fg_muted, format!("{} of {} files will be applied", applicable, self.files.len())))
        } else {
            None
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(source)
            .child(files)
            .children(hunks)
            .child(
                div()
                    .min_h(px(20.))
                    .text_size(metrics::fs_small())
                    .children(status.map(|(color, text)| div().text_color(color).child(text))),
            )
            .child(
                row()
                    .justify_end()
                    .child(
                        Button::new("patch-cancel")
                            .small()
                            .label("Cancel")
                            .disabled(self.applying)
                            .on_click(cx.listener(|_, _, window, cx| window.close_dialog(cx))),
                    )
                    .child(
                        Button::new("patch-apply")
                            .small()
                            .primary()
                            .label("Apply")
                            .disabled(busy || applicable == 0)
                            .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{patch_file_name, patch_section, split};

    #[test]
    fn names_and_paths() {
        assert_eq!(patch_file_name("Fix: the bug!"), "Fix__the_bug.patch");
        assert_eq!(patch_file_name("  "), "changes.patch");
        assert_eq!(split("src/a/b.rs"), ("b.rs", "src/a"));
        assert_eq!(split("b.rs"), ("b.rs", ""));
        let patch = "diff --git a/x b/x\n-1\n+2\ndiff --git a/y b/y\n-3\n+4\n";
        assert_eq!(patch_section(patch, "y"), "diff --git a/y b/y\n-3\n+4\n");
    }
}
