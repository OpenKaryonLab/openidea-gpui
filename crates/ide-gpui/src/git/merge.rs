//! The merge conflict resolver: the conflicted files, accepting a whole side, and the three pane view
//! (your version, the editable result, their version) as `MergeEditor.tsx`. Applying writes the result and
//! marks the file resolved.

use super::{Git, RepoState};
use crate::decor::BraceMarks;
use crate::indent::Indent;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{
    Editor, EditorState, GutterColumn, InputEditsEvent, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle,
};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops::doc;
use ide_host::ops::lsp::lsp_format_text;
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::{ChangeKind, ConflictSide, MergeVersions};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub from: usize,
    pub to: usize,
    pub ours: String,
    pub base: Option<String>,
    pub theirs: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Ours,
    Theirs,
    Both,
    Base,
}

fn marker(line: &str, m: &str) -> bool {
    line.starts_with(m) && matches!(line.as_bytes().get(7), None | Some(b' ' | b'\r' | b'\n'))
}

/// The well-formed conflict blocks of `text` (`conflicts.ts` `parseConflicts`).
pub fn parse(text: &str) -> Vec<Block> {
    let mut lines: Vec<(usize, &str)> = Vec::new();
    let mut at = 0;
    for l in text.split_inclusive('\n') {
        lines.push((at, l));
        at += l.len();
    }
    let slice = |a: usize, b: usize| -> String {
        if a >= b { String::new() } else { lines[a..b].iter().map(|l| l.1).collect() }
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        if !marker(lines[i].1, "<<<<<<<") {
            i += 1;
            continue;
        }
        let (mut base, mut sep, mut end) = (None, None, None);
        for (j, &(_, t)) in lines.iter().enumerate().skip(i + 1) {
            if marker(t, "<<<<<<<") {
                break;
            }
            if sep.is_none() && base.is_none() && marker(t, "|||||||") {
                base = Some(j);
            } else if sep.is_none() && marker(t, "=======") {
                sep = Some(j);
            } else if sep.is_some() && marker(t, ">>>>>>>") {
                end = Some(j);
                break;
            }
        }
        let (Some(sep), Some(end)) = (sep, end) else {
            i += 1;
            continue;
        };
        out.push(Block {
            from: lines[i].0,
            to: lines[end].0 + lines[end].1.len(),
            ours: slice(i + 1, base.unwrap_or(sep)),
            base: base.map(|b| slice(b + 1, sep)),
            theirs: slice(sep + 1, end),
        });
        i = end + 1;
    }
    out
}

/// What replaces `block`; the blocks come from `MergeVersions::merged`, whose sides are already the user's.
pub fn resolution(block: &Block, how: How) -> String {
    let (yours, theirs) = (&block.ours, &block.theirs);
    match how {
        How::Ours => yours.clone(),
        How::Theirs => theirs.clone(),
        How::Base => block.base.clone().unwrap_or_default(),
        How::Both if !yours.is_empty() && !yours.ends_with('\n') => format!("{yours}\n{theirs}"),
        How::Both => format!("{yours}{theirs}"),
    }
}

pub fn resolve_block(text: &str, block: &Block, how: How) -> String {
    format!("{}{}{}", &text[..block.from], resolution(block, how), &text[block.to..])
}

pub fn resolve_all(text: &str, how: How) -> String {
    let mut out = String::new();
    let mut at = 0;
    for b in parse(text) {
        out.push_str(&text[at..b.from]);
        out.push_str(&resolution(&b, how));
        at = b.to;
    }
    out + &text[at..]
}

struct Loaded {
    path: PathBuf,
    versions: MergeVersions,
    yours: Entity<EditorState>,
    result: Entity<EditorState>,
    theirs: Entity<EditorState>,
    start: String,
    tint: RangeDecorationCollection,
    tinted: Vec<Range<usize>>,
    java: bool,
    indent: Indent,
    /// Of your version, the result and their version.
    braces: [BraceMarks; 3],
    _edits: Subscription,
    _carets: [Subscription; 3],
}

const RESOLVE_IMPORTS: &str = "merge-resolve-imports";

pub struct ConflictsDialog {
    git: Entity<Git>,
    open: bool,
    selected: Option<PathBuf>,
    loaded: Option<Loaded>,
    error: Option<String>,
    generation: u64,
    focus: FocusHandle,
    task: Option<Task<()>>,
    kept: HashMap<PathBuf, String>,
    /// Resolve Conflicts in Import Statements: conflicts of Java imports alone resolve when a file opens.
    resolve_imports: bool,
    /// What Reformat Code said last.
    notice: Option<String>,
    /// The name and command of the plugin that resolves the selected file, when Settings chooses one.
    plugin: Option<(String, crate::plugins::ui::RunCommand)>,
    /// The file a plugin marked resolved; the dialog comes back for the rest once the status says so.
    resolved: Option<PathBuf>,
}

/// The language of the file, which the kit takes from its extension.
fn language_of(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default()
}

fn editor(
    text: &str,
    lang: &str,
    readonly: bool,
    window: &mut Window,
    cx: &mut Context<ConflictsDialog>,
) -> Entity<EditorState> {
    cx.new(|cx| {
        let mut state = EditorState::new(window, cx)
            .language(lang.to_owned())
            .line_number(true)
            .gutter_order([GutterColumn::LineNumbers])
            .searchable(false)
            .default_value(text.to_owned());
        if readonly {
            state.set_readonly(true, cx);
        }
        state
    })
}

impl ConflictsDialog {
    pub fn new(git: Entity<Git>, cx: &mut Context<Self>) -> Self {
        cx.observe(&git, |_, _, cx| cx.notify()).detach();
        let data = git.read(cx).backend().dirs.data.clone();
        let resolve_imports = crate::session::ui_load(&data, RESOLVE_IMPORTS).unwrap_or(false);
        Self {
            git,
            open: false,
            selected: None,
            loaded: None,
            error: None,
            generation: 0,
            focus: cx.focus_handle(),
            task: None,
            kept: HashMap::new(),
            resolve_imports,
            notice: None,
            plugin: None,
            resolved: None,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn selected(&self) -> Option<&PathBuf> {
        self.selected.as_ref()
    }

    pub fn result(&self) -> Option<&Entity<EditorState>> {
        self.loaded.as_ref().map(|l| &l.result)
    }

    /// The ranges of the result that hold a conflict, tinted the way the web marks a conflict block.
    pub fn tinted(&self) -> &[Range<usize>] {
        self.loaded.as_ref().map_or(&[], |l| &l.tinted)
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn conflicted(git: &Git) -> Vec<(PathBuf, String)> {
        git.changes
            .iter()
            .filter(|c| c.staged == Some(ChangeKind::Conflicted) || c.unstaged == Some(ChangeKind::Conflicted))
            .map(|c| (c.path.0.clone(), c.rel_path.clone()))
            .collect()
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = true;
        self.error = None;
        window.focus(&self.focus, cx);
        let first = Self::conflicted(self.git.read(cx)).into_iter().next().map(|f| f.0);
        match first {
            Some(path) => self.select(path, window, cx),
            None => cx.notify(),
        }
    }

    /// Remembers an edited result until it is applied, so leaving the file or the window loses nothing.
    fn keep(&mut self, cx: &App) {
        if let Some(l) = &self.loaded {
            let text = l.result.read(cx).value().to_string();
            if text != l.start {
                self.kept.insert(l.path.clone(), text);
            }
        }
    }

    /// The file is about to be resolved on disk: its edited text must not come back for a later conflict.
    fn settle(&mut self, path: &PathBuf, text: &str) {
        self.kept.remove(path);
        if let Some(l) = self.loaded.as_mut().filter(|l| &l.path == path) {
            l.start = text.to_owned();
        }
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.keep(cx);
        self.open = false;
        self.loaded = None;
        self.selected = None;
        self.generation += 1;
        cx.notify();
    }

    pub fn select(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.keep(cx);
        self.selected = Some(path.clone());
        self.loaded = None;
        self.error = None;
        self.notice = None;
        self.generation += 1;
        self.plugin = crate::plugins::merge::editor_of(&path, self.git.read(cx).backend(), cx);
        if self.plugin.is_some() {
            self.task = None;
            return cx.notify();
        }
        let generation = self.generation;
        let task = self.git.read(cx).backend.call_trusted(cx, {
            let path = path.clone();
            move |host, w| async move {
                let versions = vcs::vcs_conflict_versions(&host, &w, path.clone()).await?;
                let own = match doc::doc_open(&host, &w, path).await {
                    Ok(info) => {
                        doc::doc_close(&host, &w, info.id).await.ok();
                        Some((info.text, info.language, info.editorconfig))
                    }
                    Err(_) => None,
                };
                Ok((versions, own))
            }
        });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok((versions, own)) => {
                        let (own, language, editorconfig) = match own {
                            Some((text, language, editorconfig)) => (Some(text), Some(language), editorconfig),
                            None => (None, None, None),
                        };
                        let indent = {
                            let backend = this.git.read(cx).backend();
                            let settings = ide_host::ops::project::settings_get(&backend.host, &backend.window);
                            let language = language.as_ref().map_or("plaintext", |l| l.as_str());
                            let known = crate::indent::convention(&backend.host, language);
                            crate::indent::effective(&settings, language, known, editorconfig.as_ref(), None)
                        };
                        let java = path.extension().is_some_and(|e| e == "java");
                        let own = own.filter(|t| versions.merged.is_some() && parse(t).is_empty());
                        let start = match (&this.kept.get(&path), own, &versions.merged) {
                            (Some(kept), ..) => (*kept).clone(),
                            (None, Some(own), _) => own,
                            (None, None, Some(m)) => m.clone(),
                            (None, None, None) => {
                                versions.ours.clone().or_else(|| versions.theirs.clone()).unwrap_or_default()
                            }
                        };
                        let start = match java && this.resolve_imports {
                            true => super::javaimports::resolve(&start).unwrap_or(start),
                            false => start,
                        };
                        let lang = language_of(&path);
                        let yours = editor(versions.ours.as_deref().unwrap_or(""), &lang, true, window, cx);
                        let theirs = editor(versions.theirs.as_deref().unwrap_or(""), &lang, true, window, cx);
                        let result = editor(&start, &lang, false, window, cx);
                        let tint = result.update(cx, |r, cx| r.create_range_decorations_collection(Vec::new(), cx));
                        let edits = cx.subscribe(&result, |this, _, _: &InputEditsEvent, cx| {
                            if let Some(l) = &mut this.loaded {
                                l.braces[1].reset();
                            }
                            cx.notify();
                        });
                        let panes = [&yours, &result, &theirs];
                        let braces = panes.map(|s| s.update(cx, BraceMarks::new));
                        let carets = [0, 1, 2].map(|i| {
                            cx.observe(panes[i], move |this, state, cx| {
                                if let Some(l) = &mut this.loaded {
                                    l.braces[i].follow(&state, cx);
                                }
                            })
                        });
                        this.loaded = Some(Loaded {
                            path,
                            versions,
                            yours,
                            result,
                            theirs,
                            start,
                            tint,
                            tinted: Vec::new(),
                            java,
                            indent,
                            braces,
                            _edits: edits,
                            _carets: carets,
                        });
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Has the chosen plugin resolve the selected file, in a view of its own.
    pub fn merge_in_plugin(&mut self, cx: &mut Context<Self>) {
        let Some((_, run)) = self.plugin.take() else { return };
        let workspace = self.git.read(cx).workspace.clone();
        self.close(cx);
        cx.defer(move |cx| {
            workspace.update(cx, |w, cx| w.run_plugin(run, cx)).ok();
        });
    }

    /// A plugin's merge editor marked `path` resolved: as after Apply, the files that are left come up.
    pub fn resolved_by_plugin(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.kept.remove(&path);
        self.resolved = Some(path);
        self.git.update(cx, |g, cx| g.refresh(cx));
        cx.notify();
    }

    fn show_rest(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = &self.resolved else { return };
        let left = Self::conflicted(self.git.read(cx));
        if left.iter().any(|f| &f.0 == path) {
            return;
        }
        self.resolved = None;
        if !self.open && !left.is_empty() {
            self.show(window, cx);
        }
    }

    fn text(&self, cx: &App) -> String {
        self.loaded.as_ref().map_or_else(String::new, |l| l.result.read(cx).value().to_string())
    }

    /// Resolves one block (`Some`) or every block of the result the way `how` says.
    pub fn resolve(&mut self, block: Option<usize>, how: How, window: &mut Window, cx: &mut Context<Self>) {
        self.notice = None;
        let Some(loaded) = &self.loaded else { return };
        let text = self.text(cx);
        let next = match block {
            Some(i) => match parse(&text).get(i) {
                Some(b) => resolve_block(&text, b, how),
                None => return,
            },
            None => resolve_all(&text, how),
        };
        loaded.result.update(cx, |r, cx| r.set_value(next, window, cx));
        cx.notify();
    }

    pub fn resolves_imports(&self) -> bool {
        self.resolve_imports
    }

    /// Resolve Conflicts in Import Statements, remembered for the next files; on, the shown one follows at once.
    pub fn set_resolve_imports(&mut self, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.resolve_imports = on;
        crate::session::ui_store(&self.git.read(cx).backend().dirs.data, RESOLVE_IMPORTS, &on);
        let next = on.then(|| super::javaimports::resolve(&self.text(cx))).flatten();
        if let (Some(next), Some(l)) = (next, self.loaded.as_ref().filter(|l| l.java)) {
            l.result.update(cx, |r, cx| r.set_value(next, window, cx));
        }
        cx.notify();
    }

    /// The braces marked in your version, the result and their version.
    pub fn brace_ranges(&self, cx: &App) -> [Vec<Range<usize>>; 3] {
        self.loaded.as_ref().map(|l| l.braces.each_ref().map(|b| b.ranges(cx))).unwrap_or_default()
    }

    /// Reformat Code: the result as the file it will be written to, or only its selected lines.
    pub fn format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(l) = &self.loaded else { return };
        let text = self.text(cx);
        if !parse(&text).is_empty() {
            self.notice = Some(crate::locale::text("Resolve the conflicts to reformat the result.").to_string());
            return cx.notify();
        }
        let (path, result, generation) = (l.path.clone(), l.result.clone(), self.generation);
        let options = ide_lsp::types::FormatOptions {
            tab_size: if l.indent.insert_spaces { l.indent.width() } else { l.indent.tab_size } as u32,
            insert_spaces: l.indent.insert_spaces,
            on_save: false,
            tool: None,
        };
        let sent = text.clone();
        let task = self
            .git
            .read(cx)
            .backend
            .call_trusted(cx, move |host, w| async move { lsp_format_text(&host, &w, path, sent, options).await });
        self.task = Some(cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation || this.text(cx) != text {
                    return;
                }
                let message = match found {
                    Ok(mut edits) => {
                        result.update(cx, |state, cx| {
                            let selected = state.selected_range();
                            let at = |pos| crate::lsp::offset_of(state.text(), pos);
                            if !selected.is_empty() {
                                edits
                                    .retain(|e| at(e.range.start) >= selected.start && at(e.range.end) <= selected.end);
                            }
                            crate::editor::apply_text_edits(state, &edits, &[], window, cx);
                        });
                        crate::editor::formatted_message(crate::editor::formatted_lines(&edits))
                    }
                    Err(e) => e.message,
                };
                this.notice = Some(message);
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Writes the result, then marks the file resolved.
    pub fn apply(&mut self, cx: &mut Context<Self>) {
        let Some(loaded) = &self.loaded else { return };
        let text = self.text(cx);
        if !parse(&text).is_empty() {
            self.error = Some("Unresolved conflicts are left in the result.".into());
            return cx.notify();
        }
        let path = loaded.path.clone();
        self.settle(&path, &text);
        self.git.update(cx, |g, cx| g.apply_merge(path, text, cx));
    }

    pub fn accept(&mut self, side: ConflictSide, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else { return };
        let text = self.text(cx);
        self.settle(&path, &text);
        self.git.update(cx, |g, cx| g.accept_side(vec![path], side, cx));
    }

    /// Follows the model: when the shown file is no longer conflicted the next one loads.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let files = Self::conflicted(self.git.read(cx));
        let still = self.selected.as_ref().is_some_and(|s| files.iter().any(|f| &f.0 == s));
        if still || self.git.read(cx).busy.is_some() {
            return;
        }
        match files.first() {
            Some((path, _)) => self.select(path.clone(), window, cx),
            None => {
                self.selected = None;
                self.loaded = None;
                self.kept.clear();
            }
        }
    }

    fn pane(&self, id: &'static str, title: String, state: &Entity<EditorState>, readonly: bool, cx: &App) -> Div {
        let p = *theme::palette(cx);
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(p.border)
            .child(
                div()
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .text_color(p.fg_muted)
                    .text_size(metrics::fs_small())
                    .child(title),
            )
            .child(
                div().id(id).flex_1().min_h_0().child(
                    Editor::new(state)
                        .readonly(readonly)
                        .h(relative(1.))
                        .bordered(false)
                        .text_size(crate::viewopts::code_size())
                        .line_height(crate::viewopts::code_line_height()),
                ),
            )
    }
}

impl Render for ConflictsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.show_rest(window, cx);
        if !self.open || self.git.read(cx).repo != RepoState::Repo {
            return div().into_any_element();
        }
        self.follow(window, cx);
        let p = *theme::palette(cx);
        let files = Self::conflicted(self.git.read(cx));
        let busy = self.git.read(cx).busy.is_some();
        let rows: Vec<AnyElement> = files
            .iter()
            .enumerate()
            .map(|(i, (path, rel))| {
                let on = self.selected.as_ref() == Some(path);
                let path = path.clone();
                div()
                    .id(("conflict-file", i))
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .items_center()
                    .truncate()
                    .cursor_pointer()
                    .when(on, |d| d.bg(p.selected))
                    .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                    .text_color(p.vcs_conflict)
                    .child(rel.clone())
                    .on_click(cx.listener(move |this, _, window, cx| this.select(path.clone(), window, cx)))
                    .into_any_element()
            })
            .collect();
        let summary = match files.len() {
            0 => crate::locale::text("All conflicts resolved").to_string(),
            1 => crate::locale::text("1 file with conflicts").to_string(),
            n => crate::locale::message("{n} files with conflicts", "n", &n.to_string()),
        };
        let text = self.text(cx);
        let blocks = parse(&text);
        let ranges: Vec<_> = blocks.iter().map(|b| b.from..b.to).collect();
        if let Some(l) = self.loaded.as_mut().filter(|l| l.tinted != ranges) {
            let color = p.vcs_conflict.opacity(0.2);
            let marks = ranges
                .iter()
                .map(|r| RangeDecoration::new(r.clone()).with_style(RangeDecorationStyle::Fill).with_color(color))
                .collect();
            l.tint.set(marks, cx);
            l.tinted = ranges;
        }
        let right = match &self.loaded {
            Some(l) if l.versions.binary => {
                div().p_3().child(crate::locale::text("Binary file: accept one side as a whole."))
            }
            Some(l) => {
                let sides = &l.versions.sides;
                let version = |source: &str, branch: &Option<String>| match branch {
                    Some(b) => crate::locale::message(&format!("{source} ({{branch}})"), "branch", b),
                    None => crate::locale::text(source).to_string(),
                };
                let yours = version("Your version", &sides.branch);
                let theirs = version("Their version", &sides.other_branch);
                let strip: Vec<AnyElement> = blocks
                    .iter()
                    .enumerate()
                    .map(|(i, _)| {
                        let button = |id: &'static str, label: &'static str, how: How, cx: &mut Context<Self>| {
                            Button::new((id, i)).ghost().small().label(crate::locale::text(label)).on_click(
                                cx.listener(move |this, _, window, cx| this.resolve(Some(i), how, window, cx)),
                            )
                        };
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child(div().text_color(p.fg_muted).child(crate::locale::message(
                                "Conflict {number}",
                                "number",
                                &(i + 1).to_string(),
                            )))
                            .child(button("conflict-yours", "Yours", How::Ours, cx))
                            .child(button("conflict-theirs", "Theirs", How::Theirs, cx))
                            .child(button("conflict-both", "Both", How::Both, cx))
                            .children(blocks[i].base.is_some().then(|| button("conflict-base", "Base", How::Base, cx)))
                            .into_any_element()
                    })
                    .collect();
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_3()
                            .px_2()
                            .py_1()
                            .border_b_1()
                            .border_color(p.border)
                            .children(strip)
                            .when(blocks.is_empty(), |d| {
                                d.child(
                                    div()
                                        .text_color(p.success)
                                        .child(crate::locale::text("All changes have been processed.")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_row()
                            .child(self.pane("conflict-yours-pane", yours, &l.yours, true, cx))
                            .child(self.pane(
                                "conflict-result-pane",
                                crate::locale::text("Result").to_string(),
                                &l.result,
                                false,
                                cx,
                            ))
                            .child(self.pane("conflict-theirs-pane", theirs, &l.theirs, true, cx)),
                    )
            }
            None if let Some((name, _)) = &self.plugin => div()
                .p_3()
                .flex()
                .flex_col()
                .items_start()
                .gap_2()
                .child(crate::locale::message("{name} resolves the conflicts of this file.", "name", name))
                .child(
                    div().debug_selector(|| "conflict-plugin".to_owned()).child(
                        Button::new("conflict-plugin")
                            .label(crate::locale::text("Merge\u{2026}"))
                            .on_click(cx.listener(|this, _, _, cx| this.merge_in_plugin(cx))),
                    ),
                ),
            None => div().p_3().text_color(p.fg_muted).child(
                self.error.as_deref().map(|e| crate::locale::text(e).to_string()).unwrap_or_else(|| {
                    if files.is_empty() {
                        crate::locale::text("No conflicts").to_string()
                    } else {
                        crate::locale::text("Loading\u{2026}").to_string()
                    }
                }),
            ),
        };
        let can_apply = self.loaded.as_ref().is_some_and(|l| !l.versions.binary) && blocks.is_empty() && !busy;
        let whole = |id: &'static str, label: &'static str, side: ConflictSide, cx: &mut Context<Self>| {
            Button::new(id)
                .label(crate::locale::text(label))
                .disabled(busy || self.selected.is_none())
                .on_click(cx.listener(move |this, _, _, cx| this.accept(side, cx)))
        };
        div()
            .id("conflicts-scrim")
            .absolute()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(p.scrim)
            .track_focus(&self.focus)
            .occlude()
            .on_action(cx.listener(|this, _: &crate::lsp::FormatDocument, window, cx| this.format(window, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| match event.keystroke.key.as_str() {
                "escape" => this.close(cx),
                "enter" if this.plugin.is_some() => this.merge_in_plugin(cx),
                _ => {}
            }))
            .child(
                div()
                    .debug_selector(|| "conflicts-dialog".to_owned())
                    .w(relative(0.9))
                    .h(relative(0.85))
                    .flex()
                    .flex_col()
                    .rounded(metrics::DIALOG_RADIUS)
                    .border_1()
                    .border_color(p.border_popup)
                    .bg(p.dialog)
                    .text_color(p.fg)
                    .shadow_lg()
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .h(px(40.))
                            .border_b_1()
                            .border_color(p.border)
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_strong)
                                    .child(crate::locale::text("Conflicts")),
                            )
                            .child(div().flex_1().text_color(p.fg_muted).child(summary))
                            .children(
                                self.error
                                    .clone()
                                    .filter(|_| self.loaded.is_some())
                                    .map(|e| div().text_color(p.danger).child(crate::locale::text(&e))),
                            )
                            .children(
                                self.notice
                                    .clone()
                                    .map(|n| div().text_color(p.fg_muted).child(crate::locale::text(&n))),
                            )
                            .when(self.loaded.as_ref().is_some_and(|l| l.java), |d| {
                                d.child(
                                    div().debug_selector(|| "conflict-imports".to_owned()).child(
                                        Checkbox::new("conflict-imports")
                                            .label(crate::locale::text("Resolve Conflicts in Import Statements"))
                                            .checked(self.resolve_imports)
                                            .on_click(cx.listener(|this, on: &bool, window, cx| {
                                                this.set_resolve_imports(*on, window, cx)
                                            })),
                                    ),
                                )
                            })
                            .child(whole("conflict-accept-yours", "Accept Yours", ConflictSide::Ours, cx))
                            .child(whole("conflict-accept-theirs", "Accept Theirs", ConflictSide::Theirs, cx))
                            .child(
                                Button::new("conflict-apply")
                                    .primary()
                                    .label(crate::locale::text("Apply"))
                                    .disabled(!can_apply)
                                    .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                            )
                            .child(
                                Button::new("conflict-close")
                                    .label(crate::locale::text("Close"))
                                    .on_click(cx.listener(|this, _, _, cx| this.close(cx))),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_row()
                            .child(
                                div()
                                    .id("conflict-files")
                                    .w(px(240.))
                                    .flex_none()
                                    .h_full()
                                    .overflow_y_scroll()
                                    .border_r_1()
                                    .border_color(p.border)
                                    .children(rows),
                            )
                            .child(right),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{How, language_of, parse, resolve_all, resolve_block};

    const TEXT: &str = "top\n<<<<<<< ours\nmine\n||||||| base\norig\n=======\ntheirs\n>>>>>>> other\nmiddle\n<<<<<<< ours\na\n=======\nb\n>>>>>>> other\nend\n";

    #[test]
    fn blocks_are_found_with_their_base() {
        let blocks = parse(TEXT);
        assert_eq!(blocks.len(), 2);
        assert_eq!(
            (blocks[0].ours.as_str(), blocks[0].base.as_deref(), blocks[0].theirs.as_str()),
            ("mine\n", Some("orig\n"), "theirs\n")
        );
        assert_eq!(blocks[1].base, None);
    }

    #[test]
    fn the_language_comes_from_the_extension() {
        assert_eq!(language_of(std::path::Path::new("src/main.rs")), "rs");
        assert_eq!(language_of(std::path::Path::new("Makefile")), "");
    }

    #[test]
    fn a_block_or_all_resolve_to_a_side_and_a_rebase_swaps_them() {
        let blocks = parse(TEXT);
        assert_eq!(
            resolve_block(TEXT, &blocks[0], How::Theirs),
            TEXT.replacen(&TEXT[blocks[0].from..blocks[0].to], "theirs\n", 1)
        );
        assert_eq!(resolve_all(TEXT, How::Ours), "top\nmine\nmiddle\na\nend\n");
        assert_eq!(resolve_all(TEXT, How::Both), "top\nmine\ntheirs\nmiddle\na\nb\nend\n");
        assert_eq!(resolve_all(TEXT, How::Base), "top\norig\nmiddle\nend\n");
    }
}
