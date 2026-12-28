//! What the editor paints around the text besides the text itself: change bars, the error stripe, occurrences,
//! matching brackets and the gutter icons. Data that follows an edit is shifted with it at once (the kit does it for
//! ranges, `Marks` and the outline for rows) and recomputed after a debounce, off the UI thread, once the host holds
//! the same text; an answer for text that has moved on is dropped.

use crate::breakpoints::RowEdit;
use crate::editor::DocView;
use crate::lsp;
use crate::outline::{self, Outline};
use crate::targets::{self, Target};
use crate::theme;
use gpui_kit::component::input::{
    EditorState, GutterDecoration, GutterDecorationCollection, InlayHint, OverviewRulerDecoration,
    OverviewRulerDecorationCollection, OverviewRulerLane, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle, RopeExt as _, TextDecoration, TextDecorationCollection,
};
use gpui_kit::*;
use ide_core::{DocId, IdeResult, Pos, Severity};
use ide_host::Host;
use ide_host::ops::routes::Endpoint;
use ide_vcs::{HunkKind, LineHunk};
use std::cell::RefCell;
use std::future::Future;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

pub const CHANGES_AFTER_EDIT: Duration = Duration::from_millis(300);
const CHANGES_FIRST: Duration = Duration::from_millis(30);
const CHANGES_AFTER_VCS: Duration = Duration::from_millis(60);
const OUTLINE_AFTER_EDIT: Duration = Duration::from_millis(450);
const OCCURRENCES_AFTER: Duration = Duration::from_millis(100);
const RUN_AFTER_EDIT: Duration = Duration::from_millis(350);
const IMPLEMENTED_AFTER: Duration = Duration::from_millis(500);
const STUBS_AFTER_EDIT: Duration = Duration::from_millis(500);
const BRACKET_SCAN: usize = 20_000;
const SELECTION_MATCHES: usize = 500;

#[derive(Clone, Debug)]
pub enum MarkKind {
    Run(Target),
    Implemented(Vec<(PathBuf, Pos)>),
    /// A Spring request mapping.
    Endpoint(Box<Endpoint>),
    /// The method overrides or implements these declarations (the up arrow).
    Overrides(Vec<(PathBuf, Pos)>),
    /// The Python declaration's counterpart in its stub (`.pyi`), or a stub declaration's implementation.
    Stub {
        path: PathBuf,
        at: Pos,
        title: String,
    },
    /// The line calls the method it is in.
    Recursive,
    /// A command in a code block of a Markdown file.
    Command(crate::mdcommands::Command),
    /// A plugin's line marker.
    Plugin(Arc<crate::plugins::markers::PluginMark>),
    /// A colour of the line, with the declaration of the variable that gives it.
    Color(Hsla, Option<(PathBuf, Pos)>),
    /// The checkbox of a Cargo feature, `package/feature`.
    Feature {
        name: String,
        on: bool,
    },
}

#[derive(Clone, Debug)]
pub struct Mark {
    pub row: u32,
    pub kind: MarkKind,
}

/// The gutter icons of one file, sorted by row; the debug gutter provider reads them every frame.
#[derive(Default)]
pub struct Marks {
    run: RefCell<Vec<Mark>>,
    /// Every target the last scan found; C / C++ ones are shown only while a CMake target builds the file.
    found: RefCell<Vec<Target>>,
    implemented: RefCell<Vec<Mark>>,
    overrides: RefCell<Vec<Mark>>,
    /// Kotlin Multiplatform `expect` / `actual` pairs: a down arrow to the actuals, an up arrow to the expect.
    paired: RefCell<Vec<Mark>>,
    stubs: RefCell<Vec<Mark>>,
    /// The Spring request mappings, by the row of their annotation.
    endpoints: RefCell<Vec<Mark>>,
    recursive: RefCell<Vec<Mark>>,
    colors: RefCell<Vec<Mark>>,
    plugins: RefCell<Vec<Mark>>,
    commands: RefCell<Vec<Mark>>,
    /// The command lines the IDE knew at the last scan of a Markdown file.
    known: RefCell<crate::mdcommands::Known>,
    features: RefCell<Vec<Mark>>,
    /// Where the stub markers' counterpart was looked for: a change there refreshes them.
    stub_candidates: RefCell<Vec<PathBuf>>,
    /// The answer of `most_per_row`; cleared whenever a list changes.
    most: std::cell::Cell<Option<usize>>,
    /// The last test result of each play icon's row, read by the gutter every frame.
    states: RefCell<std::collections::HashMap<u32, crate::testtree::Status>>,
    runs: RefCell<Option<WeakEntity<crate::run::Run>>>,
    /// No Cargo package owns the Rust file: read once per scan, where the targets are found.
    loose: std::cell::Cell<bool>,
}

impl Marks {
    /// How many implementations each line's declaration has.
    pub(crate) fn implemented_rows(&self) -> std::collections::HashMap<u32, usize> {
        let count = |m: &Mark| match &m.kind {
            MarkKind::Implemented(places) => Some((m.row, places.len())),
            _ => None,
        };
        self.implemented.borrow().iter().filter_map(count).collect()
    }

    /// Whether no Cargo package owns the Rust file, as the last scan read it.
    pub fn is_loose(&self) -> bool {
        self.loose.get()
    }

    /// The rows of the play icons.
    pub fn run_rows(&self) -> Vec<u32> {
        self.run.borrow().iter().map(|m| m.row).collect()
    }

    pub fn run_state(&self, row: u32) -> Option<crate::testtree::Status> {
        self.states.borrow().get(&row).copied()
    }

    /// The play icon of `row` as the gutter draws it: green, or the passed / failed variant after a test run.
    pub fn run_look(&self, row: u32, cx: &App) -> (&'static str, Hsla) {
        let p = theme::palette(cx);
        match self.run_state(row) {
            Some(crate::testtree::Status::Passed) => (crate::icons::GUTTER_RUN_PASSED, p.success),
            Some(crate::testtree::Status::Failed) => (crate::icons::GUTTER_RUN_FAILED, p.danger),
            _ => (crate::icons::GUTTER_RUN, p.success),
        }
    }

    fn in_rows(list: &RefCell<Vec<Mark>>, rows: &Range<usize>, f: &mut impl FnMut(&Mark)) {
        let list = list.borrow();
        let from = list.partition_point(|m| (m.row as usize) < rows.start);
        list[from..].iter().take_while(|m| (m.row as usize) < rows.end).for_each(f);
    }

    /// Calls `f` for every mark in `rows`, play icons before inheritance icons; nothing is allocated.
    pub fn for_rows(&self, rows: Range<usize>, mut f: impl FnMut(&Mark)) {
        Self::in_rows(&self.run, &rows, &mut f);
        Self::in_rows(&self.implemented, &rows, &mut f);
        Self::in_rows(&self.overrides, &rows, &mut f);
        Self::in_rows(&self.paired, &rows, &mut f);
        Self::in_rows(&self.stubs, &rows, &mut f);
        Self::in_rows(&self.endpoints, &rows, &mut f);
        Self::in_rows(&self.recursive, &rows, &mut f);
        Self::in_rows(&self.colors, &rows, &mut f);
        Self::in_rows(&self.plugins, &rows, &mut f);
        Self::in_rows(&self.commands, &rows, &mut f);
        Self::in_rows(&self.features, &rows, &mut f);
    }

    /// The most icons any row holds.
    pub fn most_per_row(&self) -> usize {
        self.most.get().unwrap_or_else(|| {
            let mut rows = std::collections::BTreeMap::<usize, usize>::new();
            for list in [
                &self.run,
                &self.implemented,
                &self.overrides,
                &self.paired,
                &self.stubs,
                &self.endpoints,
                &self.recursive,
                &self.colors,
                &self.plugins,
                &self.commands,
                &self.features,
            ] {
                for m in list.borrow().iter() {
                    *rows.entry(m.row as usize).or_default() += 1;
                }
            }
            let most = rows.into_values().max().unwrap_or(0);
            self.most.set(Some(most));
            most
        })
    }

    /// The `n`th icon of `row`, in the order they are drawn.
    pub fn nth(&self, row: u32, n: usize) -> Option<Mark> {
        let mut found = Vec::new();
        self.for_rows(row as usize..row as usize + 1, |m| found.push(m.clone()));
        found.into_iter().nth(n)
    }

    /// The plugins' line markers.
    pub fn plugins(&self) -> Vec<Mark> {
        self.plugins.borrow().clone()
    }

    pub fn plugins_empty(&self) -> bool {
        self.plugins.borrow().is_empty()
    }

    pub(crate) fn set_plugins(&self, marks: Vec<Mark>) {
        self.most.take();
        *self.plugins.borrow_mut() = marks;
    }

    /// The request mappings and the rows they stand at now.
    pub fn endpoints(&self) -> Vec<(u32, Endpoint)> {
        let marks = self.endpoints.borrow();
        let of = |m: &Mark| match &m.kind {
            MarkKind::Endpoint(e) => Some((m.row, (**e).clone())),
            _ => None,
        };
        marks.iter().filter_map(of).collect()
    }

    pub fn set_features(&self, marks: Vec<Mark>) {
        self.most.take();
        *self.features.borrow_mut() = marks;
    }

    /// The Cargo feature on `row` and whether it is on.
    pub fn feature_at(&self, row: u32) -> Option<(String, bool)> {
        self.features.borrow().iter().find(|m| m.row == row).and_then(|m| match &m.kind {
            MarkKind::Feature { name, on } => Some((name.clone(), *on)),
            _ => None,
        })
    }

    fn shift(&self, e: RowEdit) {
        self.most.take();
        for list in [
            &self.run,
            &self.implemented,
            &self.overrides,
            &self.paired,
            &self.stubs,
            &self.endpoints,
            &self.recursive,
            &self.colors,
            &self.plugins,
            &self.commands,
            &self.features,
        ] {
            list.borrow_mut().retain_mut(|m| {
                let (row, kept) = outline::map_row(m.row, e);
                m.row = row;
                kept
            });
        }
    }
}

pub type FoldTints = std::rc::Rc<RefCell<std::collections::HashMap<usize, Hsla>>>;

/// What the menu of a gutter's play icon offers.
#[derive(Clone)]
pub enum RunMenu {
    Target(Target),
    /// The rows of a Markdown command.
    Commands(Vec<(String, crate::mdcommands::Launch)>),
}

pub struct Decor {
    /// Counts the edits of the text; an answer for an older count is dropped.
    pub rev: u64,
    /// The theme generation the colours were last applied for (`theme::generation`).
    themed: u32,
    gutter: GutterDecorationCollection,
    /// The shown coverage suite's stripes, over the change bars; and the suite they come from.
    coverage: GutterDecorationCollection,
    coverage_of: Option<u64>,
    coverage_states: Vec<crate::coverage::LineState>,
    ruler: OverviewRulerDecorationCollection,
    stripe: OverviewRulerDecorationCollection,
    typos: TextDecorationCollection,
    pub lane: crate::lane::Lane,
    pub hunks: Vec<LineHunk>,
    pub popup: Option<usize>,
    /// The words of the shown change that replaced others, marked while its popup is open.
    popup_words: RangeDecorationCollection,
    /// What Unwrap/Remove takes away and keeps for the selected row of its list.
    pub unwrap: RangeDecorationCollection,
    /// The outline node whose siblings the crumb chooser lists.
    pub crumb_popup: Option<usize>,
    /// The Run / Debug menu of a play icon: its row and target.
    pub run_menu: Option<(u32, RunMenu)>,
    /// The colours of a style sheet painted behind their text, and the text colour that reads on each.
    swatches: RangeDecorationCollection,
    swatch_text: TextDecorationCollection,
    /// The colours of the parts of documentation comments.
    doc_text: TextDecorationCollection,
    occurrences: RangeDecorationCollection,
    /// Whether each of `occurrences` is a write.
    writes: Vec<bool>,
    /// The colour of the chip of a folded block that hides an occurrence, by the block's first line.
    pub fold_tints: FoldTints,
    /// The occurrences of the selected text on the overview lane.
    selected: OverviewRulerDecorationCollection,
    brackets: RangeDecorationCollection,
    bold: TextDecorationCollection,
    /// Rainbow bracket colours and method separators (`rainbow.rs`).
    pub(crate) rainbow: TextDecorationCollection,
    pub(crate) separators: RangeDecorationCollection,
    pub(crate) rainbow_seen: Option<(u64, u32, u64, crate::rainbow::Look)>,
    /// The rainbow options of this editor's project.
    pub look: crate::rainbow::Look,
    /// The block caret of Vim's Normal mode and where it was drawn.
    pub(crate) vim_block: RangeDecorationCollection,
    pub(crate) vim_seen: Option<Option<Range<usize>>>,
    /// Counts the outlines received.
    pub(crate) outline_rev: u64,
    seen: Option<(Range<usize>, u64, u32)>,
    pub marks: Rc<Marks>,
    pub outline: Outline,
    pub indent: (u8, bool),
    pub sticky_rows: usize,
    tasks: [Option<Task<()>>; Slot::Count as usize],
}

#[derive(Clone, Copy)]
pub(crate) enum Slot {
    Changes,
    Outline,
    Occurrences,
    Run,
    Implemented,
    Overrides,
    Paired,
    Stubs,
    Endpoints,
    Recursive,
    Colors,
    ServerColors,
    DocTags,
    Plugins,
    Actions,
    Indexed,
    Indexing,
    Commands,
    /// The number of slots; stays last.
    Count,
}

impl Decor {
    pub fn new(state: &mut EditorState, cx: &mut Context<EditorState>) -> Self {
        let gutter = state.create_gutter_decorations_collection(Vec::new(), cx);
        let coverage = state.create_gutter_decorations_collection(Vec::new(), cx);
        state.set_gutter_decorations_width(px(4.), cx);
        let lane = crate::lane::Lane::default();
        lane.install(state);
        Self {
            lane,
            typos: state.create_decorations_collection(Vec::new(), cx),
            rev: 0,
            themed: 0,
            gutter,
            coverage,
            coverage_of: None,
            coverage_states: Vec::new(),
            ruler: state.create_overview_ruler_decorations_collection(Vec::new(), cx),
            stripe: state.create_overview_ruler_decorations_collection(Vec::new(), cx),
            hunks: Vec::new(),
            popup: None,
            unwrap: state.create_range_decorations_collection(Vec::new(), cx),
            popup_words: state.create_range_decorations_collection(Vec::new(), cx),
            crumb_popup: None,
            run_menu: None,
            swatches: state.create_range_decorations_collection(Vec::new(), cx),
            swatch_text: state.create_decorations_collection(Vec::new(), cx),
            doc_text: state.create_decorations_collection(Vec::new(), cx),
            writes: Vec::new(),
            fold_tints: FoldTints::default(),
            occurrences: state.create_range_decorations_collection(Vec::new(), cx),
            selected: state.create_overview_ruler_decorations_collection(Vec::new(), cx),
            brackets: state.create_range_decorations_collection(Vec::new(), cx),
            bold: state.create_decorations_collection(Vec::new(), cx),
            rainbow: state.create_decorations_collection(Vec::new(), cx),
            separators: state.create_range_decorations_collection(Vec::new(), cx),
            rainbow_seen: None,
            look: crate::rainbow::Look::OFF,
            vim_block: state.create_range_decorations_collection(Vec::new(), cx),
            vim_seen: None,
            outline_rev: 0,
            seen: None,
            marks: Rc::default(),
            outline: Outline::default(),
            indent: (4, true),
            sticky_rows: 0,
            tasks: Default::default(),
        }
    }

    pub(crate) fn put(&mut self, slot: Slot, task: Task<()>) {
        self.tasks[slot as usize] = Some(task);
    }

    pub fn bold_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.bold.get_ranges(cx)
    }

    pub fn bracket_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.brackets.get_ranges(cx)
    }

    pub fn popup_word_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.popup_words.get_ranges(cx)
    }

    pub fn swatch_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.swatches.get_ranges(cx)
    }

    pub fn doc_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.doc_text.get_ranges(cx)
    }

    pub fn occurrence_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.occurrences.get_ranges(cx)
    }

    pub fn typo_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.typos.get_ranges(cx)
    }

    pub fn selected_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.selected.get_ranges(cx)
    }

    pub fn stripe_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.stripe.get_ranges(cx)
    }

    /// The rows where lines were deleted, as the gutter decorations hold them now.
    pub fn deleted_rows(&self, text: &gpui_kit::component::input::Rope, cx: &App) -> Vec<usize> {
        let ranges = self.gutter.get_ranges(cx);
        let deleted = self.hunks.iter().zip(ranges).filter(|(h, _)| h.kind == HunkKind::Deleted);
        deleted.map(|(_, r)| text.offset_to_point(r.start).row).collect()
    }

    /// The coverage stripes: their spans as they are now and what each shows.
    pub fn coverage_stripes(&self, cx: &App) -> Vec<(Range<usize>, crate::coverage::LineState)> {
        let ranges = self.coverage.get_ranges(cx);
        if ranges.len() != self.coverage_states.len() {
            return Vec::new();
        }
        ranges.into_iter().zip(self.coverage_states.iter().copied()).collect()
    }

    pub fn gutter_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        let ranges = self.gutter.get_ranges(cx);
        if ranges.len() == self.hunks.len() { ranges } else { Vec::new() }
    }
}

/// Waits `delay`, then until the host holds the editor's text, runs `call` there and hands the answer to `done`
/// (`None` when the call failed). Dropping the returned task cancels it; an answer for older text is dropped.
pub(crate) fn fetch<P, T, F>(
    cx: &mut Context<DocView>,
    delay: Duration,
    trusted: bool,
    prepare: impl FnOnce(&DocView, &App) -> P + 'static,
    call: impl FnOnce(Arc<Host>, Arc<str>, DocId, P) -> F + Send + 'static,
    done: impl FnOnce(&mut DocView, Option<T>, &mut Context<DocView>) + 'static,
) -> Task<()>
where
    P: Send + 'static,
    T: Send + 'static,
    F: Future<Output = IdeResult<T>> + Send + 'static,
{
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(delay).await;
        let Ok((len, rev, input)) =
            this.read_with(cx, |v, cx| (v.state.read(cx).text().len(), v.decor.rev, prepare(v, cx)))
        else {
            return;
        };
        let mut synced = false;
        for _ in 0..200 {
            match this.read_with(cx, |v, _| v.sync_state(len)) {
                Ok(Some(true)) => {
                    synced = true;
                    break;
                }
                Ok(Some(false)) => cx.background_executor().timer(Duration::from_millis(10)).await,
                _ => return,
            }
        }
        let Ok((backend, doc)) = this.read_with(cx, |v, _| (v.backend.clone(), v.doc)) else { return };
        if !synced {
            return;
        }
        let task = cx.update(|cx| {
            if trusted {
                backend.call_trusted(cx, move |host, w| call(host, w, doc, input))
            } else {
                backend.call(cx, move |host, w| call(host, w, doc, input))
            }
        });
        let answer = task.await.ok();
        this.update(cx, |v, cx| {
            if v.decor.rev == rev {
                done(v, answer, cx);
            }
        })
        .ok();
    })
}

pub fn open(view: &mut DocView, cx: &mut Context<DocView>) {
    changes(view, CHANGES_FIRST, cx);
    outline_later(view, Duration::ZERO, cx);
    paired_later(view, cx);
    stubs_later(view, Duration::ZERO, cx);
    endpoints_later(view, Duration::ZERO, cx);
    colors_later(view, Duration::ZERO, cx);
    doc_tags_later(view, Duration::ZERO, cx);
    run_targets(view, Duration::ZERO, cx);
    commands_later(view, Duration::ZERO, cx);
    crate::lens::later(view, crate::lens::AFTER, cx);
    crate::plugins::markers::open(view, cx);
    crate::plugins::tabtitles::refresh(view, cx);
    crate::cppcode::open(view, cx);
    crate::cargofeatures::refresh(view, cx);
}

pub fn backend_event(view: &mut DocView, event: &crate::backend::BackendEvent, cx: &mut Context<DocView>) {
    use crate::backend::BackendEvent;
    use ide_core::IdeEvent;
    crate::plugins::markers::on_event(view, event, cx);
    crate::plugins::tabtitles::on_event(view, event, cx);
    match event {
        BackendEvent::Ide(IdeEvent::VcsChanged { .. }) => changes(view, CHANGES_AFTER_VCS, cx),
        BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
            let watched = view.decor.marks.stub_candidates.borrow();
            let touched = created.iter().chain(modified).chain(removed).any(|p| watched.iter().any(|w| **p == *w));
            drop(watched);
            if touched {
                stubs_later(view, STUBS_AFTER_EDIT, cx);
            }
            if created.iter().chain(modified).chain(removed).any(|p| ide_host::ops::routes::is_route_source(&p.0)) {
                endpoints_later(view, STUBS_AFTER_EDIT, cx);
            }
        }
        BackendEvent::Saved { doc, result: Ok(()) } if *doc == view.doc => changes(view, CHANGES_AFTER_VCS, cx),
        BackendEvent::Ide(IdeEvent::LanguageServer { status: ide_core::event::ServerStatus::Ready, .. }) => {
            crate::lens::recount(view, cx);
            crate::cppcode::server_changed(view, cx);
        }
        BackendEvent::Ide(IdeEvent::LspRefresh { kind: ide_core::event::LspRefreshKind::FlutterOutline, .. })
            if view.path.extension().is_some_and(|e| e == "dart") =>
        {
            outline_later(view, Duration::ZERO, cx);
        }
        BackendEvent::Ide(IdeEvent::LspRefresh { kind: ide_core::event::LspRefreshKind::CodeLens, .. }) => {
            crate::lens::recount(view, cx)
        }
        BackendEvent::Ide(IdeEvent::LanguageServer { .. }) => {
            crate::cppcode::server_changed(view, cx);
            server_colors_later(view, RUN_AFTER_EDIT, cx);
        }
        BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) => {
            // The margin follows the project's effective Code Style in `DocView::on_backend`.
            crate::lens::reconfigured(view, cx);
            endpoints_later(view, Duration::ZERO, cx);
            colors_later(view, Duration::ZERO, cx);
            commands_later(view, Duration::ZERO, cx);
            crate::cargofeatures::refresh(view, cx);
            cx.notify();
        }
        BackendEvent::Ide(IdeEvent::ProjectTrustChanged { .. }) => commands_later(view, Duration::ZERO, cx),
        _ => {}
    }
}

/// One edit of the text, in rows: the row based data moves with it.
pub fn shifted(view: &mut DocView, edit: RowEdit) {
    view.decor.marks.shift(edit);
    view.decor.outline.shift(edit);
    view.lens.shift(edit);
}

/// The edits of one event are applied; recomputations start their debounce again.
pub fn edited(view: &mut DocView, cx: &mut Context<DocView>) {
    view.decor.rev += 1;
    show_popup(view, None, cx);
    view.decor.run_menu = None;
    changes(view, CHANGES_AFTER_EDIT, cx);
    outline_later(view, OUTLINE_AFTER_EDIT, cx);
    paired_later(view, cx);
    colors_later(view, RUN_AFTER_EDIT, cx);
    doc_tags_later(view, RUN_AFTER_EDIT, cx);
    run_targets(view, RUN_AFTER_EDIT, cx);
    commands_later(view, RUN_AFTER_EDIT, cx);
    crate::lens::later(view, crate::lens::AFTER, cx);
    crate::plugins::markers::edited(view, cx);
    view.fields = None;
    crate::cppcode::edited(view, cx);
    crate::cargofeatures::refresh(view, cx);
}

fn rel_of(view: &DocView) -> String {
    relative(&view.path, view.root.as_deref())
}

fn python_file(view: &DocView) -> Option<String> {
    crate::python::is_python_path(&view.path).then(|| rel_of(view))
}

fn relative(path: &std::path::Path, root: Option<&std::path::Path>) -> String {
    root.and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path).to_string_lossy().into_owned()
}

fn run_targets(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    if !targets::has_language(&view.path) {
        return;
    }
    let task = fetch(
        cx,
        delay,
        false,
        |v, cx| (v.state.read(cx).text().clone(), rel_of(v), v.path.clone()),
        |_, _, _, (text, rel, path)| async move {
            let loose = path.extension().is_some_and(|e| e == "rs") && targets::is_loose(&path);
            Ok((targets::find_as(&rel, &text.to_string(), loose), loose))
        },
        |v, found: Option<(Vec<Target>, bool)>, cx| {
            let Some((found, loose)) = found else { return };
            v.decor.marks.loose.set(loose);
            *v.decor.marks.found.borrow_mut() = found;
            let run = v.decor.marks.runs.borrow().as_ref().and_then(|r| r.upgrade());
            show_targets(&v.decor.marks, &v.path, &rel_of(v), run.as_ref().map(|r| r.read(cx)));
            if let Some(run) = run {
                set_states(v, run.read(cx), cx);
            }
            v.state.update(cx, |_, cx| cx.notify());
        },
    );
    view.decor.put(Slot::Run, task);
}

/// The command lines the IDE knows in the project of `view`.
fn known_commands(view: &DocView, cx: &App) -> crate::mdcommands::Known {
    let run = view.decor.marks.runs.borrow().as_ref().and_then(|r| r.upgrade());
    crate::mdcommands::Known::new(view.root.as_deref(), run.as_ref().map(|r| r.read(cx).configs()).unwrap_or_default())
}

/// The run icons of a Markdown file's commands: only in a trusted project, and while the setting is on.
fn commands_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    if !crate::mdcommands::is_markdown(&view.path) {
        return;
    }
    let task = fetch(
        cx,
        delay,
        true,
        |v, cx| {
            let known = known_commands(v, cx);
            v.decor.marks.known.replace(known.clone());
            (v.state.read(cx).text().clone(), known)
        },
        |host, w, _, (text, known)| async move {
            if !crate::backend::effective_settings(&host, &w).languages.markdown.run_commands {
                return Ok(Vec::new());
            }
            Ok(crate::mdcommands::find(&text.to_string(), &|line| known.accepts(line)))
        },
        |v, found: Option<Vec<crate::mdcommands::Command>>, cx| {
            let marks = &v.decor.marks;
            marks.most.take();
            let mark = |c: crate::mdcommands::Command| Mark { row: c.row as u32, kind: MarkKind::Command(c) };
            *marks.commands.borrow_mut() = found.unwrap_or_default().into_iter().map(mark).collect();
            v.state.update(cx, |_, cx| cx.notify());
        },
    );
    view.decor.put(Slot::Commands, task);
}

/// What the run icon of a Markdown command at `row` offers for the text as it is now.
fn command_menu(view: &DocView, row: u32, block: bool, cx: &App) -> Option<RunMenu> {
    let (host, w) = (&view.backend.host, &view.backend.window);
    host.require_trust(w).ok()?;
    let known = known_commands(view, cx);
    let found = crate::mdcommands::find(&view.state.read(cx).text().to_string(), &|line| known.accepts(line));
    let command = found.into_iter().find(|c| c.row == row as usize && c.block == block)?;
    let choice = crate::backend::effective_settings(host, w).languages.markdown.command_directory;
    Some(RunMenu::Commands(crate::mdcommands::menu(command, &view.path, view.root.as_deref()?, choice)))
}

/// The play icons of the scanned targets: a C / C++ test needs the CMake target that runs it; a `main` no target
/// builds runs its file alone. A Gleam file runs only in its `gleam.toml` project.
fn show_targets(marks: &Marks, path: &std::path::Path, rel: &str, run: Option<&crate::run::Run>) {
    let configs = run.map(|r| r.configs()).unwrap_or_default();
    let native = targets::is_native(path);
    let test = !native || targets::native_owner(targets::Kind::Test, path, configs).is_some();
    let gleam = !targets::is_gleam(path) || targets::gleam_config(rel, configs).is_some();
    marks.most.take();
    *marks.run.borrow_mut() = marks
        .found
        .borrow()
        .iter()
        .filter(|t| t.kind != targets::Kind::Test || test)
        .filter(|t| !targets::kotlin_main_runs_nothing(t, path))
        .filter(|_| gleam)
        .map(|t| Mark { row: t.row, kind: MarkKind::Run(t.clone()) })
        .collect();
}

/// The configuration a play icon runs; `None` when nothing runs it (a C / C++ test outside the CMake targets).
pub fn target_config(view: &DocView, row: u32, target: &Target, cx: &App) -> Option<ide_run::RunConfig> {
    let rel = view.rel_path().to_string_lossy().into_owned();
    if !targets::is_native(&view.path) && !targets::is_gleam(&view.path) {
        let buffer =
            [".py", ".kt", ".rb"].iter().any(|e| rel.ends_with(e)).then(|| view.state.read(cx).text().to_string());
        return targets::config_in(target, &view.path, &rel, buffer.as_deref());
    }
    let run = view.decor.marks.runs.borrow().as_ref().and_then(|r| r.upgrade())?;
    if targets::is_gleam(&view.path) {
        return targets::gleam_config(&rel, run.read(cx).configs());
    }
    let text = view.state.read(cx).text();
    let row = row as usize;
    /// Lines a wrapped test declaration may take.
    const DECLARATION: usize = 8;
    let last = (row + DECLARATION).min(text.lines_len().saturating_sub(1));
    let line = text.slice(text.line_start_offset(row)..text.line_end_offset(last)).to_string();
    targets::native_config(target, &view.path, &rel, &line, run.read(cx).configs()).or_else(|| {
        (target.kind == targets::Kind::Main).then(|| targets::single_file_config(&view.path, &rel)).flatten()
    })
}

/// What the play icon of a Kotlin `main` of a multiplatform source set runs natively, when it does.
pub fn native_kotlin(view: &DocView, target: &Target, cx: &App) -> Option<crate::kotlinnative::Choices> {
    let run = view.decor.marks.runs.borrow().as_ref().and_then(|r| r.upgrade())?;
    crate::kotlinnative::resolve_in(run.read(cx), &view.path, target)
}

/// The last result of each test icon; a Python test's results are those of its own file.
fn set_states(view: &DocView, run: &crate::run::Run, cx: &App) {
    let marks = &view.decor.marks;
    let ruby = view.path.extension().is_some_and(|e| e == "rb");
    let python = python_file(view);
    let python = python.as_deref();
    let swift = view.path.extension().filter(|e| *e == "swift").and_then(|_| crate::swift::package_of(&rel_of(view)));
    // A parameterized, typed or template C++ test takes the results of the tests it registers.
    let registered: std::collections::HashMap<u32, (regex::Regex, usize)> = if targets::is_native(&view.path) {
        crate::cpptests::declarations(&view.state.read(cx).text().to_string())
            .iter()
            .filter_map(|t| Some((t.line, (crate::cpptests::instances(t)?, t.path.len()))))
            .collect()
    } else {
        Default::default()
    };
    let states = marks
        .run
        .borrow()
        .iter()
        .filter_map(|m| match &m.kind {
            MarkKind::Run(t) if !t.path.is_empty() => {
                let state = match &swift {
                    Some((_, module, true)) => run.swift_test_state(module, t, cx),
                    _ if ruby && let Some(names) = crate::minitest::pattern(&t.path) => {
                        run.minitest_state(&crate::minitest::regex(names)?, &view.path, cx)
                    }
                    _ => match registered.get(&t.row) {
                        Some((tests, depth)) => {
                            run.test_state_of(|p| crate::cpptests::is_instance(p, tests, *depth), cx)
                        }
                        None => run.test_state_in(&t.path, python, cx),
                    },
                };
                Some((m.row, state?))
            }
            MarkKind::Run(t) if matches!(t.kind, targets::Kind::Script | targets::Kind::Make) => {
                let config = targets::config(t, &view.path, &view.rel_path().to_string_lossy())?;
                Some((m.row, run.config_state(&config.id)?))
            }
            _ => None,
        })
        .collect();
    *marks.states.borrow_mut() = states;
}

/// Gives a newly shown editor the run list, once: its C / C++ icons need the CMake targets.
pub fn adopt_runs(view: &mut DocView, run: &Entity<crate::run::Run>, cx: &mut Context<DocView>) {
    if view.decor.marks.runs.borrow().is_none() {
        refresh_states(view, run, cx);
    }
}

/// Re-reads the last test result of every play icon of `view` (a run ended).
pub fn refresh_states(view: &mut DocView, run: &Entity<crate::run::Run>, cx: &mut Context<DocView>) {
    *view.decor.marks.runs.borrow_mut() = Some(run.downgrade());
    if targets::is_native(&view.path) || targets::is_gleam(&view.path) {
        show_targets(&view.decor.marks, &view.path, &rel_of(view), Some(run.read(cx)));
    }
    set_states(view, run.read(cx), cx);
    if crate::mdcommands::is_markdown(&view.path) && *view.decor.marks.known.borrow() != known_commands(view, cx) {
        commands_later(view, Duration::ZERO, cx);
    }
    view.state.update(cx, |_, cx| cx.notify());
}

fn outline_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let task = fetch(
        cx,
        delay,
        false,
        |v, _| v.path.extension().is_some_and(|e| e == "dart"),
        |host, w, doc, dart| async move {
            use ide_host::ops::doc::commands;
            if dart && let Some(items) = commands::doc_flutter_outline(&host, &w, doc).await? {
                return Ok(items);
            }
            commands::doc_outline(&host, &w, doc).await
        },
        |v, items, cx| {
            let Some(items) = items else { return };
            v.decor.outline = Outline::new(&items);
            v.decor.outline_rev += 1;
            crate::lens::outlined(v, cx);
            let head = {
                let text = v.state.read(cx).text();
                text.slice(0..text.len().min(16_384)).to_string()
            };
            v.decor.indent = outline::detect_indent(&head);
            implemented_later(v, cx);
            overrides_later(v, cx);
            recursive_later(v, cx);
            stubs_later(v, Duration::ZERO, cx);
            cx.notify();
        },
    );
    view.decor.put(Slot::Outline, task);
}

/// Down arrow candidates (web `implementationGutter.ts`): types that can have subtypes and the methods of
/// such types, which a subtype may override. The language server decides which of them have any.
fn wants_implementations(kind: ide_core::SymbolKind, parent: Option<ide_core::SymbolKind>) -> bool {
    use ide_core::SymbolKind::{Class, Interface, Method, Trait};
    matches!(kind, Trait | Interface | Class)
        || (kind == Method && parent.is_some_and(|k| matches!(k, Trait | Interface | Class)))
}

fn implemented_positions(view: &DocView) -> Vec<Pos> {
    let outline = &view.decor.outline;
    (0..outline.len())
        .filter(|&i| wants_implementations(outline.node(i).kind, outline.parent_kind(i)))
        .map(|i| Pos::new(outline.node(i).at.0, outline.node(i).at.1))
        .take(100)
        .collect()
}

/// Kotlin Multiplatform: the `expect` declarations of a file in a source set point down to their `actual`s in the
/// module's other source sets, and an `actual` points up to its `expect`, matched by package and name.
fn paired_later(view: &mut DocView, cx: &mut Context<DocView>) {
    let path = view.path.clone();
    if path.extension().is_none_or(|e| e != "kt") || crate::kmp::source_set(&path).is_none() {
        return;
    }
    let task = fetch(
        cx,
        IMPLEMENTED_AFTER,
        true,
        |v, cx| v.state.read(cx).text().to_string(),
        move |_, _, _, text| async move {
            ide_host::ops::blocking(move || {
                let mut marks = Vec::new();
                for (here, there) in [("expect", "actual"), ("actual", "expect")] {
                    if !text.contains(here) {
                        continue;
                    }
                    for (row, places) in crate::kmp::counterparts(&path, &text, here, there) {
                        let kind =
                            if here == "expect" { MarkKind::Implemented(places) } else { MarkKind::Overrides(places) };
                        marks.push(Mark { row, kind });
                    }
                }
                Ok(marks)
            })
            .await
        },
        |v, found, cx| {
            let mut marks: Vec<Mark> = found.unwrap_or_default();
            marks.sort_by_key(|m| m.row);
            v.decor.marks.most.take();
            *v.decor.marks.paired.borrow_mut() = marks;
            v.state.update(cx, |_, cx| cx.notify());
        },
    );
    view.decor.put(Slot::Paired, task);
}

fn implemented_later(view: &mut DocView, cx: &mut Context<DocView>) {
    if implemented_positions(view).is_empty() {
        view.decor.implemented_clear();
        return;
    }
    let task = fetch(
        cx,
        IMPLEMENTED_AFTER,
        true,
        |v, _| implemented_positions(v),
        |host, w, doc, positions| async move {
            if positions.is_empty() {
                return Ok(Vec::new());
            }
            let found =
                ide_host::ops::lsp::lsp_implementations(&host, &w, ide_core::RequestId::next(), doc, positions.clone())
                    .await?;
            Ok(positions.into_iter().zip(found).collect::<Vec<_>>())
        },
        |v, found, cx| {
            let found: Vec<(Pos, Vec<ide_core::Location>)> = found.unwrap_or_default();
            let mut marks: Vec<Mark> = found
                .into_iter()
                .filter(|(_, l)| !l.is_empty())
                .map(|(p, l)| Mark {
                    row: p.line,
                    kind: MarkKind::Implemented(l.iter().map(|l| (l.path.to_path_buf(), l.range.start)).collect()),
                })
                .collect();
            marks.sort_by_key(|m| m.row);
            v.decor.marks.most.take();
            *v.decor.marks.implemented.borrow_mut() = marks;
            crate::lens::inherited(v, cx);
            v.state.update(cx, |_, cx| cx.notify());
        },
    );
    view.decor.put(Slot::Implemented, task);
}

fn override_owners(view: &DocView) -> Vec<(Pos, Vec<(u32, String)>)> {
    use ide_core::SymbolKind::{Class, Enum, Function, Interface, Method, Struct, Trait};
    let outline = &view.decor.outline;
    let mut owners: Vec<(Pos, Vec<(u32, String)>)> = Vec::new();
    for i in (0..outline.len()).filter(|&i| matches!(outline.node(i).kind, Method | Function)) {
        let Some(owner) = outline
            .owner(i)
            .filter(|&o| outline.node(o).implements.is_none())
            .filter(|&o| matches!(outline.node(o).kind, Class | Struct | Interface | Trait | Enum))
        else {
            continue;
        };
        let at = outline.node(owner).at;
        let at = Pos::new(at.0, at.1);
        let node = outline.node(i);
        match owners.iter_mut().find(|(p, _)| *p == at) {
            Some((_, methods)) => methods.push((node.at.0, node.name.clone())),
            None => owners.push((at, vec![(node.at.0, node.name.clone())])),
        }
    }
    owners.truncate(40);
    owners
}

/// Rust (rust-analyzer answers no type hierarchy): where to ask for the trait of an `impl Trait for Type` block
/// (definition of the trait's name) and for the trait method of each method of it (declaration), with the row to mark.
fn impl_queries(outline: &Outline) -> Vec<(u32, Pos, bool)> {
    use ide_core::SymbolKind::{Function, Method};
    let mut out = Vec::new();
    for i in (0..outline.len()).filter(|&i| outline.node(i).implements.is_some()) {
        let (row, col) = outline.node(i).implements.unwrap_or_default();
        out.push((row, Pos::new(row, col), false));
        for j in (0..outline.len())
            .filter(|&j| outline.parent(j) == Some(i) && matches!(outline.node(j).kind, Method | Function))
        {
            let at = outline.node(j).at;
            out.push((at.0, Pos::new(at.0, at.1), true));
        }
    }
    out.truncate(100);
    out
}

/// Up arrows: the methods of a type that has supertypes, matched by name in each supertype (as Super Method, cmd-U).
fn overrides_later(view: &mut DocView, cx: &mut Context<DocView>) {
    if override_owners(view).is_empty() && impl_queries(&view.decor.outline).is_empty() {
        view.decor.overrides_clear();
        return;
    }
    let task = fetch(
        cx,
        IMPLEMENTED_AFTER,
        true,
        |v, _| (override_owners(v), impl_queries(&v.decor.outline)),
        |host, w, doc, (owners, queries)| async move {
            let mut marks = Vec::new();
            for declaration in [false, true] {
                let asked: Vec<_> = queries.iter().filter(|q| q.2 == declaration).collect();
                if asked.is_empty() {
                    continue;
                }
                let kind = if declaration {
                    ide_lsp::types::GotoKind::Declaration
                } else {
                    ide_lsp::types::GotoKind::Definition
                };
                let found = ide_host::ops::lsp::lsp_gotos(
                    &host,
                    &w,
                    ide_core::RequestId::next(),
                    doc,
                    kind,
                    asked.iter().map(|q| q.1).collect(),
                )
                .await?;
                for (q, places) in asked.iter().zip(found) {
                    let places: Vec<_> = places.into_iter().map(|l| (l.path.to_path_buf(), l.range.start)).collect();
                    if !places.is_empty() {
                        marks.push(Mark { row: q.0, kind: MarkKind::Overrides(places) });
                    }
                }
            }
            for (at, methods) in owners {
                let Ok(supers) = ide_host::ops::lsp::lsp_type_hierarchy(
                    &host,
                    &w,
                    ide_core::RequestId::next(),
                    doc,
                    at,
                    ide_lsp::types::HierarchyDirection::Incoming,
                )
                .await
                else {
                    continue;
                };
                let supers: Vec<_> = supers.into_iter().filter(|s| s.uri.is_none()).collect();
                for (row, name) in methods {
                    let places: Vec<(PathBuf, Pos)> = supers
                        .iter()
                        .filter_map(|s| crate::hints::method_in(&host, s, &name))
                        .map(|(_, p, pos)| (p, pos))
                        .collect();
                    if !places.is_empty() {
                        marks.push(Mark { row, kind: MarkKind::Overrides(places) });
                    }
                }
            }
            Ok(marks)
        },
        |v, found, cx| {
            let mut marks: Vec<Mark> = found.unwrap_or_default();
            marks.sort_by_key(|m| m.row);
            v.decor.marks.most.take();
            *v.decor.marks.overrides.borrow_mut() = marks;
            v.state.update(cx, |_, cx| cx.notify());
        },
    );
    view.decor.put(Slot::Overrides, task);
}

/// The calls of a Java file that reach the method they are in, one icon a line.
fn recursive_later(view: &mut DocView, cx: &mut Context<DocView>) {
    if view.path.extension().is_none_or(|e| e != "java") {
        return;
    }
    let task = fetch(
        cx,
        IMPLEMENTED_AFTER,
        true,
        |v, cx| (v.path.clone(), v.state.read(cx).text().to_string()),
        |host, w, doc, (path, text)| async move {
            let syntax = host.syntax();
            let mut calls = ide_host::ops::blocking(move || {
                Ok(syntax.java_recursive_calls(&ide_core::LanguageId::new("java"), &text))
            })
            .await?;
            calls.truncate(100);
            if calls.is_empty() {
                return Ok(Vec::new());
            }
            let asked = calls.iter().map(|c| c.call).chain(calls.iter().filter_map(|c| c.qualifier.map(|q| q.0)));
            let kind = ide_lsp::types::GotoKind::Definition;
            let found =
                ide_host::ops::lsp::lsp_gotos(&host, &w, ide_core::RequestId::next(), doc, kind, asked.collect())
                    .await?;
            let reaches = |answer: Option<&Vec<ide_core::Location>>, at: Pos| {
                answer.is_some_and(|l| l.iter().any(|l| l.range.start == at && *l.path == *path))
            };
            let mut qualifiers = found.iter().skip(calls.len());
            let mut rows: Vec<u32> = Vec::new();
            for (call, answer) in calls.iter().zip(&found) {
                let class = call.qualifier.is_none_or(|(_, class)| reaches(qualifiers.next(), class));
                if class && reaches(Some(answer), call.method) {
                    rows.push(call.call.line);
                }
            }
            rows.dedup();
            Ok(rows)
        },
        |v, rows, cx| {
            let marks = rows.unwrap_or_default().into_iter().map(|row| Mark { row, kind: MarkKind::Recursive });
            *v.decor.marks.recursive.borrow_mut() = marks.collect();
            v.decor.marks.most.take();
            v.state.update(cx, |_, cx| cx.notify());
        },
    );
    view.decor.put(Slot::Recursive, task);
}

/// Python stub markers (web `pythonStubs.ts`): the declarations of a module that its stub declares too, and
/// the other way round in the stub; the host finds the counterpart file and matches the declarations.
fn stubs_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let python = view.path.extension().is_some_and(|e| e == "py" || e == "pyi");
    if !python {
        return;
    }
    let stub = view.path.extension().is_some_and(|e| e == "pyi");
    let task = fetch(
        cx,
        delay,
        false,
        |_, _| (),
        |host, w, doc, ()| async move { ide_host::ops::nav::nav_python_stubs(&host, &w, doc).await },
        move |v, found, cx| {
            let Some(found) = found else { return };
            *v.decor.marks.stub_candidates.borrow_mut() = found.candidates.iter().map(|p| p.to_path_buf()).collect();
            let mut marks: Vec<Mark> = Vec::new();
            if let Some(counterpart) = found.counterpart.map(|p| p.to_path_buf()) {
                let file = counterpart.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                for link in found.links {
                    let row = link.range.start.line;
                    if marks.iter().any(|m| m.row == row) {
                        continue;
                    }
                    let title = if stub {
                        format!("Implementation of {} in {file}", link.name)
                    } else {
                        format!("Stub of {} in {file}", link.name)
                    };
                    let kind = MarkKind::Stub { path: counterpart.clone(), at: link.target.start, title };
                    marks.push(Mark { row, kind });
                }
            }
            marks.sort_by_key(|m| m.row);
            v.decor.marks.most.take();
            *v.decor.marks.stubs.borrow_mut() = marks;
            v.state.update(cx, |_, cx| cx.notify());
        },
    );
    view.decor.put(Slot::Stubs, task);
}

/// The gutter icon group of `editor.gutterIconsDisabled` for request mappings.
pub const SPRING_REQUESTS: &str = "springRequests";

/// The request mappings of a Spring source, as the project's endpoint list has them: that list follows the saved
/// files, so a mapping being typed gets its icon when the file is saved.
fn endpoints_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    if !view.path.extension().is_some_and(|e| e == "java" || e == "kt") {
        return;
    }
    let editor = view.backend.effective().editor;
    let on = editor.show_gutter_icons && !editor.gutter_icons_disabled.iter().any(|g| g == SPRING_REQUESTS);
    if !on || !view.state.read(cx).text().to_string().contains("Mapping") {
        view.decor.tasks[Slot::Endpoints as usize] = None;
        if !view.decor.marks.endpoints.borrow().is_empty() {
            view.decor.marks.most.take();
            view.decor.marks.endpoints.borrow_mut().clear();
            view.state.update(cx, |_, cx| cx.notify());
        }
        return;
    }
    let path = view.path.clone();
    let task = fetch(
        cx,
        delay,
        true,
        |_, _| (),
        |host, w, _, ()| async move { ide_host::ops::routes::routes_list(&host, &w).await },
        move |v, found, cx| {
            let Some(mut found) = found else { return };
            found.retain(|e| e.framework == "Spring");
            let mut marks: Vec<Mark> = Vec::new();
            for (row, endpoint) in crate::endpoints::of_file(found, &path) {
                // One mapping of several methods or paths is one icon.
                if marks.last().is_none_or(|m| m.row != row) {
                    marks.push(Mark { row, kind: MarkKind::Endpoint(Box::new(endpoint)) });
                }
            }
            v.decor.marks.most.take();
            *v.decor.marks.endpoints.borrow_mut() = marks;
            v.state.update(cx, |_, cx| cx.notify());
        },
    );
    view.decor.put(Slot::Endpoints, task);
}

impl Decor {
    fn overrides_clear(&mut self) {
        self.marks.most.take();
        self.marks.overrides.borrow_mut().clear();
        self.tasks[Slot::Overrides as usize] = None;
    }

    fn implemented_clear(&mut self) {
        self.marks.most.take();
        self.marks.implemented.borrow_mut().clear();
        self.tasks[Slot::Implemented as usize] = None;
    }
}

// --- change bars and their marks on the error stripe ---

/// The colours a language server finds on text that is no colour itself (Tailwind classes): swatches before that text.
fn server_colors_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let language = view.language.clone();
    let task = fetch(
        cx,
        delay,
        false,
        |_, _| (),
        |host, w, doc, ()| async move { ide_host::ops::lsp::lsp_document_colors(&host, &w, doc).await },
        move |v, served, cx| {
            let (state, text) = (v.state.clone(), v.state.read(cx).text().clone());
            let served = served.unwrap_or_default();
            let own = match served.is_empty() || !crate::colors::supported(&language) {
                true => Vec::new(),
                false => crate::colors::find(&text.to_string(), &language, &|_| Some("#000".into())),
            };
            let inline = served.iter().filter_map(|c| {
                let range = lsp::offset_of(&text, c.range.start)..lsp::offset_of(&text, c.range.end);
                let shown = own.iter().any(|o| o.range.start < range.end && range.start < o.range.end);
                let color = gpui::Rgba { r: c.red, g: c.green, b: c.blue, a: c.alpha };
                (!shown).then(|| InlayHint { offset: range.start, label: "\u{25a0}".into(), color: Some(color.into()) })
            });
            let inline = inline.collect();
            v.hints_mut().set_swatches(inline, &state, cx);
        },
    );
    view.decor.put(Slot::ServerColors, task);
}

/// Finds the colours of a style sheet; `var()` usages resolve through the project's custom properties.
fn doc_tags_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    if !crate::doctags::supported(&view.language) {
        return;
    }
    let language = view.language.clone();
    let task = fetch(
        cx,
        delay,
        false,
        move |v, cx| (v.state.read(cx).text().clone(), language),
        |_, _, _, (text, language)| async move { Ok(crate::doctags::find(&text.to_string(), &language)) },
        |v, found, cx| {
            let Some(found) = found else { return };
            let theme = theme::highlight(cx);
            let marks = found.into_iter().filter_map(|(range, kind)| {
                Some(TextDecoration::new(range, theme.style.syntax.style_in(&v.language, kind.style())?))
            });
            v.decor.doc_text.set(marks.collect(), cx);
            v.state.update(cx, |_, cx| cx.notify());
        },
    );
    view.decor.put(Slot::DocTags, task);
}

fn colors_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    server_colors_later(view, delay, cx);
    if !crate::colors::supported(&view.language) && !crate::colors::android(&view.language) {
        return;
    }
    let language = view.language.clone();
    let task = fetch(
        cx,
        delay,
        false,
        move |v, cx| (v.state.read(cx).text().clone(), language),
        |host, w, doc, (text, language)| async move {
            let mut places = std::collections::HashMap::new();
            let variables = match crate::colors::android(&language) {
                true => Vec::new(),
                false => ide_host::ops::nav::web_css_variables(&host, &w, doc).await.unwrap_or_default(),
            };
            for v in variables {
                let place = (v.location.path.to_path_buf(), v.location.range.start);
                places.entry(v.name).or_insert((v.value.unwrap_or_default(), place));
            }
            let found = crate::colors::find(&text.to_string(), &language, &|name| {
                places.get(name).map(|(value, _)| value.clone())
            });
            let place = |c: &crate::colors::Color| Some(places.get(c.variable.as_ref()?)?.1.clone());
            Ok(found.into_iter().map(|c| (place(&c), c)).collect::<Vec<_>>())
        },
        |v, found, cx| {
            let Some(found) = found else { return };
            let text = v.state.read(cx).text().clone();
            let marks = found.iter().map(|(place, c)| Mark {
                row: lsp::pos_at(&text, c.range.start).line,
                kind: MarkKind::Color(c.color, place.clone()),
            });
            v.decor.marks.colors.replace(marks.collect());
            v.decor.marks.most.take();
            let behind = ide_host::ops::project::settings_get(&v.backend.host, &v.backend.window)
                .editor
                .appearance
                .color_preview_background;
            let painted = || found.iter().filter(|_| behind).map(|(_, c)| c);
            let fills = painted().map(|c| {
                RangeDecoration::new(c.range.clone()).with_style(RangeDecorationStyle::Fill).with_color(c.color)
            });
            v.decor.swatches.set(fills.collect(), cx);
            let texts = painted().filter_map(|c| {
                let color = Some(crate::colors::text_on(c.color)?);
                Some(TextDecoration::new(c.range.clone(), gpui::HighlightStyle { color, ..Default::default() }))
            });
            v.decor.swatch_text.set(texts.collect(), cx);
            v.state.update(cx, |_, cx| cx.notify());
            cx.notify();
        },
    );
    view.decor.put(Slot::Colors, task);
}

fn changes(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let path = view.path.clone();
    let task = fetch(
        cx,
        delay,
        false,
        |_, _| (),
        move |host, w, _, ()| async move { ide_host::ops::vcs::commands::vcs_line_hunks(&host, &w, path).await },
        |v, hunks, cx| apply_hunks(v, hunks.unwrap_or_default(), cx),
    );
    view.decor.put(Slot::Changes, task);
}

/// The span of a hunk in the text: every line it covers with its line break, or the boundary a deletion leaves.
pub fn hunk_span(text: &gpui_kit::component::input::Rope, h: &LineHunk) -> Range<usize> {
    let rows = text.lines_len();
    let start = h.start as usize;
    if h.lines == 0 || h.kind == HunkKind::Deleted {
        let at = if start < rows { text.line_start_offset(start) } else { text.len() };
        return at..at;
    }
    let first = start.min(rows - 1);
    let last = (start + h.lines as usize - 1).min(rows - 1);
    text.line_start_offset(first)..(text.line_end_offset(last) + 1).min(text.len())
}

/// Shows `lines` of coverage suite `suite` as stripes (green covered, yellow partly, red not); none clears them.
/// The stripes move with edits until the next suite.
pub fn set_coverage(
    view: &mut DocView,
    shown: Option<(u64, Vec<ide_coverage::LineCoverage>)>,
    cx: &mut Context<DocView>,
) {
    let suite = shown.as_ref().map(|s| s.0);
    if view.decor.coverage_of == suite {
        return;
    }
    view.decor.coverage_of = suite;
    let p = *theme::palette(cx);
    let text = view.state.read(cx).text().clone();
    let rows = text.lines_len();
    let lines: Vec<_> =
        shown.map(|(_, lines)| lines).unwrap_or_default().into_iter().filter(|l| (l.line as usize) < rows).collect();
    view.decor.coverage_states = lines.iter().map(crate::coverage::line_state).collect();
    let stripes = lines
        .iter()
        .zip(&view.decor.coverage_states)
        .map(|(l, state)| {
            let row = l.line as usize;
            let span = text.line_start_offset(row)..(text.line_end_offset(row) + 1).min(text.len());
            let color = match state {
                crate::coverage::LineState::Covered => p.gutter_added,
                crate::coverage::LineState::Partial => p.warning,
                crate::coverage::LineState::Uncovered => p.danger,
            };
            GutterDecoration::new(span).with_color(color)
        })
        .collect();
    view.decor.coverage.set(stripes, cx);
    cx.notify();
}

/// The bar colour the kit paints for a hunk. A deletion has no lines to colour: the kit would draw a block at
/// the boundary beside our triangle, so it stays transparent (the decoration only tracks the row).
pub fn gutter_color(p: &theme::Palette, kind: HunkKind) -> Hsla {
    match kind {
        HunkKind::Added => p.gutter_added,
        HunkKind::Modified => p.gutter_modified,
        HunkKind::Deleted => gpui_kit::transparent_black(),
    }
}

fn apply_hunks(view: &mut DocView, hunks: Vec<LineHunk>, cx: &mut Context<DocView>) {
    let p = *theme::palette(cx);
    let text = view.state.read(cx).text().clone();
    let color = |k: HunkKind| match k {
        HunkKind::Added => p.gutter_added,
        HunkKind::Modified => p.gutter_modified,
        HunkKind::Deleted => p.gutter_deleted,
    };
    let spans: Vec<Range<usize>> = hunks.iter().map(|h| hunk_span(&text, h)).collect();
    view.decor.gutter.set(
        hunks
            .iter()
            .zip(&spans)
            .map(|(h, s)| GutterDecoration::new(s.clone()).with_color(gutter_color(&p, h.kind)))
            .collect(),
        cx,
    );
    view.decor.ruler.set(
        hunks
            .iter()
            .zip(&spans)
            .map(|(h, s)| {
                OverviewRulerDecoration::new(s.clone()).with_lane(OverviewRulerLane::Left).with_color(color(h.kind))
            })
            .collect(),
        cx,
    );
    view.decor.hunks = hunks;
    show_popup(view, view.decor.popup.filter(|i| *i < view.decor.hunks.len()), cx);
}

/// The marks of the diagnostics on the error stripe; typos have none (as the web) but a green wave under the text.
pub fn stripe(view: &mut DocView, cx: &mut Context<DocView>) {
    let p = *theme::palette(cx);
    let marks = view
        .diags
        .iter()
        .filter(|d| !d.typo && !d.unnecessary)
        .filter_map(|d| {
            let color = match d.severity {
                Severity::Error => p.danger,
                Severity::Warning => p.warning,
                Severity::Info => p.info,
                Severity::Hint => return None,
            };
            Some(OverviewRulerDecoration::new(d.range.clone()).with_lane(OverviewRulerLane::Right).with_color(color))
        })
        .collect();
    view.decor.stripe.set(marks, cx);
    let wave = gpui::HighlightStyle {
        underline: Some(gpui::UnderlineStyle { thickness: px(1.), color: Some(p.success), wavy: true }),
        ..Default::default()
    };
    let typos = view.diags.iter().filter(|d| d.typo).map(|d| TextDecoration::new(d.range.clone(), wave)).collect();
    view.decor.typos.set(typos, cx);
}

/// The ranges the overview lane lets a press go to: problems, changes and the occurrences of the selected text.
pub fn lane_marks(view: &DocView, cx: &App) -> Vec<Range<usize>> {
    let mut marks = view.decor.stripe.get_ranges(cx);
    marks.extend(view.decor.ruler.get_ranges(cx));
    marks.extend(view.decor.selected.get_ranges(cx));
    marks
}

// --- matching brackets ---

#[derive(Debug, PartialEq, Eq)]
pub enum Brace {
    Pair(usize, usize),
    Lone(usize),
}

fn partner(c: char) -> Option<(char, bool)> {
    Some(match c {
        '(' => (')', true),
        '[' => (']', true),
        '{' => ('}', true),
        ')' => ('(', false),
        ']' => ('[', false),
        '}' => ('{', false),
        _ => return None,
    })
}

/// Walks `chars` until the bracket that closes the one before the walk; returns the bytes passed before it and its length.
/// `inert(passed, len)` says that the character at that distance is no bracket (it sits in a string or a comment).
fn scan(
    chars: impl Iterator<Item = char>,
    same: char,
    other: char,
    inert: &dyn Fn(usize, usize) -> bool,
) -> Option<(usize, usize)> {
    let (mut depth, mut passed) = (0usize, 0usize);
    for c in chars.take(BRACKET_SCAN) {
        if (c == same || c == other) && !inert(passed, c.len_utf8()) {
            if c == same {
                depth += 1;
            } else if depth == 0 {
                return Some((passed, c.len_utf8()));
            } else {
                depth -= 1;
            }
        }
        passed += c.len_utf8();
    }
    None
}

/// The bracket before or after `caret` and its partner (the one before wins, as in the web editor); `inert(offset)`
/// marks the bytes inside strings and comments, which are no brackets.
pub fn brace_at(text: &gpui_kit::component::input::Rope, caret: usize, inert: &dyn Fn(usize) -> bool) -> Option<Brace> {
    let before = text.chars_at(caret).reversed().next().map(|c| (caret - c.len_utf8(), c));
    let after = text.chars_at(caret).next().map(|c| (caret, c));
    [before, after].into_iter().flatten().find_map(|(at, c)| {
        let (other, open) = partner(c)?;
        if inert(at) {
            return None;
        }
        let found = if open {
            let from = at + c.len_utf8();
            scan(text.chars_at(from), c, other, &|passed, _| inert(from + passed)).map(|(passed, _)| from + passed)
        } else {
            scan(text.chars_at(at).reversed(), c, other, &|passed, len| inert(at - passed - len))
                .map(|(passed, len)| at - passed - len)
        };
        Some(found.map_or(Brace::Lone(at), |m| Brace::Pair(at.min(m), at.max(m))))
    })
}

/// The brace pair at the caret of an editor that is no document: a side of a diff or of a merge.
pub(crate) struct BraceMarks {
    marks: RangeDecorationCollection,
    seen: Option<(Range<usize>, usize, u32)>,
}

impl BraceMarks {
    pub fn new(state: &mut EditorState, cx: &mut Context<EditorState>) -> Self {
        Self { marks: state.create_range_decorations_collection(Vec::new(), cx), seen: None }
    }

    /// The text changed: the pair is looked for again even when the caret stays.
    pub fn reset(&mut self) {
        self.seen = None;
    }

    pub fn follow(&mut self, state: &Entity<EditorState>, cx: &mut App) {
        let s = state.read(cx);
        let now = (s.selected_range(), s.text().len(), theme::generation());
        if self.seen.as_ref() == Some(&now) {
            return;
        }
        let brace =
            now.0.is_empty().then(|| brace_at(s.text(), s.cursor(), &|at| s.in_string_or_comment(at))).flatten();
        self.seen = Some(now);
        let p = *theme::palette(cx);
        let marks: Vec<_> = match brace {
            Some(Brace::Pair(a, b)) => vec![(a, p.matched_brace), (b, p.matched_brace)],
            Some(Brace::Lone(a)) => vec![(a, p.danger.opacity(0.14))],
            None => Vec::new(),
        };
        let mark =
            |(at, color)| RangeDecoration::new(at..at + 1).with_style(RangeDecorationStyle::Fill).with_color(color);
        self.marks.set(marks.into_iter().map(mark).collect(), cx);
    }

    pub fn ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.marks.get_ranges(cx)
    }
}

fn brackets(view: &mut DocView, cx: &mut Context<DocView>) {
    let p = *theme::palette(cx);
    let dark = theme::is_dark(cx);
    let (text, caret, empty) = {
        let s = view.state.read(cx);
        (s.text().clone(), s.cursor(), s.selected_range().is_empty())
    };
    let state = view.state.read(cx);
    let fill = |r: Range<usize>, c: Hsla| RangeDecoration::new(r).with_style(RangeDecorationStyle::Fill).with_color(c);
    let brace = empty.then(|| brace_at(&text, caret, &|at| state.in_string_or_comment(at))).flatten();
    let tags = brace.is_none().then(|| state.tag_names_at(caret..caret)).flatten().filter(|_| empty);
    let marks = match &brace {
        Some(Brace::Pair(a, b)) => vec![fill(*a..a + 1, p.matched_brace), fill(*b..b + 1, p.matched_brace)],
        Some(Brace::Lone(a)) => vec![fill(*a..a + 1, p.danger.opacity(0.14))],
        None => tags
            .into_iter()
            .flat_map(|(open, close)| [fill(open, p.matched_brace), fill(close, p.matched_brace)])
            .collect(),
    };
    let bold = gpui::HighlightStyle { font_weight: Some(gpui::FontWeight::BOLD), ..Default::default() };
    let bolds = match brace {
        Some(Brace::Pair(a, b)) if dark => {
            vec![TextDecoration::new(a..a + 1, bold), TextDecoration::new(b..b + 1, bold)]
        }
        _ => Vec::new(),
    };
    view.decor.brackets.set(marks, cx);
    view.decor.bold.set(bolds, cx);
}

// --- occurrences of the symbol under the caret, or of the selected text ---

/// Every occurrence of `needle` in `text`, at most `cap`.
pub fn find_all(text: &str, needle: &str, cap: usize) -> Vec<Range<usize>> {
    if needle.is_empty() {
        return Vec::new();
    }
    text.match_indices(needle).take(cap).map(|(i, m)| i..i + m.len()).collect()
}

/// The chips of the folds that hide a usage of the element at the caret take its colour; a write wins.
fn tint_folds(view: &mut DocView, cx: &App) {
    let state = view.state.read(cx);
    let folds = state.display_map().folded_ranges();
    let mut tints = std::collections::HashMap::new();
    let used = view.decor.occurrences.get_ranges(cx);
    if !folds.is_empty() && used.len() == view.decor.writes.len() {
        let p = theme::palette(cx);
        for (range, write) in used.iter().zip(&view.decor.writes) {
            let row = state.text().offset_to_position(range.start).line as usize;
            for fold in folds.iter().filter(|f| f.start_line < row && row < f.end_line) {
                let tint = tints.entry(fold.start_line).or_insert(p.identifier_read);
                if *write {
                    *tint = p.identifier_write;
                }
            }
        }
    }
    view.decor.fold_tints.replace(tints);
}

fn occurrences(view: &mut DocView, cx: &mut Context<DocView>) {
    let (selection, text, carets) = {
        let s = view.state.read(cx);
        (s.selected_range(), s.text().clone(), s.selections().len())
    };
    let p = *theme::palette(cx);
    let task = if selection.is_empty() {
        view.decor.selected.set(Vec::new(), cx);
        fetch(
            cx,
            OCCURRENCES_AFTER,
            true,
            |v, cx| {
                let s = v.state.read(cx);
                lsp::pos_at(s.text(), s.cursor())
            },
            |host, w, doc, pos| async move { ide_host::ops::lsp::lsp_document_highlights(&host, &w, doc, pos).await },
            move |v, found, cx| {
                let text = v.state.read(cx).text().clone();
                let found = found.unwrap_or_default();
                let write = |h: &ide_lsp::types::Highlight| h.kind == ide_lsp::types::HighlightKind::Write;
                v.decor.writes = found.iter().map(write).collect();
                let marks = found
                    .into_iter()
                    .map(|h| {
                        let range = lsp::offset_of(&text, h.range.start)..lsp::offset_of(&text, h.range.end);
                        let color = if write(&h) { p.identifier_write } else { p.identifier_read };
                        RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(color)
                    })
                    .collect();
                v.decor.occurrences.set(marks, cx);
            },
        )
    } else {
        let needle = (selection.len() >= 2 && selection.len() <= 200).then(|| text.slice(selection).to_string());
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OCCURRENCES_AFTER).await;
            let found = match needle.filter(|n| !n.contains('\n') && !n.trim().is_empty()) {
                Some(needle) => {
                    cx.background_executor()
                        .spawn(async move { find_all(&text.to_string(), &needle, SELECTION_MATCHES) })
                        .await
                }
                None => Vec::new(),
            };
            this.update(cx, |v, cx| {
                let lane = if carets == 1 { found.clone() } else { Vec::new() };
                let lane = lane.into_iter().map(|r| {
                    OverviewRulerDecoration::new(r).with_lane(OverviewRulerLane::Right).with_color(p.fg_muted)
                });
                v.decor.selected.set(lane.collect(), cx);
                let marks = found
                    .into_iter()
                    .map(|r| {
                        RangeDecoration::new(r).with_style(RangeDecorationStyle::Fill).with_color(p.identifier_read)
                    })
                    .collect();
                v.decor.writes.clear();
                v.decor.occurrences.set(marks, cx);
            })
            .ok();
        })
    };
    view.decor.put(Slot::Occurrences, task);
}

/// Called each frame the editor renders: acts only when the selection, the text or the theme changed.
pub fn tick(view: &mut DocView, cx: &mut Context<DocView>) {
    tint_folds(view, cx);
    let generation = theme::generation();
    let key = (view.state.read(cx).selected_range(), view.decor.rev, generation);
    if view.decor.seen.as_ref() == Some(&key) {
        return;
    }
    let themed = view.decor.themed != generation;
    view.decor.seen = Some(key);
    view.decor.themed = generation;
    brackets(view, cx);
    occurrences(view, cx);
    if themed {
        let hunks = std::mem::take(&mut view.decor.hunks);
        apply_hunks(view, hunks, cx);
        stripe(view, cx);
        doc_tags_later(view, Duration::ZERO, cx);
    }
}

// --- gutter clicks ---

/// A click on the icon column: a play icon runs its target, an inheritance icon goes to its implementations.
pub fn icon_click(view: &mut DocView, row: usize, slot: usize, cx: &mut Context<DocView>) -> bool {
    let Some(mark) = view.decor.marks.nth(row as u32, slot) else { return false };
    match mark.kind {
        MarkKind::Run(target) if target.kind == targets::Kind::Http => {
            cx.emit(crate::editor::DocEvent::HttpRequest(mark.row));
        }
        MarkKind::Run(target) => {
            view.decor.run_menu = Some((mark.row, RunMenu::Target(target)));
            cx.notify();
        }
        MarkKind::Command(command) => {
            view.decor.run_menu = command_menu(view, mark.row, command.block, cx).map(|menu| (mark.row, menu));
            cx.notify();
        }
        MarkKind::Endpoint(endpoint) => cx.emit(crate::editor::DocEvent::Endpoint(endpoint)),
        MarkKind::Recursive => {}
        MarkKind::Plugin(mark) => {
            if let Some(action) = mark.action() {
                crate::plugins::markers::run(view, action, cx);
                return true;
            }
            let mut places = mark.places();
            match places.len() {
                // It says something and leads nowhere.
                0 => {}
                1 => {
                    let (_, path, at) = places.remove(0);
                    view.intel.clone().update(cx, |i, cx| i.open(path, Some(at), cx));
                }
                _ => view.intel.clone().update(cx, |i, cx| i.pick("Related targets", places, cx)),
            }
        }
        MarkKind::Feature { name, .. } => crate::cargofeatures::toggle(view, name, cx),
        MarkKind::Color(_, None) => {}
        MarkKind::Color(_, Some((path, at))) => view.intel.clone().update(cx, |i, cx| i.open(path, Some(at), cx)),
        MarkKind::Stub { path, at, .. } => view.intel.clone().update(cx, |i, cx| i.open(path, Some(at), cx)),
        MarkKind::Implemented(places) | MarkKind::Overrides(places) => {
            let items: Vec<(String, PathBuf, Pos)> =
                places.iter().map(|(p, pos)| (format!("{}:{}", p.display(), pos.line + 1), p.clone(), *pos)).collect();
            let intel = view.intel.clone();
            match items.as_slice() {
                [(_, path, pos)] => intel.update(cx, |i, cx| i.open(path.clone(), Some(*pos), cx)),
                _ => intel.update(cx, |i, cx| i.pick("Implementations", items, cx)),
            }
        }
    }
    true
}

/// The index of the change whose bar covers `row`.
pub fn hunk_at_row(view: &DocView, row: usize, cx: &App) -> Option<usize> {
    let text = view.state.read(cx).text();
    view.decor.gutter_ranges(cx).iter().position(|r| {
        let first = text.offset_to_point(r.start).row;
        let last = if r.is_empty() { first } else { text.offset_to_point(r.end - 1).row };
        (first..=last).contains(&row)
    })
}

/// Opens the popup of change `index`, or closes it; the words the change put in place of others are marked meanwhile.
pub fn show_popup(view: &mut DocView, index: Option<usize>, cx: &mut Context<DocView>) {
    view.decor.popup = index;
    let hunk = index.and_then(|i| Some((view.decor.hunks.get(i)?, view.decor.gutter_ranges(cx).get(i)?.clone())));
    let words = match hunk {
        Some((h, range)) if h.kind == HunkKind::Modified => {
            let new = view.state.read(cx).text().slice(range.clone()).to_string();
            let words = crate::difftab::changed_words(&h.old_text, &new).1;
            words.into_iter().map(|r| range.start + r.start..range.start + r.end).collect()
        }
        _ => Vec::new(),
    };
    let color = theme::palette(cx).gutter_modified.opacity(0.35);
    let mark = |r| RangeDecoration::new(r).with_style(RangeDecorationStyle::Fill).with_color(color);
    view.decor.popup_words.set(words.into_iter().map(mark).collect(), cx);
    cx.notify();
}

pub fn goto_hunk(view: &mut DocView, index: usize, window: &mut Window, cx: &mut Context<DocView>) {
    let Some(range) = view.decor.gutter_ranges(cx).get(index).cloned() else { return };
    let at = view.state.read(cx).text().offset_to_position(range.start);
    view.state.update(cx, |s, cx| s.set_cursor_position(at, window, cx));
    show_popup(view, Some(index), cx);
}

pub fn rollback(view: &mut DocView, index: usize, window: &mut Window, cx: &mut Context<DocView>) {
    let Some(range) = view.decor.gutter_ranges(cx).get(index).cloned() else { return };
    let Some(hunk) = view.decor.hunks.get(index) else { return };
    if view.read_only {
        return;
    }
    let old = hunk.old_text.clone();
    show_popup(view, None, cx);
    view.state.update(cx, |s, cx| {
        s.set_selected_range(range, cx);
        s.replace(old, window, cx);
    });
}

/// The problem before or after the caret, wrapping round.
pub fn goto_problem(view: &mut DocView, forward: bool, window: &mut Window, cx: &mut Context<DocView>) {
    let caret = view.state.read(cx).cursor();
    let mut starts: Vec<usize> = view.diags.iter().map(|d| d.range.start).collect();
    starts.sort_unstable();
    let target = if forward {
        starts.iter().find(|s| **s > caret).or(starts.first())
    } else {
        starts.iter().rev().find(|s| **s < caret).or(starts.last())
    };
    let Some(&at) = target else { return };
    let at = view.state.read(cx).text().offset_to_position(at);
    view.state.update(cx, |s, cx| s.set_cursor_position(at, window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn run_targets_are_found_by_the_path_inside_the_project() {
        let rel = relative("/home/dev/src/demo/src/lib.rs".as_ref(), Some("/home/dev/src/demo".as_ref()));
        assert_eq!(rel, "src/lib.rs");
        let doc = "/// ```\n/// f();\n/// ```\npub fn f() {}\n";
        assert_eq!(targets::find(&rel, doc)[0].name, "f (line 1)");
        assert_eq!(relative("/x/a.rs".as_ref(), None), "/x/a.rs");
    }

    #[test]
    fn classes_and_the_methods_of_classes_are_asked_for_subtypes() {
        use ide_core::SymbolKind::{Class, Function, Interface, Method};
        assert!(wants_implementations(Class, None));
        assert!(wants_implementations(Method, Some(Class)));
        assert!(wants_implementations(Method, Some(Interface)));
        assert!(!wants_implementations(Function, None));
        assert!(!wants_implementations(Method, None));
    }

    #[test]
    fn an_impl_block_and_its_methods_are_asked_where_the_trait_declares_them() {
        use ide_core::{OutlineItem, Range, SymbolKind};
        let at = |l, c| Range { start: Pos::new(l, c), end: Pos::new(l, c + 1) };
        let item = |kind, name: &str, row, implements, children| OutlineItem {
            name: name.into(),
            detail: None,
            kind,
            range: at(row, 0),
            selection_range: at(row, 4),
            children,
            visibility: None,
            implements,
            self_type: None,
        };
        let method = item(SymbolKind::Method, "run", 1, None, vec![]);
        let inherent =
            item(SymbolKind::Class, "impl Foo", 5, None, vec![item(SymbolKind::Method, "x", 6, None, vec![])]);
        let block = item(SymbolKind::Class, "impl Run for Foo", 0, Some(at(0, 5)), vec![method]);
        let queries = impl_queries(&Outline::new(&[block, inherent]));
        assert_eq!(queries, vec![(0, Pos::new(0, 5), false), (1, Pos::new(1, 4), true)]);
    }

    #[test]
    fn a_deletion_leaves_the_kit_no_block_to_paint() {
        let p = theme::Palette::of(false);
        assert_eq!(gutter_color(&p, HunkKind::Deleted).a, 0.);
        assert_eq!(gutter_color(&p, HunkKind::Added), p.gutter_added);
        assert_eq!(gutter_color(&p, HunkKind::Modified), p.gutter_modified);
    }

    #[test]
    fn scan_pairs_nested_brackets_in_both_directions() {
        let none = |_: usize, _: usize| false;
        assert_eq!(scan("a(b)c) x".chars(), '(', ')', &none), Some((5, 1)));
        assert_eq!(scan("a(b)c) x".chars(), '[', ']', &none), None);
        assert_eq!(scan("x(a(b)".chars().rev(), ')', '(', &none), Some((4, 1)));
        assert_eq!(scan("a)b)".chars(), '(', ')', &|passed, _| passed == 1), Some((3, 1)));
    }

    #[test]
    fn occurrences_of_a_selection_are_capped() {
        assert_eq!(find_all("ab ab ab", "ab", 2), [0..2, 3..5]);
        assert!(find_all("abc", "", 5).is_empty());
    }
}
