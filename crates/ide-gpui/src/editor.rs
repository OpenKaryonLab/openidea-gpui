//! Editor tabs. One tab is one backend document; [`DocSync`] keeps its text and the editor's in step.

mod delimited;
pub use delimited::ToggleHeader;

use crate::backend::{Backend, BackendEvent};
use crate::breakpoints::{Breakpoints, RowEdit};
use crate::ctxpop::{self, Row};
use crate::debug;
use crate::deco_ui;
use crate::decor::{self, Decor};
use crate::difftab::DiffTab;
use crate::docsync::{DocSync, Replace, Request};
use crate::everywhere::SearchEverywhere;
use crate::groups::{Dir, Node};
use crate::hints::{self, Hints, Only};
use crate::icons;
use crate::lens::{self, Lens};
use crate::lsp::{
    self, ApplyQuickFix, ConvertJavaToKotlin, Diag, ExpandMacroRecursively, FindReferences, FormatDocument,
    GenerateCode, GotoImplementation, GotoRelated, GotoSuperMethod, GotoTypeDeclaration, Intel, IntelEvent,
    NextProblem, ParameterInfo, PrevProblem, Provider, QuickDocumentation, RefactorConstant, RefactorField,
    RefactorInline, RefactorInterface, RefactorMethod, RefactorMove, RefactorParameter, RefactorPullUp,
    RefactorPushDown, RefactorSafeDelete, RefactorSignature, RefactorSuperclass, RefactorThis, RefactorTypeAlias,
    RefactorVariable, RenameSymbol, ShowUsages,
};
use crate::nav::{History, Place, Visit, Visits};
use crate::prompt::{Choice, Level, Overlay, Prompt};
use crate::quick::OpenFile;
use crate::recovery::{self, BUSY, Found, QUIET, Recovery};
use crate::serial::Serial;
use crate::snippet::{self, Session};
use crate::theme::{self, metrics};
use crate::workspace::Services;
use gpui_kit::EntityInputHandler as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{
    Editor, EditorState, GoToDefinition, GutterColumn, IndentInline, InlayHint, InputEditsEvent, InputEvent,
    InputHitArea, OutdentInline, Position, RopeExt as _, TabSize, ToggleCodeActions,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{DocId, FileEdit, IdeEvent, Pos, Severity, WorkspaceEdit};
use ide_host::ops;
use ide_workspace::DocumentInfo;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Pause in typing after which a Rust file is saved for the external linter (Run external linter on the fly).
const IDLE_SAVE: Duration = Duration::from_millis(1000);

pub enum DocEvent {
    ShowDiff(PathBuf),
    /// The sources of a library class were found: open them at `Pos` and close the class tab (`from`).
    OpenSources {
        from: PathBuf,
        to: PathBuf,
        at: Pos,
    },
    /// Stage the change at these lines (first, count) of the file.
    StageHunk(PathBuf, u32, u32),
    /// Commit only this change.
    CommitHunk(Box<crate::git::ShownHunk>),
    Run(Box<ide_run::RunConfig>),
    Debug(Box<ide_run::RunConfig>),
    /// Run with Coverage.
    Coverage(Box<ide_run::RunConfig>),
    /// Run with Profiler.
    Profile(Box<ide_run::RunConfig>),
    /// The play icon of the request on this line of an `.http` file.
    HttpRequest(u32),
    /// Run a command of a Markdown file.
    Command(crate::mdcommands::Launch),
    /// The gutter icon of a request mapping was clicked.
    Endpoint(Box<ide_host::ops::routes::Endpoint>),
    /// Generate Request in HTTP Client on this URL.
    UrlRequest(String),
    /// Find Usages of the file itself: Show component usages.
    FileUsages,
    Saved,
    SaveFailed(String),
    /// An automatic save left the file alone: it changed on disk after this text was edited.
    SaveRefused,
    /// The text was written to this other file (Save As of a recovered file that no longer exists): open it there.
    SavedAs(PathBuf),
    /// The Java file of this view became this Kotlin file: open it in place of the view.
    Converted(PathBuf),
    Refactoring {
        id: u32,
        redo: bool,
        file_move: bool,
    },
    /// The host accepted an edit of this view: the other views of the document take it over.
    Acked {
        base_version: u32,
        version: u32,
        changes: ide_core::ChangeSet,
    },
}

impl EventEmitter<DocEvent> for DocView {}

/// The banner of a library class (`librarySources.ts`): where it comes from, and Download / Choose Sources.
#[derive(Clone, Default, Debug)]
pub struct Library {
    pub description: Option<String>,
    pub choose: bool,
    pub download: bool,
    pub busy: Option<ide_core::RequestId>,
    pub message: Option<&'static str>,
}

impl Library {
    /// The links of the banner, in the web's order: Cancel while a download runs, else Download and Choose.
    pub fn links(&self) -> Vec<&'static str> {
        if self.busy.is_some() {
            return vec!["Cancel"];
        }
        [(self.download, "Download Sources"), (self.choose, "Choose Sources\u{2026}")]
            .into_iter()
            .filter_map(|(on, label)| on.then_some(label))
            .collect()
    }
}

/// The last refactoring that changed this file, while the text is still what it left.
/// How breakpoints and bookmarks follow edits that come from the host.
enum Replaced {
    /// Another view of the document moved them already.
    Moved,
    /// A reload or refactoring of this text.
    Text(String),
}

/// What a second view tells its owner about edits the host has not taken.
#[derive(Clone, Copy, Default, PartialEq)]
enum Unsent {
    #[default]
    No,
    Sending,
    Failed,
}

#[derive(Clone, Copy)]
struct Refactor {
    id: u32,
    hash: u64,
    undone: bool,
    /// A file move of the Project tree (a rename that updated imports); it is undone, not redone.
    file_move: bool,
    /// The refactoring changed this editor's text: only then it left a history step to skip when the host undoes it.
    touched: bool,
}

/// Scrolls the caret line to the middle when it is outside the visible rows or near their edge.
fn reveal_caret(state: &mut EditorState, cx: &mut Context<EditorState>) {
    let at = state.text().offset_to_position(state.selected_range().start);
    let row = state
        .display_map()
        .buffer_pos_to_display_pos(gpui_kit::component::input::BufferPoint::new(
            at.line as usize,
            at.character as usize,
        ))
        .row;
    if let (Some(rows), Some(line)) = (state.visible_row_range(), state.line_height())
        && (row < rows.start + 5 || row + 5 > rows.end)
    {
        state.set_scroll_y_f64(-(row.saturating_sub(rows.len() / 2) as f64) * f64::from(line), cx);
    }
}

/// The language servers that run tsserver for TypeScript and JavaScript files.
pub const TYPESCRIPT_SERVERS: [&str; 2] = ["vtsls", "typescript-language-server"];

/// The notice of a read-only file (its permissions, an external library, outside the project).
const READ_ONLY: &str = "The file is read-only.";

/// How much of the analysis an editor shows (Configure Current File Analysis…).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Highlighting {
    /// Plain text.
    None,
    /// Syntax and semantic colours without problems.
    Syntax,
    #[default]
    All,
}

impl Highlighting {
    pub const ALL: [Highlighting; 3] = [Self::None, Self::Syntax, Self::All];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Syntax => "Syntax",
            Self::All => "All Problems",
        }
    }
}

pub struct DocView {
    delimited: delimited::State,
    pub sql_console: Option<Entity<crate::db::Console>>,
    pub blame: Entity<crate::blame::Blame>,
    pub path: PathBuf,
    /// The project folder the area was opened on: gutter runs name their file relative to it.
    pub root: Option<PathBuf>,
    pub doc: DocId,
    pub state: Entity<EditorState>,
    pub language: String,
    pub encoding: String,
    pub has_bom: bool,
    pub line_ending: String,
    pub read_only: bool,
    /// Why the editor cannot be typed in, when the file is not simply read-only by choice.
    note: Option<&'static str>,
    /// A library class opened from a language server: its origin and what the banner offers.
    pub library: Option<Library>,
    /// A Python manifest: what its requirements check found (`requirements.rs`).
    pub requirements: Option<Entity<crate::requirements::Requirements>>,
    /// A Maven or Gradle build file: whether it changed since the last reload.
    load_changes: Option<Entity<crate::loadchanges::LoadChanges>>,
    /// A Gemfile: its bundle's check and the locked versions (`bundler.rs`).
    pub bundle: Option<Entity<crate::bundler::Bundle>>,
    /// Counts edit events, so an answer to a question asked before an edit can tell the text moved.
    pub(crate) edits: u64,
    /// `edits` at the last save: a `go.mod` saved with edits since then may need `go mod tidy`.
    edits_at_save: u64,
    /// A `go.mod` was edited and saved since the last `go mod tidy`: its banner offers to run it.
    pub tidy_due: bool,
    /// The actions on save still to run before the file is written; `None` when no save is under way.
    save_steps: Option<Vec<SaveStep>>,
    /// `edits` when the last action on save was asked for: its answer is dropped if the text moved since.
    step_at: u64,
    pub(crate) pasted: Option<crate::importpaste::Pasted>,
    /// The conversion callback owns the transition from the Java tab to the Kotlin tab.
    pub(crate) converting_to_kotlin: bool,
    pub hier: Option<crate::pullup::Dialog>,
    pub sig: Option<crate::javadlg::SignatureCard>,
    pub iface: Option<crate::javadlg::InterfaceCard>,
    /// Move of a Python module's top-level elements (`pymove.rs`).
    pub moving: Option<crate::pymove::MoveCard>,
    pub intro: Option<crate::javadlg::IntroduceCard>,
    pub chooser: Option<crate::memberchooser::Chooser>,
    pub(crate) cpp: crate::cppcode::State,
    pub(crate) fields: Option<crate::fieldchooser::FieldChooser>,
    /// The file changed (`Some(false)`) or vanished (`Some(true)`) on disk under unsaved edits.
    pub conflict: Option<bool>,
    /// Recovered unsaved text of a file that no longer exists on disk.
    pub gone: bool,
    sync: DocSync,
    /// The connection to the project's machine is gone: nothing is sent, the document may be another one there.
    offline: bool,
    /// The connection is back and the file is being opened again: a save waits for that.
    reopening: bool,
    pub(crate) provider: Option<Rc<Provider>>,
    /// Newer versions of the dependencies of a Gradle script or version catalog.
    pub updates: crate::depupdates::Updates,
    /// The check of the names a pydantic `field_validator` lists.
    pub pydantic: crate::pydantic::Check,
    pub csharp_unused: crate::csharpunused::Check,
    pub httpjson: Option<Task<()>>,
    pub workflow_needs: Option<Task<()>>,
    pub editorconfig: Option<Task<()>>,
    pub pomdup: crate::pomdup::Check,
    pub cucumber: crate::cucumber::Check,
    /// The tab stops of the snippet just inserted, while the user walks them.
    pub(crate) snippet: Option<Session>,
    /// The `{{ end }}`s added to a Go template that are still as they were written.
    pub(crate) added_ends: Vec<crate::goblocks::AddedEnd>,
    /// The one of the edit whose change event has not come yet.
    pub(crate) pending_end: Option<crate::goblocks::AddedEnd>,
    /// Whether the completion list was open at the last frame: the kit closes it before the Escape key reaches us.
    list_open: bool,
    /// Edits of the snippet's mirrors still to come back through `on_edits`.
    mirrored: usize,
    /// The next edits come from the host, not from typing here.
    replaced: Option<Replaced>,
    hints: Hints,
    /// The newer-version check of a `Cargo.toml`.
    manifest: Option<crate::manifest::Check>,
    pub(crate) diags: Vec<Diag>,
    /// The widget's counts of `diags`, set when they are replaced.
    pub(crate) inspections: [usize; 4],
    highlighting: Highlighting,
    /// The file was opened without a highlighter (a large one): it stays without.
    plain: bool,
    /// Edited rows since each producer's last report. A newline change affects all rows below it.
    touched: HashMap<String, Vec<(usize, usize)>>,
    pub(crate) grown: Vec<Vec<crate::actions::Sel>>,
    pub(crate) chord: crate::carets::Chord,
    pub(crate) block: Option<crate::carets::Block>,
    pub tab_size: usize,
    pub margin_column: u32,
    pub indent: crate::indent::Indent,
    format_indent: crate::indent::Indent,
    /// What the indent is worked out from besides the settings: the language's convention, the
    /// file's EditorConfig and the indent detected in its text when it opened.
    format_inputs: (
        Option<(usize, bool)>,
        Option<ide_workspace::editorconfig::EditorConfigProps>,
        Option<crate::indent::Detected>,
    ),
    pub find: crate::find::Find,
    refactor: Option<Refactor>,
    host_undo: bool,
    /// F1 or ctrl-J asked for the hover: the diagnostic goes into it (the pointer gets the kit's popover instead).
    pub(crate) key_hover: bool,
    plain_tab: bool,
    away: u64,
    /// Where a Kotlin call that takes arguments was accepted: the caret goes inside the `()` the server inserts there.
    pub(crate) call_inside: Option<usize>,
    pub(crate) quick: crate::quickdoc::QuickDoc,
    pub(crate) token_panel: bool,
    /// Expand Macro Recursively's popup.
    pub macros: crate::macroexp::MacroPopup,
    pub(crate) rename: Option<crate::rename::Session>,
    pub(crate) rename_old: Option<(String, usize)>,
    pub(crate) rename_marks: gpui_kit::component::input::RangeDecorationCollection,
    /// The import block folds once, when the parser has found the folds.
    fold_open: bool,
    pub decor: Decor,
    pub(crate) plugin_marks: crate::plugins::decorations::Marks,
    pub(crate) tab_title: crate::plugins::tabtitles::TabTitle,
    /// What the plugin's gutter icon under the pointer means: where the pointer came over it, its row and slot.
    pub(crate) marker_tip: Option<(Point<Pixels>, usize, usize, String)>,
    pub lens: Lens,
    jumped: bool,
    pub(crate) menu: Option<crate::ctxmenu::Menu>,
    pub(crate) surround: Option<crate::tplui::Surround>,
    /// What a smart key just typed, until the next key.
    pub(crate) added: Option<crate::smartkeys::Added>,
    /// What Find Next steps through after Find Usages in File.
    pub(crate) usages: Option<crate::fileusages::Usages>,
    focus_pending: bool,
    /// First row to scroll to once the editor has been laid out (a restored session).
    pending_top: Option<usize>,
    /// A jump scrolled by the last layout, which a tool window opened since may have made too tall.
    reveal_pending: bool,
    pub(crate) overlay: Entity<Overlay>,
    pub(crate) intel: Entity<Intel>,
    breakpoints: Entity<Breakpoints>,
    pub(crate) bookmarks: Entity<crate::bookmarks::Bookmarks>,
    backend_dirty: bool,
    pub(crate) features: FontFeatures,
    /// Names this view's requests among those of the other views of the same document.
    client: u64,
    /// Set on a second view of a document: the view that owns recovery, saving and closing.
    owner: Option<WeakEntity<DocView>>,
    /// Versions of patches that come from a sibling view; they stay out of the undo history.
    quiet: Vec<u32>,
    /// Set while this view has edits the host has not acknowledged; the owner reads it through `siblings`.
    unsent: Rc<Cell<Unsent>>,
    siblings: Vec<std::rc::Weak<Cell<Unsent>>>,
    save_wanted: bool,
    /// The wanted save is automatic: it does not overwrite a file that changed on disk.
    save_auto: bool,
    /// The wanted automatic save is the idle one: it skips the actions on save so the text stays as typed.
    save_idle: bool,
    /// Runs the idle save of a Rust file; a new edit or an explicit save drops it.
    idle_task: Option<Task<()>>,
    /// The next edit event is the editor's own (restored text): it does not start the pause.
    idle_skip: bool,
    /// The file changed on disk, and the host refused an idle save or the user kept this text: no more until an explicit
    /// save or a reload.
    idle_refused: bool,
    saving: bool,
    typed: Option<TypedFormat>,
    /// Saves started on this document (owner views only).
    saves: u32,
    reload_wanted: bool,
    /// Backend events that arrived while an input method was composing, in order.
    held: Vec<BackendEvent>,
    watching: Option<Task<()>>,
    pub(crate) backend: Backend,
    recovery: Recovery,
    /// Hash of the disk text the buffer is based on, when known.
    base: Option<u64>,
    save_base: Option<u64>,
    rec_first: Option<Instant>,
    rec_last: Instant,
    rec_task: Option<Task<()>>,
    related_task: Option<Task<()>>,
    /// The user threw the unsaved text away: nothing is written until they type again.
    discarded: bool,
    _subscriptions: Vec<Subscription>,
}

/// Sets the squiggles of `state` to `diags` (typos aside), ranges in its current text.
pub(crate) fn show_diags(state: &Entity<EditorState>, diags: Vec<lsp::Diag>, cx: &mut App) {
    state.update(cx, |state, cx| {
        let text = state.text().clone();
        let Some(set) = state.diagnostics_mut() else { return };
        set.reset(&text);
        for d in diags.into_iter().filter(|d| !d.typo) {
            let (start, end) = (text.offset_to_position(d.range.start), text.offset_to_position(d.range.end));
            let severity = match d.severity {
                Severity::Error => lsp_types::DiagnosticSeverity::ERROR,
                Severity::Warning => lsp_types::DiagnosticSeverity::WARNING,
                Severity::Info => lsp_types::DiagnosticSeverity::INFORMATION,
                Severity::Hint => lsp_types::DiagnosticSeverity::HINT,
            };
            set.push(lsp_types::Diagnostic {
                range: lsp_types::Range::new(start, end),
                severity: Some(severity),
                message: d.message,
                ..Default::default()
            });
        }
        cx.notify();
    });
}

impl DocView {
    /// The `\u{2026}` chip of a folded block, in the colour of the current theme.
    fn fold_chip(state: &Entity<EditorState>, tints: &decor::FoldTints, cx: &mut App) {
        let (chip, tints) = (theme::palette(cx).fold_placeholder, tints.clone());
        state.update(cx, |state, cx| {
            state.set_fold_placeholder_renderer(
                Some(Rc::new(move |line| {
                    let chip = tints.borrow().get(&line).copied().unwrap_or(chip);
                    div().mx(px(4.)).px(px(4.)).rounded(px(4.)).bg(chip).child("\u{2026}").into_any_element()
                })),
                cx,
            );
        });
    }

    fn new(
        info: DocumentInfo,
        overlay: Entity<Overlay>,
        services: Services,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Services { backend, intel, breakpoints, bookmarks, debugger, recovery, requirements, load_changes } =
            services;
        let plain = info.too_large || info.large;
        bookmarks.update(cx, |b, cx| b.settle_text(&info.path, || info.text.to_string(), cx));
        let language = info.language.0.clone();
        let language_id = language.clone();
        let settings = backend.effective();
        let grammar = crate::syntax::grammar_of(&backend.host, &language);
        crate::indent::install_editing(&backend.host, &language, &grammar, cx);
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .line_number(true)
                .gutter_order(theme::GUTTER_ORDER)
                .folding(!plain)
                .searchable(false)
                .default_value(info.text.clone());
            if !plain {
                state = state.language(grammar);
                if let Some(factory) = crate::templatehl::factory(&language) {
                    state.set_highlighter_factory(factory, cx);
                }
            }
            state
        });
        crate::viewopts::reapply(&state, &info.path, plain, &settings, window, cx);
        crate::rainbow::set_look(crate::rainbow::Look::of(&settings), cx);
        let features = theme::code_features(settings.editor.ligatures);
        let known = crate::indent::convention(&backend.host, &language);
        let detected = crate::indent::detect(&info.text);
        let indent = crate::indent::effective(&settings, &language, known, info.editorconfig.as_ref(), detected);
        let format_indent = crate::indent::effective(&settings, &language, known, info.editorconfig.as_ref(), None);
        state.update(cx, |state, cx| {
            state.set_tab_size(TabSize { tab_size: indent.width(), hard_tabs: !indent.insert_spaces }, cx);
        });
        if info.read_only || info.too_large {
            state.update(cx, |state, cx| state.set_readonly(true, cx));
        }
        let python = language == "python";
        let mut hints = Hints::new();
        hints.cron = matches!(&*language, "java" | "kotlin");
        let provider = (!plain).then(|| {
            Provider::new(cx.weak_entity(), info.id, python, backend.clone(), intel.clone(), debugger.clone())
        });
        if let Some(provider) = &provider {
            let weak = cx.weak_entity();
            state.update(cx, |state, _| {
                provider.install(state);
                Hints::install(provider, hints.answer(), state);
                crate::pomdup::Fix::install(weak.clone(), &info.path, state);
                crate::cucumber::Fix::install(weak.clone(), &info.path, state);
                if crate::depupdates::applies(&info.path) {
                    crate::depupdates::Fix::install(weak, state);
                }
            });
        }
        let requirements = (provider.is_some() && crate::requirements::is_manifest(&info.path)).then_some(requirements);
        if let Some(r) = &requirements {
            let fixes = crate::requirements::Fixes {
                requirements: r.clone(),
                path: info.path.to_path_buf(),
                view: cx.weak_entity(),
            };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(fixes)));
        }
        if provider.is_some() && crate::pyintent::applies(&info.path) {
            let intentions = crate::pyintent::Intentions {
                backend: backend.clone(),
                intel: intel.clone(),
                path: info.path.to_path_buf(),
                view: cx.weak_entity(),
            };
            // Ahead of the servers' actions, as PyCharm lists Create function before a suppression comment.
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.insert(0, Rc::new(intentions)));
        }
        if provider.is_some() && crate::pyintent::applies(&info.path) {
            let fixes = crate::pyinstall::Fixes {
                backend: backend.clone(),
                intel: intel.clone(),
                path: info.path.to_path_buf(),
                view: cx.weak_entity(),
            };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.insert(0, Rc::new(fixes)));
        }
        if provider.is_some() && crate::javaintent::applies(&info.path) {
            let strings = crate::javaintent::Strings { backend: backend.clone(), view: cx.weak_entity() };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(strings)));
        }
        if provider.is_some() && !info.read_only && crate::cssintent::applies(&language) {
            let intentions = crate::cssintent::Intentions { language: language.to_string() };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(intentions)));
        }
        if let Some(provider) = provider.clone().filter(|_| !info.read_only && crate::schemafix::applies(&language)) {
            let fixes = crate::schemafix::Fixes {
                provider,
                intel: intel.clone(),
                path: info.path.to_path_buf(),
                language: language.to_string(),
                view: cx.weak_entity(),
            };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(fixes)));
        }
        if provider.is_some() && !info.read_only && language == "http" {
            let separate = crate::httpintent::Separate { indent: indent.unit() };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(separate)));
        }
        if provider.is_some() && crate::httpintent::has_urls(&language) {
            let request = crate::httpintent::UrlRequest {
                backend: backend.clone(),
                view: cx.weak_entity(),
                language: language.clone(),
            };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(request)));
        }
        if provider.is_some() && language == "php" {
            let intentions = crate::phpintent::Intentions { backend: backend.clone() };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(intentions)));
        }
        if provider.is_some() && crate::services::image::PullIntention::applies(&info.path) {
            let pull = crate::services::image::PullIntention { path: info.path.to_path_buf() };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(pull)));
        }
        if let Some(provider) = provider.as_ref().filter(|_| crate::intentions::supported(&backend, &language)) {
            let intentions = crate::intentions::Intentions {
                backend: backend.clone(),
                language: language.to_string(),
                provider: provider.clone(),
                view: cx.weak_entity(),
            };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(intentions)));
        }
        if let Some(provider) = provider.as_ref().filter(|_| crate::manifest::is_manifest(&info.path)) {
            provider.cargo_manifest.set(!info.read_only);
            if !info.read_only {
                let toggle = crate::cargofeatures::Toggle { view: cx.weak_entity() };
                let specification = crate::intentions::Intentions {
                    backend: backend.clone(),
                    language: crate::langactions::CARGO.to_owned(),
                    provider: provider.clone(),
                    view: cx.weak_entity(),
                };
                state.update(cx, |state, _| {
                    let providers = &mut state.lsp_mut().code_action_providers;
                    providers.push(Rc::new(toggle));
                    providers.push(Rc::new(specification));
                });
            }
        }
        if let Some(provider) = provider.as_ref().filter(|_| crate::pomcomplete::is_pom(&info.path)) {
            provider.pom.set(!info.read_only);
        }
        if let Some(provider) = &provider {
            provider.rust.set(language == "rust" && !info.read_only);
        }
        let manifest = (provider.is_some()
            && !info.read_only
            && (crate::manifest::is_manifest(&info.path)
                || info.path.file_name().is_some_and(|name| name == "Pipfile")))
        .then(|| {
            crate::pydantic::track(info.path.to_path_buf(), crate::manifest::PRODUCER, intel.clone(), cx);
            crate::manifest::Check::default()
        });
        if provider.is_some() && crate::pydantic::applies(&info.path) {
            crate::pydantic::track(info.path.to_path_buf(), crate::pydantic::PRODUCER, intel.clone(), cx);
        }
        if provider.is_some() && crate::csharpunused::applies(&info.path) {
            crate::pydantic::track(info.path.to_path_buf(), crate::csharpunused::PRODUCER, intel.clone(), cx);
        }
        if crate::editorconfig::applies(&info.path) {
            for producer in crate::editorconfig::PRODUCERS {
                crate::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
            }
            if provider.is_some() && !info.read_only {
                let fixes = crate::editorconfig::Fixes { backend: backend.clone() };
                state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(fixes)));
            }
        }
        if crate::httpjson::applies(&info.path) {
            crate::pydantic::track(info.path.to_path_buf(), crate::httpjson::PRODUCER, intel.clone(), cx);
        }
        if crate::workflowneeds::applies(&info.path) {
            for producer in [crate::workflowneeds::UNDEFINED, crate::workflowneeds::CYCLIC] {
                crate::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
            }
        }
        if crate::pomdup::is_xml(&info.path) {
            crate::pydantic::track(info.path.to_path_buf(), crate::pomdup::PRODUCER, intel.clone(), cx);
        }
        if crate::cucumber::is_feature(&info.path) {
            crate::pydantic::track(info.path.to_path_buf(), crate::cucumber::PRODUCER, intel.clone(), cx);
        }
        let find = crate::find::Find::new(&state, window, cx);
        let rename_marks = crate::rename::new_marks(&state, cx);
        let path = info.path.to_path_buf();
        let mut decor = state.update(cx, Decor::new);
        Self::fold_chip(&state, &decor.fold_tints, cx);
        decor.look = crate::rainbow::Look::of(&settings);
        let plugin_marks = state.update(cx, crate::plugins::decorations::Marks::new);
        let lens = Lens::default();
        if provider.is_some() {
            state.update(cx, |state, cx| lens.install(state, cx));
        }
        state.update(cx, |state, cx| {
            debug::install_gutter(
                state,
                path,
                breakpoints.clone(),
                bookmarks.clone(),
                debugger.clone(),
                decor.marks.clone(),
                &language,
                cx,
            )
        });
        let events = backend.events.clone();
        let bundle = crate::bundler::is_gemfile(&info.path)
            .then(|| cx.new(|cx| crate::bundler::Bundle::new(backend.clone(), info.path.to_path_buf(), cx)));
        let mut subscriptions = vec![
            cx.observe(&breakpoints, |this, _, cx| this.state.update(cx, |_, cx| cx.notify())),
            cx.observe(&bookmarks, |this, _, cx| this.state.update(cx, |_, cx| cx.notify())),
            cx.observe(&debugger, |this, _, cx| this.state.update(cx, |_, cx| cx.notify())),
            cx.subscribe_in(&intel, window, |this, _, event: &IntelEvent, window, cx| {
                if let IntelEvent::Diagnostics(path, source) = event
                    && *path == this.path
                {
                    if let Some(source) = source {
                        this.touched.remove(source);
                    }
                    this.refresh_diags(cx);
                }
                if matches!(event, IntelEvent::Ready) {
                    this.ask_again(window, cx);
                }
                if matches!(event, IntelEvent::Cucumber) {
                    crate::cucumber::schedule(this, false, cx);
                }
            }),
            cx.subscribe_in(&state, window, |this, _, event: &InputEditsEvent, window, cx| {
                this.on_edits(event, window, cx)
            }),
            cx.subscribe_in(&state, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::Typed(text) = event
                    && let Some(ch) = match text.as_str() {
                        ";" => Some(';'),
                        "}" => Some('}'),
                        _ => None,
                    }
                {
                    this.format_typed(ch, window, cx);
                }
                if let InputEvent::Typed(text) = event {
                    crate::smartkeys::typed(this, text.as_str(), window, cx);
                }
                if matches!(event, InputEvent::Typed(text) if text.as_str() == "/") {
                    this.document_typed(window, cx);
                }
                if matches!(event, InputEvent::Typed(text) if text.as_str() == "#") {
                    this.hash_typed(window, cx);
                }
                if let (InputEvent::CompletionAccepted(data), Some(p)) = (event, &this.provider) {
                    let calls = p.accepted(data.as_ref().and_then(|d| d.as_u64()).map(|n| n as usize), cx);
                    this.call_inside = calls.then(|| this.state.read(cx).cursor());
                }
            }),
            cx.subscribe_in(&events, window, |this, _, event: &BackendEvent, window, cx| {
                this.on_backend(event, window, cx)
            }),
            cx.observe(&state, |this, _, cx| {
                this.drop_stale_typed(cx);
                cx.notify()
            }),
            cx.observe_global::<gpui_kit::component::Theme>(|this, cx| {
                Self::fold_chip(&this.state, &this.decor.fold_tints, cx);
                this.plugin_marks.paint(cx);
                this.show_plugin_messages(cx);
            }),
            crate::plugins::decorations::observe(cx, |this, cx| this.load_plugin_marks(cx)),
        ];
        let load_changes = crate::loadchanges::applies(&info.path).then_some(load_changes);
        subscriptions.extend(load_changes.as_ref().map(|l| cx.observe(l, |_, _, cx| cx.notify())));
        if let Some(r) = &requirements {
            subscriptions.push(
                cx.subscribe(r, |this, _, _: &crate::requirements::RequirementsEvent, cx| this.check_requirements(cx)),
            );
            subscriptions.push(cx.observe(r, |_, _, cx| cx.notify()));
        }
        let interpreters = intel.read(cx).interpreters.clone().filter(|_| crate::pyintent::applies(&info.path));
        if let Some(python) = interpreters.and_then(|p| p.upgrade()) {
            subscriptions.push(cx.observe(&python, |_, _, cx| cx.notify()));
        }
        if let Some(b) = &bundle {
            subscriptions.push(cx.observe(b, |this, _, cx| this.show_locked_versions(cx)));
            subscriptions.push(cx.subscribe(b, |this, _, event: &crate::bundler::BundleEvent, cx| match event {
                crate::bundler::BundleEvent::Failed(text) => this.say(Level::Error, text.clone(), cx),
            }));
        }
        let blame =
            cx.new(|cx| crate::blame::Blame::new(info.path.to_path_buf(), info.id, state.clone(), backend.clone(), cx));
        let mut this = Self {
            fields: None,
            blame,
            plugin_marks,
            tab_title: Default::default(),
            marker_tip: None,
            sql_console: None,
            delimited: delimited::State::load(&info.path, &backend.dirs.data),
            path: info.path.to_path_buf(),
            root: None,
            doc: info.id,
            state,
            language,
            encoding: info.encoding,
            has_bom: info.has_bom,
            line_ending: info.line_ending.name().to_owned(),
            read_only: info.read_only || info.too_large,
            library: None,
            requirements,
            load_changes,
            bundle,
            edits: 0,
            edits_at_save: 0,
            tidy_due: false,
            save_steps: None,
            step_at: 0,
            pasted: None,
            converting_to_kotlin: false,
            hier: None,
            cpp: Default::default(),
            sig: None,
            intro: None,
            iface: None,
            moving: None,
            chooser: None,
            note: if info.too_large {
                Some("The file is too large: editing and code insight are disabled.")
            } else if info.read_only {
                Some(if info.text.is_empty() {
                    "This file appears to be binary and is shown read-only."
                } else {
                    READ_ONLY
                })
            } else if info.large {
                Some("The file is large: code insight is disabled.")
            } else {
                None
            },
            conflict: None,
            gone: false,
            sync: DocSync::new(&info.text, info.version),
            provider,
            updates: Default::default(),
            pydantic: Default::default(),
            csharp_unused: Default::default(),
            httpjson: None,
            workflow_needs: None,
            editorconfig: None,
            pomdup: Default::default(),
            cucumber: Default::default(),
            snippet: None,
            added_ends: Vec::new(),
            pending_end: None,
            list_open: false,
            mirrored: 0,
            replaced: None,
            hints,
            manifest,
            diags: Vec::new(),
            inspections: [0; 4],
            highlighting: Highlighting::All,
            plain: false,
            touched: HashMap::new(),
            grown: Vec::new(),
            chord: Default::default(),
            block: None,
            tab_size: indent.tab_size,
            margin_column: Backend::hard_wrap_of(&settings, &language_id),
            indent,
            format_indent,
            format_inputs: (known, info.editorconfig.clone(), detected),
            find,
            refactor: None,
            host_undo: false,
            key_hover: false,
            plain_tab: false,
            away: 0,
            call_inside: None,
            quick: Default::default(),
            token_panel: false,
            macros: Default::default(),
            rename: None,
            rename_old: None,
            rename_marks,
            fold_open: !plain,
            decor,
            lens,
            jumped: false,
            menu: None,
            surround: None,
            added: None,
            usages: None,
            focus_pending: true,
            pending_top: None,
            reveal_pending: false,
            overlay,
            intel,
            breakpoints: breakpoints.clone(),
            bookmarks: bookmarks.clone(),
            backend_dirty: info.dirty,
            features,
            client: cx.entity_id().as_u64(),
            owner: None,
            quiet: Vec::new(),
            unsent: Rc::default(),
            offline: false,
            reopening: false,
            siblings: Vec::new(),
            save_wanted: false,
            save_auto: false,
            save_idle: false,
            idle_task: None,
            idle_skip: false,
            idle_refused: false,
            saving: false,
            typed: None,
            saves: 0,
            reload_wanted: false,
            held: Vec::new(),
            watching: None,
            backend,
            recovery,
            base: (!info.dirty).then(|| recovery::hash(&info.text)),
            save_base: None,
            rec_first: None,
            rec_last: Instant::now(),
            rec_task: None,
            related_task: None,
            discarded: false,
            _subscriptions: subscriptions,
        };
        this.refresh_diags(cx);
        this.load_plugin_marks(cx);
        decor::open(&mut this, cx);
        crate::depupdates::schedule(&mut this, true, cx);
        crate::pydantic::schedule(&mut this, true, cx);
        crate::csharpunused::schedule(&mut this, cx);
        crate::httpjson::schedule(&mut this, true, cx);
        crate::workflowneeds::schedule(&mut this, true, cx);
        crate::editorconfig::schedule(&mut this, true, cx);
        crate::pomdup::schedule(&mut this, true, cx);
        crate::cucumber::schedule(&mut this, true, cx);
        this.ktlint_check(cx);
        this.check_requirements(cx);
        // The file may have its lost lines again since it was last open.
        this.move_marks(None, cx);
        this
    }

    /// A second view of the document `owner` holds: its own caret, selection and scroll, edits shared through the host.
    pub(crate) fn new_sibling(
        info: DocumentInfo,
        owner: &Entity<DocView>,
        overlay: Entity<Overlay>,
        services: Services,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(info, overlay, services, window, cx);
        this.owner = Some(owner.downgrade());
        cx.observe(owner, |this, _, cx| this.drop_stale_typed(cx)).detach();
        this.focus_pending = false;
        this
    }

    /// An edit another view of the document got accepted: take it over without recording it in the undo history.
    pub(crate) fn sibling_patch(
        &mut self,
        base_version: u32,
        version: u32,
        changes: ide_core::ChangeSet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quiet.push(version);
        let event = BackendEvent::Ide(IdeEvent::DocPatched {
            doc: self.doc,
            base_version,
            version,
            changes: changes.changes,
            workspace_edit: false,
        });
        if self.state.read(cx).is_composing() || !self.held.is_empty() {
            self.held.push(event);
            return self.watch_composition(window, cx);
        }
        self.apply_backend(&event, window, cx);
    }

    pub(crate) fn sync_version(&self) -> u32 {
        self.sync.version()
    }

    /// `Some(true)`: the host holds exactly the editor's `len` bytes; `Some(false)`: still on its way;
    /// `None`: the text moved on, or edits cannot reach the host.
    pub fn sync_state(&self, len: usize) -> Option<bool> {
        (self.sync.len_bytes() == len && self.sync.failure().is_none()).then(|| self.sync.is_idle())
    }

    /// The length of the text the host is being brought to.
    pub fn sync_len(&self) -> usize {
        self.sync.len_bytes()
    }

    /// The server became ready: lookups that ran while it started are repeated.
    fn ask_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.provider.clone() else { return };
        let state = self.state.clone();
        self.hints.lookup_inlay(&provider, &state, hints::INLAY_DELAY, hints::INLAY_RETRIES, cx);
        lens::later(self, lens::AFTER, cx);
        state.update(cx, |s, cx| s.refresh_semantic_tokens(window, cx));
    }

    /// The quick documentation window: whether it is pinned, and its text.
    pub fn quick_doc(&self) -> Option<(bool, String)> {
        self.quick.text()
    }

    /// The import statement Quick Documentation offers to copy.
    pub fn quick_doc_import(&self) -> Option<&str> {
        self.quick.extra().0
    }

    pub fn quick_doc_coloured(&self) -> usize {
        self.quick.coloured()
    }

    pub(crate) fn provider(&self) -> Option<Rc<Provider>> {
        self.provider.clone()
    }

    /// The version Gemfile.lock resolved, after each `gem` line of a Gemfile.
    fn show_locked_versions(&mut self, cx: &mut Context<Self>) {
        let Some(check) = self.bundle.as_ref().and_then(|b| b.read(cx).check().cloned()) else { return };
        let state = self.state.clone();
        let text = state.read(cx).text().clone();
        let values: Vec<gpui_kit::component::input::InlayHint> =
            crate::bundler::line_versions(&text.to_string(), &check.locked)
                .into_iter()
                .filter(|(row, _)| (*row as usize) < text.lines_len())
                .map(|(row, version)| gpui_kit::component::input::InlayHint {
                    offset: text.line_end_offset(row as usize),
                    label: format!(" {version}").into(),
                    color: None,
                })
                .collect();
        self.hints_mut().set_values(values, &state, cx);
    }

    fn load_plugin_marks(&mut self, cx: &mut Context<Self>) {
        let (path, state) = (self.path.clone(), self.state.clone());
        self.plugin_marks.load(&path, &state, cx);
        self.show_plugin_messages(cx);
    }

    /// The byte ranges plugins marked.
    pub fn plugin_marked(&self) -> Vec<std::ops::Range<usize>> {
        self.plugin_marks.ranges()
    }

    /// The labels plugins put over the text, as they were painted last.
    pub fn drawn_plugin_labels(&self) -> Vec<crate::plugins::decorations::DrawnLabel> {
        self.plugin_marks.drawn_labels()
    }

    fn plugin_labels(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        self.plugin_marks.has_labels().then(|| self.plugin_marks.paint_labels(&self.state, cx))
    }

    /// The byte ranges plugins coloured from the syntax tree.
    pub fn plugin_coloured(&self, cx: &App) -> Vec<std::ops::Range<usize>> {
        self.plugin_marks.coloured(cx)
    }

    fn show_plugin_messages(&mut self, cx: &mut Context<Self>) {
        let state = self.state.clone();
        let messages = self.plugin_marks.messages(state.read(cx).text(), cx);
        self.hints.set_plugins(messages, &state, cx);
    }

    pub fn hints(&self) -> &Hints {
        &self.hints
    }

    pub fn hints_mut(&mut self) -> &mut Hints {
        &mut self.hints
    }

    /// Shows `label` after the end of each 0-based line of `values` (painted, not in the buffer); empty clears them.
    pub fn set_debug_values(&mut self, values: Vec<(u32, String)>, cx: &mut Context<Self>) {
        if values.is_empty() && !self.hints.has_values() {
            return;
        }
        let state = self.state.clone();
        let text = state.read(cx).text().to_string();
        let mut ends = Vec::new();
        let mut at = 0;
        for line in text.split('\n') {
            ends.push(at + line.trim_end_matches('\r').len());
            at += line.len() + 1;
        }
        let hints = values
            .into_iter()
            .filter_map(|(line, label)| {
                Some(InlayHint { offset: *ends.get(line as usize)?, label: label.into(), color: None })
            })
            .collect();
        self.hints.set_values(hints, &state, cx);
    }

    /// The messages of the diagnostics that cover `offset`, for the hover popup.
    pub fn diagnostics_at(&self, offset: usize) -> Vec<String> {
        let covers = |d: &&Diag| d.range.start <= offset && offset < d.range.end.max(d.range.start + 1);
        self.diags.iter().filter(covers).map(|d| d.message.clone()).collect()
    }

    pub fn note(&self) -> Option<&'static str> {
        self.note
    }

    pub fn sync_failure(&self) -> Option<&str> {
        self.sync.failure()
    }

    /// The indent Reformat Code asks the formatter for: the Code Style settings of the language.
    pub fn format_indent(&self) -> crate::indent::Indent {
        self.format_indent
    }

    pub fn diagnostics_shown(&self, cx: &App) -> usize {
        self.state.read(cx).diagnostics().map_or(0, |d| d.len())
    }

    pub fn request_focus(&mut self, cx: &mut Context<Self>) {
        self.focus_pending = true;
        cx.notify();
    }

    /// The highlighting level of this editor; it is not saved.
    pub fn highlighting(&self) -> Highlighting {
        self.highlighting
    }

    pub fn set_highlighting(&mut self, level: Highlighting, window: &mut Window, cx: &mut Context<Self>) {
        let was = std::mem::replace(&mut self.highlighting, level);
        if was == level {
            return;
        }
        if (was == Highlighting::None) != (level == Highlighting::None) {
            if level == Highlighting::None {
                self.plain = self.state.read(cx).language_name().is_empty();
            }
            if !self.plain {
                let grammar = match level {
                    Highlighting::None => "text".into(),
                    _ => crate::syntax::grammar_of(&self.backend.host, &self.language),
                };
                self.state.update(cx, |s, cx| s.set_highlighter(grammar, cx));
            }
            self.state.update(cx, |s, cx| s.refresh_semantic_tokens(window, cx));
        }
        self.refresh_diags(cx);
        cx.notify();
    }

    fn refresh_diags(&mut self, cx: &mut Context<Self>) {
        let mut items = self.intel.read(cx).diagnostics_for(&self.path);
        if self.highlighting != Highlighting::All {
            items.clear();
        }
        // The host analysed the text it held; with edits still on their way the columns can be a few off until it reports again.
        self.diags = lsp::diags_in(self.state.read(cx).text(), &items);
        self.diags.extend(crate::depupdates::diags(&self.updates));
        self.inspections = deco_ui::inspection_counts(&self.diags);
        let inset = deco_ui::inspection_inset(self.inspections, !self.diags.is_empty());
        self.state.update(cx, |s, _| s.set_corner_inset(inset));
        self.push_diags(cx);
        decor::stripe(self, cx);
        crate::importpaste::published(self, cx);
    }

    /// Whether a problem the host reported at `line` still sits there: no edit since touched that line or changed the line count above it.
    pub(crate) fn diagnostic_current(&self, line: u32, source: Option<&str>) -> bool {
        let touched =
            |parts: &Vec<(usize, usize)>| parts.iter().any(|&(first, last)| (first..=last).contains(&(line as usize)));
        match source {
            Some(source) => !self.touched.get(source).is_some_and(touched),
            None => !self.touched.values().any(touched),
        }
    }

    pub(crate) fn has_stale_reports(&self) -> bool {
        !self.touched.is_empty()
    }

    pub(crate) fn fixes_current(&self, pos: ide_core::Pos, cx: &App) -> bool {
        if self.diagnostic_current(pos.line, None) {
            return true;
        }
        let mut line_current = false;
        let mut exact = None;
        for (source, d) in self.intel.read(cx).reports(&self.path) {
            if d.range.start.line == pos.line {
                let current = self.diagnostic_current(pos.line, Some(source));
                line_current |= current;
                if d.range.start == pos {
                    *exact.get_or_insert(false) |= current;
                }
            }
        }
        exact.unwrap_or(line_current)
    }

    fn push_diags(&mut self, cx: &mut Context<Self>) {
        show_diags(&self.state, self.diags.clone(), cx);
    }

    /// Runs `call` on the host once it holds the editor's text, then hands the answer to `done`.
    pub(crate) fn ask<T, F>(
        &mut self,
        call: impl FnOnce(std::sync::Arc<ide_host::Host>, std::sync::Arc<str>, ide_core::RequestId, DocId, Pos) -> F
        + Send
        + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        F: std::future::Future<Output = ide_core::IdeResult<T>> + Send + 'static,
    {
        self.ask_at(None, call, done, window, cx)
    }

    pub(crate) fn ask_at<T, F>(
        &mut self,
        at: Option<usize>,
        call: impl FnOnce(std::sync::Arc<ide_host::Host>, std::sync::Arc<str>, ide_core::RequestId, DocId, Pos) -> F
        + Send
        + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        F: std::future::Future<Output = ide_core::IdeResult<T>> + Send + 'static,
    {
        let Some(provider) = self.provider.clone() else { return };
        let state = self.state.read(cx);
        let (len, pos) = (state.text().len(), lsp::pos_at(state.text(), at.unwrap_or_else(|| state.cursor())));
        let task = provider.ask(&provider.action, len, cx, move |host, w, id, doc| call(host, w, id, doc, pos));
        cx.spawn_in(window, async move |this, cx| match task.await {
            Ok(value) => {
                this.update_in(cx, |this, window, cx| done(this, value, window, cx)).ok();
            }
            Err(e) => {
                this.update(cx, |this, cx| {
                    if let Some(card) = this.sig.as_mut() {
                        card.busy = false;
                    }
                    this.say(Level::Error, crate::hints::failure(e.as_ref()).message, cx)
                })
                .ok();
            }
        })
        .detach();
    }

    pub(crate) fn ask_prompt(&self, prompt: Prompt, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Checks a Python manifest's requirements against the project interpreter.
    pub fn check_requirements(&mut self, cx: &mut Context<Self>) {
        let (Some(r), Some(provider)) = (self.requirements.clone(), self.provider.clone()) else { return };
        let text = self.state.read(cx).text().to_string();
        let path = self.path.clone();
        r.update(cx, |r, cx| r.check(path, &provider, text, cx));
    }

    fn missing_interpreter(&self, cx: &App) -> Option<&'static str> {
        let python = self.intel.read(cx).interpreters.as_ref()?.upgrade()?;
        crate::python::missing_interpreter(python.read(cx).status()?, self.root.as_deref()?, &self.path)
    }

    /// Installs requirements of this manifest into `python`; failures end in one notification.
    pub fn install_requirements(&mut self, python: PathBuf, wanted: Vec<String>, cx: &mut Context<Self>) {
        let Some(r) = self.requirements.clone() else { return };
        let task = r.update(cx, |r, cx| r.install(python, wanted, cx));
        cx.spawn(async move |this, cx| {
            let failures = task.await;
            if !failures.is_empty() {
                let text = format!("Cannot install package requirements:\n{}", failures.join("\n"));
                this.update(cx, |this, cx| this.say(Level::Error, text, cx)).ok();
            }
        })
        .detach();
    }

    pub(crate) fn say(&self, level: Level, text: String, cx: &mut Context<Self>) {
        self.overlay.update(cx, |o, cx| o.notify(level, text, cx));
    }

    /// The Python name at the caret, for what is looked up about it.
    pub(crate) fn asked_python(&self, cx: &App) -> crate::pydoc::Asked {
        let state = self.state.read(cx);
        crate::pydoc::Asked {
            doc: self.doc,
            path: self.path.clone(),
            text: state.text().clone(),
            caret: state.cursor(),
        }
    }

    pub(crate) fn has_provider(&self) -> bool {
        self.provider.is_some()
    }

    /// Moves the caret to `at` and lists its usages.
    pub(crate) fn show_usages(&mut self, at: Pos, window: &mut Window, cx: &mut Context<Self>) {
        self.goto(at, window, cx);
        self.find_references(window, cx);
    }

    /// Moves the caret to `at` and lists its implementations (a server's implementations lens).
    pub(crate) fn show_implementations(&mut self, at: Pos, window: &mut Window, cx: &mut Context<Self>) {
        self.goto(at, window, cx);
        self.goto_kind(ide_lsp::types::GotoKind::Implementation, "Implementations", window, cx);
    }

    fn find_references(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let intel = self.intel.clone();
        let word = self.word(cx);
        let origin = (self.path.clone(), lsp::pos_at(self.state.read(cx).text(), self.state.read(cx).cursor()));
        let python = self.language == "python";
        self.ask(
            move |host, w, id, doc, pos| async move {
                match python {
                    true => crate::python::references(&host, &w, id, doc, pos, false).await,
                    false => hints::references(&host, &w, id, doc, pos, false).await,
                }
            },
            move |this, found, _, cx| {
                if found.locations.is_empty() {
                    return this.say(Level::Info, format!("No references to {word}"), cx);
                }
                let locations = found.locations.iter().map(|l| (l.path.to_path_buf(), l.range)).collect();
                let access = found
                    .locations
                    .iter()
                    .map(|l| found.classified.iter().find(|c| c.location == *l).and_then(|c| c.access.clone()))
                    .collect();
                intel.update(cx, |i, cx| {
                    i.references_classified(format!("References to {word}"), locations, Some(origin), access, cx)
                });
            },
            window,
            cx,
        );
    }

    /// Download Sources / Choose Sources of a library class: asks the host for the sources and opens them in its place.
    pub(crate) fn retrieve_sources(&mut self, choose: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.as_ref().is_none_or(|l| l.busy.is_some()) {
            return;
        }
        let chosen = choose.then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Choose Sources\u{2026}".into()),
            })
        });
        cx.spawn_in(window, async move |this, cx| {
            let sources = match chosen {
                Some(answer) => match answer.await {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => Some(paths[0].clone()),
                    _ => return,
                },
                None => None,
            };
            this.update_in(cx, |this, _, cx| this.fetch_sources(sources, cx)).ok();
        })
        .detach();
    }

    fn fetch_sources(&mut self, sources: Option<PathBuf>, cx: &mut Context<Self>) {
        let request = ide_core::RequestId::next();
        if let Some(l) = self.library.as_mut() {
            (l.busy, l.message) = (Some(request), None);
        }
        let (uri, caret) = (
            self.path.to_string_lossy().into_owned(),
            lsp::pos_at(self.state.read(cx).text(), self.state.read(cx).cursor()),
        );
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::lsp::lsp_library_sources(&host, &w, request, uri, caret, sources).await
        });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                let cancelled = this.library.as_ref().is_some_and(|l| l.busy != Some(request));
                if let Some(l) = this.library.as_mut().filter(|l| l.busy == Some(request)) {
                    l.busy = None;
                }
                match found {
                    Ok(Some(place)) => cx.emit(DocEvent::OpenSources {
                        from: this.path.clone(),
                        to: place.path.to_path_buf(),
                        at: place.range.start,
                    }),
                    Ok(None) if !cancelled => {
                        if let Some(l) = this.library.as_mut() {
                            l.message = Some("Sources not found");
                        }
                    }
                    Err(e) if !cancelled => {
                        this.say(Level::Error, format!("Cannot load library sources: {}", e.message), cx);
                        if let Some(l) = this.library.as_mut() {
                            l.message = Some("Cannot load library sources");
                        }
                    }
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn cancel_sources(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.library.as_mut().and_then(|l| l.busy.take()) {
            self.backend.host.cancel_request(request);
            cx.notify();
        }
    }

    /// Safe Delete: asks, looks for usages outside the declaration, deletes its lines or lists what still uses it.
    fn safe_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cannot = |this: &Self, why: &str, cx: &mut Context<Self>| {
            this.say(Level::Info, format!("Cannot perform refactoring. {why}"), cx)
        };
        if self.read_only {
            return cannot(self, "The file is read-only", cx);
        }
        let caret = lsp::pos_at(self.state.read(cx).text(), self.state.read(cx).cursor());
        let outline = &self.decor.outline;
        let Some(found) = outline.deletable((caret.line, caret.col)) else {
            return cannot(self, "Caret should be positioned at the name of the element to be refactored", cx);
        };
        let n = outline.node(found);
        let (name, kind, start, end, at) = (n.name.clone(), n.kind, n.start, n.end, Pos::new(n.at.0, n.at.1));
        if outline.shares_row(found) {
            let text = crate::locale::messages(
                "Cannot perform refactoring. '{name}' shares its line with other code",
                &[("name", &name)],
            );
            return self.say(Level::Info, text, cx);
        }
        let (view, kind) = (cx.entity(), format!("{kind:?}").to_lowercase());
        let prompt = Prompt {
            title: "Safe Delete".into(),
            body: crate::locale::messages(
                "Delete {kind} '{name}'?",
                &[("kind", &crate::locale::text_in_context("safe delete", &kind)), ("name", &name)],
            ),
            input: None,
            choices: vec![
                Choice::new("OK", move |_, window, cx| {
                    view.update(cx, |this, cx| this.safe_delete_usages(name, start, end, at, window, cx))
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn safe_delete_usages(
        &mut self,
        name: String,
        start: u32,
        end: u32,
        at: Pos,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (path, offset) = (self.path.clone(), lsp::offset_of(self.state.read(cx).text(), at));
        let edits = self.edits;
        self.ask_at(
            Some(offset),
            |host, w, id, doc, pos| async move { hints::references(&host, &w, id, doc, pos, false).await },
            move |this, found, window, cx| {
                if this.edits != edits {
                    return this.say(
                        Level::Info,
                        "The file changed while the usages were searched. Try Safe Delete again".into(),
                        cx,
                    );
                }
                let outside: Vec<_> = found
                    .locations
                    .iter()
                    .filter(|l| !(l.path.0 == path && (start..=end).contains(&l.range.start.line)))
                    .map(|l| (l.path.to_path_buf(), l.range))
                    .collect();
                if outside.is_empty() {
                    return this.delete_rows(start, end, window, cx);
                }
                let (view, intel) = (cx.entity(), this.intel.clone());
                let title = format!("Usages of {name}");
                let prompt = Prompt {
                    title: "Usages Detected".into(),
                    body: crate::locale::messages(
                        "'{name}' has {count} usage(s) outside its declaration.",
                        &[("name", &name), ("count", &outside.len().to_string())],
                    ),
                    input: None,
                    choices: vec![
                        Choice::new("View Usages", move |_, _, cx| {
                            intel.update(cx, |i, cx| i.references(title, outside, cx))
                        }),
                        Choice::new("Delete Anyway", move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                if this.edits != edits {
                                    return this.say(Level::Info, "The file changed. Try Safe Delete again".into(), cx);
                                }
                                this.delete_rows(start, end, window, cx)
                            })
                        })
                        .danger(),
                        Choice::cancel(),
                    ],
                };
                this.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
            },
            window,
            cx,
        );
    }

    /// Removes rows `start..=end`, the doc comments and annotations above them and one blank line after them.
    fn delete_rows(&mut self, start: u32, end: u32, window: &mut Window, cx: &mut Context<Self>) {
        let range = {
            let text = self.state.read(cx).text();
            let last = text.lines_len().saturating_sub(1);
            let line = |r: usize| text.slice(text.line_start_offset(r)..text.line_end_offset(r)).to_string();
            let mut first = (start as usize).min(last);
            while first > 0 && {
                let above = line(first - 1);
                let above = above.trim_start();
                above.starts_with("///") || above.starts_with('@') || above.starts_with("#[")
            } {
                first -= 1;
            }
            let mut after = (end as usize + 1).min(last + 1);
            if after <= last && line(after).trim().is_empty() {
                after += 1;
            }
            if after > last && first > 0 && line(first - 1).trim().is_empty() {
                first -= 1;
            }
            let to = if after > last { text.len() } else { text.line_start_offset(after) };
            text.line_start_offset(first)..to
        };
        let at = range.start;
        self.state.update(cx, |s, cx| s.edit_atomic(&[(range, String::new())], &[(at..at, false)], window, cx));
    }

    /// The usages of the symbol at the caret in a chooser that opens the one picked (the web's usages popup).
    fn show_usages_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let intel = self.intel.clone();
        let word = self.word(cx);
        let python = self.language == "python";
        self.ask(
            move |host, w, id, doc, pos| async move {
                let found = match python {
                    true => crate::python::references(&host, &w, id, doc, pos, true).await?,
                    false => hints::references(&host, &w, id, doc, pos, true).await?,
                };
                Ok(hints::usage_items(&host, &found.locations))
            },
            move |this, items, _, cx| match items.len() {
                0 => this.say(Level::Info, format!("No usages of {word}"), cx),
                n => {
                    let title = format!("Usages of {word} ({n})");
                    let places = items
                        .iter()
                        .map(|i| {
                            (i.path.clone(), ide_core::Range::new(i.pos.unwrap_or_default(), i.pos.unwrap_or_default()))
                        })
                        .collect();
                    let find = crate::quick::Item {
                        label: "Open in Find window".into(),
                        detail: format!("{n} usages"),
                        path: items[0].path.clone(),
                        pos: items[0].pos,
                        find: Some((format!("Usages of {word}"), places)),
                        run: None,
                        pinned: false,
                    };
                    intel.update(cx, |i, cx| i.pick_items(&title, std::iter::once(find).chain(items).collect(), cx));
                }
            },
            window,
            cx,
        );
    }

    /// The declaration the method at the caret overrides: the same-named method of the nearest supertype that has one.
    fn super_method(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chain = self.decor.outline.chain(self.cursor(cx).line);
        let [.., owner, method] = chain.as_slice() else { return self.say(Level::Info, "No super method".into(), cx) };
        let at = self.decor.outline.node(*owner).at;
        let (owner_at, name) = (Pos::new(at.0, at.1), self.decor.outline.node(*method).name.clone());
        let intel = self.intel.clone();
        self.ask(
            move |host, w, _, doc, _| async move { hints::super_methods(&host, &w, doc, owner_at, &name).await },
            move |this, found, _, cx| match found.as_slice() {
                [] => this.say(Level::Info, "No super method".into(), cx),
                [(_, path, pos)] => intel.update(cx, |i, cx| i.open(path.clone(), Some(*pos), cx)),
                _ => intel.update(cx, |i, cx| i.pick("Super methods", found.clone(), cx)),
            },
            window,
            cx,
        );
    }

    /// Navigate › Related Symbol: a C-family file's headers or sources; else the files Rails relates to this one
    /// (`rails.rs`). A list when there are several.
    pub fn goto_related(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.related_task = None;
        if crate::headersource::applies(&self.path) {
            return self.related_symbol(window, cx);
        }
        let state = self.state.read(cx);
        let (text, offset) = (state.text().clone(), state.cursor());
        let (path, edits) = (self.path.clone(), self.edits);
        let lookup = cx.background_executor().spawn(async move {
            let found = crate::rails::targets(&path, &text.to_string(), offset);
            let root = path.ancestors().find(|d| d.join("app").is_dir()).map(Path::to_path_buf);
            (path, found, root)
        });
        self.related_task = Some(cx.spawn_in(window, async move |this, cx| {
            let (path, found, root) = lookup.await;
            this.update_in(cx, |this, window, cx| {
                let state = this.state.read(cx);
                if this.path == path
                    && this.edits == edits
                    && state.cursor() == offset
                    && state.focus_handle(cx).contains_focused(window, cx)
                {
                    this.show_related(found, root, cx);
                }
            })
            .ok();
        }));
    }

    fn show_related(&mut self, found: Vec<crate::rails::Target>, root: Option<PathBuf>, cx: &mut Context<Self>) {
        let pos = |t: &crate::rails::Target| t.line.map(|line| Pos { line, col: 0 });
        match found.as_slice() {
            [] => self.say(Level::Info, "No related symbols found".into(), cx),
            [one] => self.intel.update(cx, |i, cx| i.open(one.path.clone(), pos(one), cx)),
            _ => {
                let items = found
                    .iter()
                    .map(|t| {
                        let shown = root.as_ref().and_then(|r| t.path.strip_prefix(r).ok()).unwrap_or(&t.path);
                        crate::quick::Item {
                            label: t.label.clone().unwrap_or_else(|| shown.display().to_string()),
                            detail: t.group.label().to_owned(),
                            path: t.path.clone(),
                            pos: pos(t),
                            find: None,
                            run: None,
                            pinned: false,
                        }
                    })
                    .collect();
                self.intel.update(cx, |i, cx| i.pick_items("Related Symbol", items, cx));
            }
        }
    }

    /// Navigate › Switch Header/Source: clangd's counterpart of a C-family file, else a file of the same name.
    fn switch_header_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.clone();
        if !crate::headersource::applies(&path) {
            return self.say(Level::Error, crate::headersource::NOT_FOUND.into(), cx);
        }
        let intel = self.intel.clone();
        self.ask(
            move |host, w, request, doc, _| crate::headersource::switch(host, w, request, doc, path),
            move |this, found, _, cx| match found {
                Some(path) => intel.update(cx, |i, cx| i.open(path, None, cx)),
                None => this.say(Level::Error, crate::headersource::NOT_FOUND.into(), cx),
            },
            window,
            cx,
        );
    }

    /// Navigate › Related Symbol: for a C-family file, its headers or sources, nearest first.
    fn related_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let group = crate::headersource::counterpart_names(&path).map_or("", |(_, group)| group);
        let intel = self.intel.clone();
        self.ask(
            move |host, w, _, _, _| async move { Ok(crate::headersource::counterparts(&host, &w, &path).await) },
            move |this, found, _, cx| match found.as_slice() {
                [] => this.say(Level::Info, "No related symbols".into(), cx),
                [one] => intel.update(cx, |i, cx| i.open(one.clone(), None, cx)),
                _ => {
                    let items = found
                        .iter()
                        .map(|p| (format!("{group}: {}", p.display()), p.clone(), Pos::new(0, 0)))
                        .collect();
                    intel.update(cx, |i, cx| i.pick("Related Symbol", items, cx))
                }
            },
            window,
            cx,
        );
    }

    fn goto_kind(
        &mut self,
        kind: ide_lsp::types::GotoKind,
        title: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let intel = self.intel.clone();
        self.ask(
            move |host, w, _, doc, pos| async move { ide_host::ops::lsp::lsp_goto(&host, &w, doc, pos, kind).await },
            move |this, found, _, cx| match found.as_slice() {
                [] => this.say(Level::Info, format!("No {} found", title.to_lowercase()), cx),
                [one] => intel.update(cx, |i, cx| i.open(one.path.to_path_buf(), Some(one.range.start), cx)),
                _ => intel.update(cx, |i, cx| i.pick(title, hints::goto_items(&found), cx)),
            },
            window,
            cx,
        );
    }

    /// Whether a TypeScript server (vtsls) serves this file: the TypeScript commands apply.
    pub fn is_typescript(&self) -> bool {
        matches!(self.language.as_str(), "typescript" | "typescriptreact" | "javascript" | "javascriptreact")
    }

    /// Go to Source Definition: the JavaScript implementation of a symbol instead of its `.d.ts`.
    fn source_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_typescript() {
            return;
        }
        let intel = self.intel.clone();
        self.ask(
            move |host, w, request, doc, pos| async move {
                ide_host::ops::lsp::lsp_source_definition(&host, &w, request, doc, pos).await
            },
            move |this, found, _, cx| match found.as_slice() {
                [] => this.say(Level::Info, "No source definition found".into(), cx),
                [one] => intel.update(cx, |i, cx| i.open(one.path.to_path_buf(), Some(one.range.start), cx)),
                _ => intel.update(cx, |i, cx| i.pick("Source definitions", hints::goto_items(&found), cx)),
            },
            window,
            cx,
        );
    }

    /// The `tsconfig.json` of this file or the TS Server log: vtsls shows it with `window/showDocument`.
    pub fn open_typescript_file(
        &mut self,
        what: ide_lsp::types::TypeScriptFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_typescript() {
            return;
        }
        if what == ide_lsp::types::TypeScriptFile::ServerLog {
            let settings = self.backend.effective();
            // Leave explicit vtsls options to the server. With the default settings no log exists.
            let custom = settings.language_servers.get("vtsls").is_some_and(|server| {
                server.env.contains_key("TSS_LOG")
                    || [server.settings.as_ref(), server.initialization_options.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|value| value.pointer("/typescript/tsserver/log").is_some())
            });
            if !custom && settings.languages.typescript.tsserver_log == ide_core::settings::TsServerLog::Off {
                let backend = self.backend.clone();
                let prompt = Prompt {
                    title: "TypeScript Server Log".into(),
                    body: "Logging is off. Choose a tsserver log level in TypeScript settings to start a new log. Applying the change restarts the server.".into(),
                    input: None,
                    choices: vec![
                        Choice::new("Open Settings", move |_, window, cx| {
                            crate::settings::open(backend, Some("languages.typescript"), window, cx);
                        }).primary(),
                        Choice::cancel(),
                    ],
                };
                return self.ask_prompt(prompt, window, cx);
            }
        }
        self.ask(
            move |host, w, _, doc, _| async move {
                ide_host::ops::lsp::lsp_open_typescript_file(&host, &w, doc, what).await
            },
            |_, (), _, _| {},
            window,
            cx,
        );
    }

    /// Restarts the TypeScript servers (vtsls, typescript-language-server) that serve this file.
    pub fn restart_typescript(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_typescript() {
            return;
        }
        self.ask(
            |host, w, _, doc, _| async move {
                let serving = ide_host::ops::lsp::lsp_document_servers(&host, &w, doc)?;
                let servers = ide_host::ops::lsp::lsp_servers(&host, &w)?;
                let typescript: Vec<_> = servers
                    .into_iter()
                    .filter(|s| serving.contains(&s.id) && TYPESCRIPT_SERVERS.contains(&s.name.as_str()))
                    .map(|s| s.id)
                    .collect();
                for id in &typescript {
                    ide_host::ops::lsp::lsp_restart(&host, &w, *id).await?;
                }
                Ok(typescript.len())
            },
            |this, restarted, _, cx| {
                if restarted == 0 {
                    this.say(Level::Info, "No TypeScript server serves this file".into(), cx);
                }
            },
            window,
            cx,
        );
    }

    /// Enter and Tab finish a rename in place, Escape and undo cancel it; other keys are not touched.
    fn rename_key(&mut self, commit: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.rename.is_none() {
            return;
        }
        if commit {
            crate::rename::commit(self, window, cx)
        } else {
            crate::rename::cancel(self, window, cx)
        }
        cx.stop_propagation();
    }

    pub fn rename_active(&self) -> bool {
        self.rename.is_some()
    }

    /// Copy Reference: the key path at the caret in YAML and JSON (`jobs.build.steps[0].uses`); elsewhere
    /// the path from the project root and the caret's line, as `src/main.rs:12`.
    pub(crate) fn reference(&self, cx: &App) -> String {
        let state = self.state.read(cx);
        let pos = lsp::pos_at(state.text(), state.cursor());
        let text = state.text().to_string();
        let host = &self.backend.host;
        if let Ok(Some(path)) = ide_host::ops::yaml::key_path(host, &self.backend.window, self.doc, &text, pos) {
            return path;
        }
        let json = self.json_path(cx).map(|path| crate::jsonpath::reference(&path));
        json.filter(|path| !path.is_empty()).unwrap_or_else(|| self.path_with_line(false, cx))
    }

    fn json_path(&self, cx: &App) -> Option<Vec<crate::jsonpath::Step>> {
        let state = self.state.read(cx);
        crate::jsonpath::is_json(&self.language)
            .then(|| crate::jsonpath::at(&state.text().to_string(), state.selected_range().start))
    }

    /// The RFC 6901 pointer to the JSON value at the caret; `None` outside JSON and at the root of the document.
    pub(crate) fn json_pointer(&self, cx: &App) -> Option<String> {
        self.json_path(cx).map(|path| crate::jsonpath::pointer(&path)).filter(|p| !p.is_empty())
    }

    /// The path (from the project root unless `absolute`) and the caret's line, as `src/main.rs:12`.
    pub(crate) fn path_with_line(&self, absolute: bool, cx: &App) -> String {
        let state = self.state.read(cx);
        let line = lsp::pos_at(state.text(), state.cursor()).line + 1;
        let inside = self.root.as_ref().filter(|_| !absolute).and_then(|r| self.path.strip_prefix(r).ok());
        format!("{}:{line}", inside.unwrap_or(&self.path).display())
    }

    pub(crate) fn word(&self, cx: &App) -> String {
        let state = self.state.read(cx);
        state.text().word_at(state.cursor())
    }

    pub(crate) fn rename_dialog(&mut self, initial: String, window: &mut Window, cx: &mut Context<Self>) {
        let (view, old) = (cx.entity(), self.word(cx));
        if old.is_empty() || self.read_only {
            return;
        }
        let prompt = Prompt {
            title: crate::locale::message("Rename {name}", "name", &old),
            body: "Every reference is renamed.".into(),
            input: Some(initial),
            choices: vec![
                Choice::new("Rename", move |name, window, cx| {
                    let Some(name) = name.filter(|n| !n.is_empty() && *n != old) else { return };
                    view.update(cx, |this, cx| this.apply_rename(name, None, window, cx));
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub(crate) fn apply_rename(
        &mut self,
        name: String,
        at: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let python = self.language == "python";
        self.ask_at(
            at,
            move |host, w, id, doc, pos| async move {
                use crate::python::FixtureRename;
                let fixture = match python {
                    true => crate::python::rename_fixture(&host, &w, id, doc, pos, name.clone()).await?,
                    false => None,
                };
                let (edit, note) = match fixture {
                    Some(FixtureRename::Refused(why)) => return Ok(Err(why)),
                    Some(FixtureRename::Edit(edit, note)) => (edit, note.map(|n| format!("; {n}"))),
                    None => {
                        let renamed = ide_host::ops::lsp::lsp_rename(&host, &w, id, doc, pos, name).await?;
                        let note = renamed.incomplete.map(|_| "; some usages could not be checked (a language server was not ready or too many files), review the rest".to_owned());
                        (renamed.edit, note)
                    }
                };
                let files = edit.files.len();
                ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await?;
                Ok(Ok((files, note)))
            },
            |this, done, _, cx| match done {
                Ok((files, note)) => {
                    let note = note.unwrap_or_default();
                    this.say(
                        Level::Info,
                        format!("Renamed in {files} file(s); open files without unsaved changes were saved{note}"),
                        cx,
                    )
                }
                Err(why) => this.say(Level::Error, why, cx),
            },
            window,
            cx,
        );
    }

    /// The file's path below the project root, whether or not the project was opened through a symlink (`/var` for
    /// `/private/var`); the whole path when it is outside.
    pub(crate) fn rel_path(&self) -> PathBuf {
        let under = |root: &Path| {
            self.path.strip_prefix(root).map(Path::to_path_buf).ok().or_else(|| {
                self.path.canonicalize().ok()?.strip_prefix(root.canonicalize().ok()?).map(Path::to_path_buf).ok()
            })
        };
        self.root.as_deref().and_then(under).unwrap_or_else(|| self.path.clone())
    }

    /// What Run Context Configuration runs here: the test or suite on the caret's line, else the file's `main` or first
    /// suite, else the file itself when it runs as a script (a TypeScript file).
    pub fn context_target(&self, cx: &App) -> Option<crate::targets::Target> {
        if !crate::targets::has_language(&self.path) {
            return None;
        }
        let rel = self.rel_path().to_string_lossy().into_owned();
        let state = self.state.read(cx);
        let text = state.text().to_string();
        let loose = self.decor.marks.is_loose();
        let mut found = crate::targets::find_as(&rel, &text, loose);
        found.retain(|t| !crate::targets::kotlin_main_runs_nothing(t, &self.path));
        let row = state.cursor_position().line;
        use crate::targets::Kind;
        let kinds = [Kind::Test, Kind::Suite, Kind::Script, Kind::Make];
        let found_at = |kind| found.iter().find(|t| t.kind == kind);
        let target = found
            .iter()
            .find(|t| t.row == row && kinds.contains(&t.kind))
            .or_else(|| found_at(crate::targets::Kind::Main))
            .cloned()
            .or_else(|| crate::targets::loose_whole(&found, &self.path, loose))
            .or_else(|| found_at(crate::targets::Kind::Suite).cloned())
            .or_else(|| crate::targets::script_in(&rel, &text));
        if target.as_ref().is_some_and(|t| crate::targets::script(&t.name).is_some())
            && let Some(dir) = crate::targets::script_dir(&self.path, &rel)
        {
            crate::targets::warm_project_node_version(dir, &self.backend);
        }
        target
    }

    /// Run or Debug [`Self::context_target`] as its play icon would.
    pub fn run_context(&mut self, debug: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.context_target(cx) else { return };
        if let Some(native) = crate::decor::native_kotlin(self, &target, cx) {
            let jvm = crate::decor::target_config(self, target.row, &target, cx).filter(|_| native.jvm);
            let mut choices = if debug { Vec::new() } else { native.native };
            choices.extend(jvm.filter(|c| !debug || crate::targets::can_debug(&target, c)));
            let trusted = self.backend.host.require_trust(&self.backend.window).is_ok();
            match choices.len() {
                0 if debug => self.say(Level::Info, "Debugging Kotlin/Native is not supported".into(), cx),
                0 if !trusted => self.say(Level::Info, "Trust the project to find its native executables".into(), cx),
                0 => self.say(Level::Info, native.blocked.join("\n"), cx),
                1 => {
                    let config = Box::new(choices.remove(0));
                    cx.emit(if debug { DocEvent::Debug(config) } else { DocEvent::Run(config) });
                }
                _ => {
                    use crate::chooser::{Item, Picked};
                    let items: Vec<Item> = choices
                        .iter()
                        .map(|c| {
                            let how = if c.id.starts_with(crate::kotlinnative::ID) { "Kotlin/Native" } else { "JVM" };
                            Item::new(c.name.clone()).detail(how)
                        })
                        .collect();
                    let view = cx.entity();
                    window.defer(cx, move |window, cx| {
                        let Some(ws) = crate::workspace::Workspace::of_window(window, cx) else { return };
                        let chooser = ws.read(cx).chooser().clone();
                        chooser.update(cx, |c, cx| {
                            let pick = move |picked: Picked, _: &mut Window, cx: &mut App| {
                                let Picked::Item(i) = picked else { return };
                                let config = Box::new(choices[i].clone());
                                view.update(cx, |_, cx| cx.emit(DocEvent::Run(config)));
                            };
                            c.show("Run", "Choose what to run", items, false, pick, window, cx)
                        });
                    });
                }
            }
            return;
        }
        let Some(config) = crate::decor::target_config(self, target.row, &target, cx) else { return };
        if debug && !crate::targets::can_debug(&target, &config) {
            return;
        }
        let config = Box::new(config);
        cx.emit(if debug { DocEvent::Debug(config) } else { DocEvent::Run(config) });
    }

    pub(crate) fn format_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.format_with(None, window, cx)
    }

    /// Rearrange Code: the class members in arrangement order, as one undo step with the carets following their lines.
    pub(crate) fn rearrange_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let edits_at = self.edits;
        self.ask(
            |host, w, _, doc, _| async move { ops::doc::doc_rearrange(&host, &w, doc).await },
            move |this, found, window, cx| {
                if found.edits.is_empty() {
                    return this.say(Level::Info, "Nothing to rearrange".into(), cx);
                }
                // Typing meanwhile moved the text the edits were computed for.
                if this.edits == edits_at {
                    this.state.update(cx, |s, cx| apply_text_edits(s, &found.edits, &found.moves, window, cx));
                }
            },
            window,
            cx,
        );
    }

    /// Reformat Code, or with `tool` (Reformat with Prettier) whatever the settings choose: the selection when there
    /// is one, else the file.
    pub(crate) fn format_with(
        &mut self,
        tool: Option<ide_core::settings::ExternalFormatter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.format_scope(tool, false, window, cx);
    }

    fn format_scope(
        &mut self,
        tool: Option<ide_core::settings::ExternalFormatter>,
        changed_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = {
            let s = self.state.read(cx);
            let r = s.selected_range();
            (!r.is_empty())
                .then(|| ide_core::Range { start: lsp::pos_at(s.text(), r.start), end: lsp::pos_at(s.text(), r.end) })
        };
        let changed_text = crate::reformat::changed_text_only(&self.backend);
        if !changed_only && !changed_text && range.is_none() && tool.is_none() && crate::ktlint::applies(&self.path) {
            return self.ktlint_format(window, cx);
        }
        // Reformat Code follows the Only VCS changed text of Reformat File….
        let remembered = !changed_only && range.is_none() && tool.is_none() && changed_text;
        let path = self.path.clone();
        let format = self.format_indent;
        self.ask(
            move |host, w, _, doc, _| async move {
                let options = ide_lsp::types::FormatOptions {
                    // With spaces the server's tab size is the indent: Code Style's Indent, when it differs.
                    tab_size: if format.insert_spaces { format.width() } else { format.tab_size } as u32,
                    insert_spaces: format.insert_spaces,
                    on_save: false,
                    tool,
                };
                let version = ops::doc::doc_snapshot(&host, &w, doc).await?.version;
                let changed_only =
                    changed_only || remembered && crate::reformat::tracked(&host, &w, doc, &path).await.0;
                let edits = if changed_only {
                    ops::lsp::lsp_format_changed(&host, &w, doc, options).await?
                } else {
                    ops::lsp::lsp_format(&host, &w, doc, range, options).await?
                };
                if edits.is_empty() {
                    return Ok(0);
                }
                let lines = formatted_lines(&edits);
                apply_format(&host, &w, path, edits, version).await?;
                Ok(lines)
            },
            |this, lines, _, cx| this.say(Level::Info, formatted_message(lines), cx),
            window,
            cx,
        );
    }

    /// The kit has no gutter click event, so a capturing handler over the editor asks the editor
    /// what the pointer is over: a click on the line numbers or the icon column toggles a
    /// breakpoint, a right click opens its popup. Everything else reaches the editor untouched.
    fn gutter_click(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A mouse click that moves the caret to another line is a navigation: the history keeps the line it left.
        self.jumped |= event.button == MouseButton::Left;
        if deco_ui::over_sticky(self, event.position, cx) {
            return;
        }
        if event.button == MouseButton::Left && self.hints.on_bulb(event.position) {
            cx.stop_propagation();
            let handle = self.state.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            window.dispatch_action(ToggleCodeActions.boxed_clone(), cx);
            return;
        }
        if event.button == MouseButton::Left && crate::lane::click(self, event.position, window, cx) {
            cx.stop_propagation();
            return;
        }
        if event.button == MouseButton::Left && lens::click(self, event.position, window, cx) {
            cx.stop_propagation();
            return;
        }
        let Some(hit) = self.state.read(cx).hit_test(event.position) else { return };
        if let (MouseButton::Right, InputHitArea::Text { offset, .. }) = (event.button, hit.area) {
            cx.stop_propagation();
            self.state.update(cx, |state, cx| {
                if !state.selected_range().contains(&offset) && state.selected_range().end != offset {
                    state.set_selected_range(offset..offset, cx);
                }
                state.focus_handle(cx).focus(window, cx);
                state.clear_hover_state(cx);
            });
            self.menu = Some(crate::ctxmenu::Menu::Text(event.position));
            cx.notify();
            return;
        }
        if let (MouseButton::Left, InputHitArea::Text { offset, .. }) = (event.button, hit.area)
            && event.modifiers.secondary(cx)
            && !event.modifiers.alt
            && !event.modifiers.shift
        {
            cx.stop_propagation();
            let on_word = {
                let state = self.state.read(cx);
                let text = state.text();
                // Anywhere on the path of an `#include` line, quotes and `.h` included.
                let row = text.offset_to_point(offset).row;
                let line_start = text.line_start_offset(row);
                let line = text.slice(line_start..text.line_end_offset(row)).to_string();
                let include = crate::lsp::is_c_family(&self.path)
                    .then(|| crate::lsp::include_span(&line))
                    .flatten()
                    .map(|s| line_start + s.start..line_start + s.end);
                // Between the words of an address or a path too.
                let link = || {
                    let span = crate::doclinks::span(&line, offset - line_start)?;
                    Some(line_start + span.start..line_start + span.end)
                };
                include
                    .or_else(link)
                    .or_else(|| text.word_range(offset))
                    .and_then(|word| state.range_to_bounds(&word))
                    .is_some_and(|b| b.contains(&event.position))
            };
            let focus = self.state.update(cx, |state, cx| {
                state.set_selected_range(offset..offset, cx);
                state.focus_handle(cx)
            });
            window.focus(&focus, cx);
            if on_word {
                window.dispatch_action(GoToDefinition.boxed_clone(), cx);
            }
            return;
        }
        let (InputHitArea::Gutter { column, .. }, Some(row)) = (hit.area, hit.row) else { return };
        if !matches!(event.button, MouseButton::Left | MouseButton::Right)
            || (column == Some(GutterColumn::FoldIcons) && event.button == MouseButton::Left)
        {
            return;
        }
        let path = self.path.clone();
        if event.button == MouseButton::Left && event.modifiers.platform {
            cx.stop_propagation();
            let text = self.state.read(cx).text().to_string().lines().nth(row).unwrap_or_default().to_owned();
            self.bookmarks.update(cx, |b, cx| b.toggle(&path, row as u32, &text, None, cx));
            return;
        }
        let on_breakpoint = column == Some(GutterColumn::Icons)
            && self.breakpoints.read(cx).in_file(&path).iter().any(|b| b.line as usize == row);
        if event.button == MouseButton::Right && !on_breakpoint {
            cx.stop_propagation();
            self.state.update(cx, |state, cx| state.clear_hover_state(cx));
            self.menu = Some(crate::ctxmenu::Menu::Gutter(event.position, row));
            cx.notify();
            return;
        }
        if event.button == MouseButton::Left {
            let handled = match column {
                Some(GutterColumn::Decorations) => {
                    decor::hunk_at_row(self, row, cx).inspect(|i| decor::show_popup(self, Some(*i), cx)).is_some()
                }
                Some(GutterColumn::Icons) => {
                    let slot = self.state.read(cx).gutter_icon_slot_at(event.position).unwrap_or(0);
                    slot < self.decor.marks.most_per_row().max(1) && decor::icon_click(self, row, slot, cx)
                }
                _ => false,
            };
            if handled {
                cx.stop_propagation();
                let focus = self.state.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                return;
            }
        }
        cx.stop_propagation();
        let line = row as u32;
        if event.button == MouseButton::Left {
            self.breakpoints.update(cx, |b, cx| b.toggle(&path, line, cx));
        } else {
            debug::edit_breakpoint(self.breakpoints.clone(), path, line, window, cx);
        }
    }

    pub fn name(&self) -> String {
        let path = self.path.to_string_lossy();
        if ide_core::is_virtual_uri(&path) {
            return path.split('?').next().and_then(|p| p.rsplit('/').next()).unwrap_or_default().to_owned();
        }
        self.path.file_name().map_or_else(|| self.path.display().to_string(), |n| n.to_string_lossy().into_owned())
    }

    /// What its tab is called: as a plugin names it, else the file's name.
    pub fn tab_name(&self) -> String {
        self.tab_title.title().map_or_else(|| self.name(), str::to_owned)
    }

    /// Unsaved work: what the backend holds unsaved, what has not reached it yet, and recovered text of a file that no
    /// longer exists (even empty text).
    pub fn is_dirty(&self) -> bool {
        self.backend_dirty || !self.sync.is_idle() || self.siblings_unsent() || self.gone
    }

    /// Edits have not reached the host yet.
    pub fn is_unsent(&self) -> bool {
        !self.sync.is_idle()
    }

    fn siblings_unsent(&self) -> bool {
        self.siblings.iter().any(|s| s.upgrade().is_some_and(|s| s.get() != Unsent::No))
    }

    fn siblings_failed(&self) -> bool {
        self.siblings.iter().any(|s| s.upgrade().is_some_and(|s| s.get() == Unsent::Failed))
    }

    fn publish_unsent(&self) {
        self.unsent.set(match (self.sync.is_idle(), self.sync.failure()) {
            (_, Some(_)) => Unsent::Failed,
            (false, None) => Unsent::Sending,
            (true, None) => Unsent::No,
        });
    }

    /// Lets the owner see when this view has unsent edits.
    pub(crate) fn watch_sibling(&mut self, other: &Entity<DocView>, cx: &App) {
        self.siblings.retain(|s| s.strong_count() > 0);
        self.siblings.push(Rc::downgrade(&other.read(cx).unsent));
    }

    /// Sends what waits for the siblings to be acknowledged: a save, a reload.
    pub(crate) fn poke(&mut self, cx: &mut Context<Self>) {
        self.pump(cx);
    }

    /// Where the quick-fix lightbulb was painted last.
    pub fn bulb_bounds(&self) -> Option<Bounds<Pixels>> {
        self.hints.bulb_bounds()
    }

    /// The row the quick-fix lightbulb belongs to, once the language server has found actions for the caret.
    pub fn bulb(&self) -> Option<usize> {
        self.hints.bulb_row().get()
    }

    /// Whether edits of this view are still on their way to the host.
    pub(crate) fn sending(&self) -> bool {
        !self.sync.is_idle()
    }

    /// How many edits the view has seen; it moves when the text does, whoever typed.
    pub fn edit_count(&self) -> u64 {
        self.edits
    }

    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).text().to_string()
    }

    /// Adds `text` at the end of the buffer as one undoable edit, as Create New Test… adds a Rust test module.
    pub fn append_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let end = self.state.read(cx).text().len();
        self.replace_text(end..end, text, window, cx);
    }

    /// Replaces the byte `range` with `text` as one undoable edit, as typing would.
    pub fn replace_text(
        &mut self,
        range: std::ops::Range<usize>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        self.show(vec![Replace { start: range.start, end: range.end, text }], window, cx);
    }

    /// Replaces the byte `edits` (ascending, not overlapping) as one undoable edit; the text between is untouched.
    pub fn replace_texts(
        &mut self,
        edits: Vec<(std::ops::Range<usize>, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A batch goes from the end of the text to its start.
        let replaces = edits.into_iter().rev().map(|(r, text)| Replace { start: r.start, end: r.end, text });
        self.show(replaces.collect(), window, cx);
    }

    /// Diagnostics again after a producer of the editor's own changed (dependency updates), keeping what the edits
    /// since the host's last report made stale.
    pub(crate) fn refresh_extra_diags(&mut self, cx: &mut Context<Self>) {
        self.refresh_diags(cx);
    }

    /// The file and the lines (0-based, inclusive) the selection covers; a caret alone covers its line.
    pub fn selected_lines(&self, cx: &App) -> (PathBuf, (u32, u32)) {
        let state = self.state.read(cx);
        let range = state.selected_range();
        let line = |offset| state.text().offset_to_position(offset).line;
        let end = if range.is_empty() { range.end } else { range.end.saturating_sub(1).max(range.start) };
        (self.path.clone(), (line(range.start), line(end)))
    }

    pub fn ligatures(&self) -> bool {
        self.features.0.iter().any(|(_, on)| *on == 1)
    }

    /// A per-file indent chosen in the status bar; the text stays as it is.
    pub fn set_indent(&mut self, indent: crate::indent::Indent, cx: &mut Context<Self>) {
        self.indent = indent;
        self.tab_size = indent.tab_size;
        self.state.update(cx, |state, cx| {
            state.set_tab_size(TabSize { tab_size: indent.width(), hard_tabs: !indent.insert_spaces }, cx);
        });
        cx.notify();
    }

    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        self.read_only = read_only;
        // The notice a read-only file opens with follows the change.
        if read_only && self.note.is_none() {
            self.note = Some(READ_ONLY);
        } else if !read_only && self.note == Some(READ_ONLY) {
            self.note = None;
        }
        self.state.update(cx, |state, cx| state.set_readonly(read_only, cx));
        cx.notify();
    }

    pub fn cursor(&self, cx: &App) -> Position {
        self.state.read(cx).cursor_position()
    }

    /// The start and the end of the selection; the caret twice without one.
    pub fn selection_ends(&self, cx: &App) -> [Pos; 2] {
        let state = self.state.read(cx);
        let range = state.selected_range();
        [range.start, range.end].map(|at| lsp::pos_at(state.text(), at))
    }

    /// Caret and first visible row, for the saved session.
    pub fn view_state(&self, cx: &App) -> crate::session::View {
        let state = self.state.read(cx);
        let range = state.selected_range();
        let row = (state.scroll_y_f64().abs() / f64::from(crate::viewopts::code_line_height())).floor() as usize;
        let top_line = state.display_map().display_row_to_buffer_line(row);
        crate::session::View { anchor: range.start, head: range.end, top_line }
    }

    pub fn set_view_state(&mut self, view: crate::session::View, cx: &mut Context<Self>) {
        let len = self.state.read(cx).text().len();
        let (anchor, head) = (view.anchor.min(len), view.head.min(len));
        let text = self.state.read(cx).text().clone();
        let on_boundary = |i: usize| text.is_char_boundary(i);
        if on_boundary(anchor) && on_boundary(head) {
            self.state.update(cx, |state, cx| state.set_selected_range(anchor.min(head)..anchor.max(head), cx));
        }
        self.pending_top = (view.top_line > 0).then_some(view.top_line);
        cx.notify();
    }

    /// Scrolls `line` to the middle; the caret stays.
    pub(crate) fn show_line(&mut self, line: u32, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let point = gpui_kit::component::input::BufferPoint::new(line as usize, 0);
            let row = state.display_map().buffer_pos_to_display_pos(point).row;
            if let (Some(rows), Some(height)) = (state.visible_row_range(), state.line_height()) {
                state.set_scroll_y_f64(-(row.saturating_sub(rows.len() / 2) as f64) * f64::from(height), cx);
            }
        });
    }

    /// Selects `range` (host positions); the caret is at its end.
    pub fn select_range(&mut self, range: ide_core::Range, cx: &mut Context<Self>) {
        let text = self.state.read(cx).text().clone();
        let (start, end) = (lsp::offset_of(&text, range.start), lsp::offset_of(&text, range.end));
        self.state.update(cx, |state, cx| {
            state.set_selected_range(start.min(end)..start.max(end), cx);
            reveal_caret(state, cx);
        });
        cx.notify();
    }

    pub fn goto(&mut self, pos: Pos, window: &mut Window, cx: &mut Context<Self>) {
        let position = lsp::char_pos(self.state.read(cx).text(), pos);
        self.state.update(cx, |state, cx| {
            state.set_cursor_position(position, window, cx);
            reveal_caret(state, cx);
        });
        self.focus_pending = true;
        self.jumped = true;
        self.reveal_pending = true;
    }

    /// `goto` for a list that shows its rows in the editor: the keyboard stays where it is.
    fn show_at(&mut self, pos: Pos, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let at = lsp::offset_of(state.text(), pos);
            state.set_selected_range(at..at, cx);
            reveal_caret(state, cx);
        });
        self.jumped = true;
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.save(cx));
        }
        self.save_started(cx);
        (self.idle_task, self.idle_refused) = (None, false);
        self.save_wanted = true;
        self.save_auto = false;
        self.save_idle = false;
        self.sync.retry();
        self.pump(cx);
    }

    /// An automatic save (tab switch, leaving the window, before an operation): a file that changed
    /// on disk keeps its text and the conflict bar shows; an explicit save already asked for stays explicit.
    pub fn autosave(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.autosave(cx));
        }
        self.save_started(cx);
        self.save_auto = !self.save_wanted || self.save_auto;
        self.save_wanted = true;
        self.save_idle = false;
        self.sync.retry();
        self.pump(cx);
    }

    /// Run external linter on the fly: (re)starts the pause after which a Rust file is saved, when the project
    /// asks for it. Nothing runs with the option off.
    fn schedule_idle_save(&mut self, cx: &mut Context<Self>) {
        // One pause per document, on the view that owns saving.
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.schedule_idle_save(cx));
        }
        let on = self.path.extension().is_some_and(|e| e == "rs") && !self.idle_refused && self.idle_save_wanted();
        self.idle_task = on.then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(IDLE_SAVE).await;
                this.update(cx, |this, cx| this.idle_save(cx)).ok();
            })
        });
    }

    /// A prompt about the unsaved text is open: nothing may write it meanwhile.
    pub fn drop_idle_save(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.drop_idle_save(cx));
        }
        self.idle_task = None;
    }

    fn idle_save_wanted(&self) -> bool {
        self.backend.host.project(&self.backend.window).is_ok_and(|p| {
            p.settings.read_effective(|s| s.languages.rust.check_on_save && s.languages.rust.check_on_the_fly)
        })
    }

    /// Saves this document alone, as an automatic save without the actions on save, when nothing else has
    /// already written or is about to write this text.
    fn idle_save(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.idle_save(cx));
        }
        let trusted = self.backend.host.require_trust(&self.backend.window).is_ok();
        if !trusted
            || self.read_only
            || self.gone
            || self.conflict.is_some()
            || self.idle_refused
            || !self.idle_save_wanted()
            || !self.is_dirty()
        {
            return;
        }
        if self.save_wanted || self.saving {
            return self.schedule_idle_save(cx);
        }
        self.save_started(cx);
        self.save_auto = true;
        self.save_idle = true;
        self.save_wanted = true;
        self.sync.retry();
        self.pump(cx);
    }

    /// Asks for a file and writes the text there; the tab then moves to that file.
    pub fn save_as(&mut self, cx: &mut Context<Self>) {
        let dir = self.path.ancestors().skip(1).find(|d| d.is_dir()).map(Path::to_path_buf);
        let dir = dir.or_else(|| self.root.clone()).unwrap_or_else(std::env::temp_dir);
        let asked = cx.prompt_for_new_path(&dir, Some(&self.name()));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = asked.await else { return };
            this.update(cx, |this, cx| this.write_as(path, cx)).ok();
        })
        .detach();
    }

    /// Writes the text, as saving this document would, to `path`.
    pub fn write_as(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.save_started(cx);
        let (text, doc) = (self.text(cx), self.doc);
        let task = self.backend.call(cx, {
            let (path, text) = (path.clone(), text.clone());
            move |host, w| async move {
                let project = host.project(&w)?;
                host.blocking(move || project.documents.save_copy(doc, &path, &text)).await
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(()) if this.text(cx) == text => cx.emit(DocEvent::SavedAs(path)),
                Ok(()) => cx.emit(DocEvent::SaveFailed(format!(
                    "the text changed while it was written to {}; the tab keeps the newer text",
                    path.display()
                ))),
                Err(e) => cx.emit(DocEvent::SaveFailed(format!("{}: {}", path.display(), e.message))),
            })
            .ok();
        })
        .detach();
    }

    fn recovery_touch(&mut self, cx: &mut Context<Self>) {
        if self.owner.is_some() {
            return;
        }
        let now = Instant::now();
        self.discarded = false;
        self.rec_last = now;
        self.rec_first.get_or_insert(now);
        if self.rec_task.is_some() {
            return;
        }
        self.rec_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                if this.update(cx, |this, cx| this.recovery_tick(cx)).unwrap_or(true) {
                    return;
                }
            }
        }));
    }

    fn recovery_tick(&mut self, cx: &App) -> bool {
        let Some(first) = self.rec_first else {
            self.rec_task = None;
            return true;
        };
        let now = Instant::now();
        if (now - self.rec_last >= QUIET || now - first >= BUSY) && !self.siblings_unsent() {
            self.recovery_write(cx);
        }
        false
    }

    fn recovery_write(&mut self, cx: &App) {
        self.rec_first = None;
        if self.discarded {
            return;
        }
        if self.is_dirty() {
            self.recovery.write(&self.path, self.base, self.text(cx));
        } else {
            self.recovery.delete(&self.path);
        }
    }

    /// Quit: writes what still waits for its turn.
    pub fn recovery_flush(&mut self, cx: &App) {
        if self.rec_first.is_some() {
            self.recovery_write(cx);
        }
    }

    /// The user chose not to keep the unsaved text.
    pub fn recovery_discard(&mut self) {
        self.discarded = true;
        self.rec_first = None;
        self.recovery.delete(&self.path);
    }

    /// Puts recovered text into the fresh tab as an ordinary unsaved edit; the file on disk is not touched.
    fn restore(&mut self, text: String, base: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.text(cx);
        // A missing file opens as empty text: recovered empty text is still a file to write, not the same text.
        let missing = !self.backend.exists(&self.path);
        if current == text && !missing {
            return self.recovery.delete(&self.path);
        }
        if self.read_only {
            // It was typed into, so it was writable then (unlocked, or a library file opened before the libraries
            // were known): the recovered text is the only copy of those edits. Unlocked as Make Writable does; if
            // that fails the entry stays for the next start.
            let path = self.path.clone();
            let task = self
                .backend
                .call(cx, move |host, w| async move { ops::fs::fs_set_writable(&host, &w, path, true).await });
            cx.spawn_in(window, async move |this, cx| {
                if let Ok(false) = task.await {
                    this.update_in(cx, |v, window, cx| {
                        v.set_read_only(false, cx);
                        v.restore(text, base, window, cx);
                    })
                    .ok();
                }
            })
            .detach();
            return;
        }
        if missing {
            (self.gone, self.conflict) = (true, Some(true));
        } else if !self.backend_dirty && base.is_some_and(|b| b != recovery::hash(&current)) {
            self.conflict = Some(false);
        }
        self.base = base;
        if current != text {
            self.idle_skip = true;
            self.state.update(cx, |state, cx| {
                state.set_selected_range(0..state.text().len(), cx);
                state.replace(text, window, cx);
            });
        }
        self.recovery_touch(cx);
        cx.notify();
    }

    pub fn reload_from_disk(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.owner.as_ref().and_then(|o| o.upgrade()) {
            return owner.update(cx, |v, cx| v.reload_from_disk(cx));
        }
        self.reload_wanted = true;
        self.idle_refused = false;
        self.pump(cx);
    }

    /// The saved revision of `go_mod` when this editor shows it, for [`Self::tidy_done`].
    pub fn tidy_revision(&self, go_mod: &Path) -> Option<u64> {
        (self.path == go_mod).then_some(self.edits_at_save)
    }

    /// `go mod tidy` succeeded on `go_mod` as saved at `revision`: its banner goes away, unless it was saved since.
    pub fn tidy_done(&mut self, go_mod: &Path, revision: u64, cx: &mut Context<Self>) {
        if self.tidy_due && self.path == go_mod && self.edits_at_save == revision {
            self.tidy_due = false;
            cx.notify();
        }
    }

    /// Keeps the text over what is on disk. Automatic saves would still be refused, and ask again: they wait for an
    /// explicit save or a reload.
    pub fn keep_mine(&mut self, cx: &mut Context<Self>) {
        self.conflict = None;
        match self.owner.as_ref().and_then(|o| o.upgrade()) {
            Some(owner) => owner.update(cx, |v, _| v.idle_refused = true),
            None => self.idle_refused = true,
        }
        cx.notify();
    }

    /// Breakpoints and bookmarks after an edit: a text the host put here moves them line by line.
    fn move_marks(&mut self, replaced: Option<Replaced>, cx: &mut Context<Self>) {
        let path = self.path.clone();
        match replaced {
            Some(Replaced::Moved) => {}
            Some(Replaced::Text(old)) => {
                let new = self.text(cx);
                self.breakpoints.update(cx, |b, cx| b.replaced(&path, &old, &new, cx));
                self.bookmarks.update(cx, |b, cx| b.replaced(&path, &old, &new, cx));
            }
            None => {
                if self.breakpoints.read(cx).has_lost(&path, self.state.read(cx).text().len()) {
                    let text = self.text(cx);
                    self.breakpoints.update(cx, |b, cx| b.text_is(&path, &text, cx));
                }
            }
        }
    }

    fn on_edits(&mut self, event: &InputEditsEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.mirrored == 0 {
            crate::recorder::edits(self, event, window, cx);
        }
        crate::importpaste::edited(self, cx);
        crate::depupdates::schedule(self, false, cx);
        crate::pydantic::schedule(self, false, cx);
        crate::httpjson::schedule(self, false, cx);
        crate::workflowneeds::schedule(self, false, cx);
        crate::editorconfig::schedule(self, false, cx);
        crate::pomdup::schedule(self, false, cx);
        crate::cucumber::schedule(self, false, cx);
        let mut last = None;
        let mut typed_here = false;
        let mut pasted_cr = false;
        let breakpoints = self.breakpoints.clone();
        let bookmarks = self.bookmarks.clone();
        let replaced = self.replaced.take();
        let mut inside = None;
        let mut dedent = None;
        self.block = None;
        self.edits += 1;
        // The cards hold a caret offset and the host's answer was computed on the text before this edit.
        (self.hier, self.sig, self.iface, self.intro) = (None, None, None, None);
        self.moving = None;
        if self.chooser.as_ref().is_some_and(|c| !c.busy) {
            self.close_chooser(window, cx);
        }
        let by_char = self.state.update(cx, |s, _| s.take_committed_by_char());
        let accepted =
            self.state.update(cx, |s, _| s.take_accepted_data()).and_then(|d| d.as_u64()).map(|n| n as usize);
        let mut late = None;
        let mut typed = None;
        for (edit, after) in event.edits() {
            let own = self.mirrored > 0;
            self.mirrored = self.mirrored.saturating_sub(1);
            if !own && let Some(session) = &mut self.snippet {
                match session.edit(edit.start_byte, edit.old_end_byte, edit.new_end_byte) {
                    snippet::Edit::Inside(k) => inside = Some(k),
                    snippet::Edit::Before => {}
                    snippet::Edit::Outside => self.snippet = None,
                }
            }
            let row_edit = RowEdit {
                start: (edit.start_position.row, edit.start_position.column),
                old_end: (edit.old_end_position.row, edit.old_end_position.column),
                new_end: (edit.new_end_position.row, edit.new_end_position.column),
            };
            let path = self.path.clone();
            crate::rename::edited(self, edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            decor::shifted(self, row_edit);
            self.hints.edited(edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            crate::goblocks::edited(&mut self.added_ends, edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            self.plugin_marks.edited(edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            self.blame.update(cx, |b, cx| b.edited(row_edit.start.0, row_edit.old_end.0, row_edit.new_end.0, cx));
            if replaced.is_none() {
                breakpoints.update(cx, |b, cx| b.shift(&path, row_edit, cx));
                bookmarks.update(cx, |b, cx| b.shift(&path, row_edit, cx));
            }
            let bottom = if row_edit.old_end.0 == row_edit.new_end.0 { row_edit.old_end.0 } else { usize::MAX };
            for source in self.intel.read(cx).producers(&self.path) {
                let parts = match self.touched.get_mut(source) {
                    Some(parts) => parts,
                    None => self.touched.entry(source.to_owned()).or_default(),
                };
                touch(parts, row_edit.start.0, bottom);
            }
            let insert = after.slice(edit.start_byte..edit.new_end_byte).to_string();
            for d in &mut self.diags {
                d.range = lsp::shift(d.range.clone(), edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            }
            for x in &mut self.find.excluded {
                *x = lsp::shift(x.clone(), edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            }
            if let Some(scope) = self.find.opts.scope.take() {
                self.find.opts.scope = Some(lsp::shift(scope, edit.start_byte, edit.old_end_byte, edit.new_end_byte));
            }
            let extra = self.provider.as_ref().and_then(|p| p.extras.take(edit.start_byte, &insert, accepted));
            if let Some(taken) = extra {
                if !by_char {
                    self.start_snippet(&taken.snippet, edit.start_byte, cx);
                }
                if !taken.edits.is_empty() {
                    let end = edit.new_end_byte;
                    let behind = taken.behind.into_iter().map(|(r, text)| (end + r.start..end + r.end, text)).collect();
                    self.add_edits(taken.edits, edit.start_byte, behind, after, window, cx);
                    self.state.update(cx, |s, _| {
                        if s.text() != after {
                            s.join_history_steps();
                        }
                    });
                } else if let Some(index) = taken.unresolved {
                    late = Some((index, edit.start_byte, edit.new_end_byte));
                }
            }
            pasted_cr |= insert.contains('\r');
            // The backend holds `\n` only; the editor is fixed up below. Edits arrive from the highest
            // offset down, so the lines the paste adds do not move the offsets still to come.
            let insert = ide_text::normalize_line_endings(&insert);
            // Only matched tags follow each other. Capture the deleted text before updating the mirror.
            if !own
                && event.edits().len() == 1
                && (crate::jsxtags::is_jsx(&self.language) || crate::marktags::is_markup(&self.language))
                && !self.sync.has_echoes()
                && let Some(deleted) = self.sync.byte_slice(edit.start_byte..edit.old_end_byte)
            {
                typed = Some((edit.start_byte, deleted, insert.to_string()));
            }
            if self.sync.local_edit(edit.start_byte, edit.old_end_byte, &insert) {
                typed_here = true;
                if self.host_undo {
                    self.state.update(cx, |s, _| s.clear_history());
                } else {
                    self.refactor = None;
                }
            }
            if !own
                && event.edits().len() == 1
                && insert.len() == 1
                && let Some((span, indent)) = {
                    let text = after.to_string();
                    crate::indent::dedent_close(&text, edit.start_byte)
                        .or_else(|| {
                            (self.language == "svelte")
                                .then(|| crate::indent::dedent_svelte(&text, edit.start_byte))
                                .flatten()
                        })
                        .or_else(|| crate::jschain::on_dot(&self.language, &text, edit.start_byte, &self.indent.unit()))
                }
            {
                dedent = Some((span, indent));
            }
            last = Some(after);
        }
        self.move_marks(replaced, cx);
        self.added_ends.extend(self.pending_end.take());
        if let Some((index, before, end)) = late {
            self.late_edits(index, before, end, window, cx);
        }
        if let Some((span, indent)) = dedent
            && self.state.read(cx).selected_range().is_empty()
        {
            let caret = self.state.read(cx).selected_range().start;
            let caret = (caret + indent.len()).saturating_sub(span.len());
            self.state.update(cx, |s, cx| {
                let out =
                    crate::actions::Out { edits: vec![(span, indent)], sels: vec![crate::actions::Sel::caret(caret)] };
                crate::actions::apply(s, out, window, cx);
            });
        }
        if let Some((start, deleted, inserted)) = typed {
            self.follow_tags(start, &deleted, &inserted, window, cx);
        }
        if let Some(after) = last
            && pasted_cr
        {
            // The editor keeps what was pasted; the backend holds `\n` only. One replace over the span
            // of the final text that holds every `\r`, so no position depends on an earlier fix.
            let text = after.to_string();
            let lo = text.find('\r').unwrap_or(0);
            let last_cr = text.rfind('\r').unwrap_or(lo);
            let hi = last_cr + if text[last_cr + 1..].starts_with('\n') { 2 } else { 1 };
            let clean = ide_text::normalize_line_endings(&text[lo..hi]).into_owned();
            self.sync.expect_echo(Replace { start: lo, end: hi, text: clean.clone() });
            let units = |bytes: usize| text[..bytes].encode_utf16().count();
            self.state.update(cx, |state, cx| {
                // One cursor only: a replace acts on every cursor the paste left behind.
                let at = state.cursor_position();
                state.set_cursor_position(at, window, cx);
                state.replace_text_in_range(Some(units(lo)..units(hi)), &clean, window, cx);
            });
        }
        if let Some(after) = last
            && !self.sync.has_echoes()
            && after.len() != self.sync.len_bytes()
        {
            self.sync.replace_local(&after.to_string());
        }
        if let (Some(k), Some(after)) = (inside, last) {
            self.mirror_snippet(k, after, window, cx);
        }
        self.settle_echoes(window, cx);
        self.push_diags(cx);
        if let Some(p) = &self.provider {
            p.menu_is_open(self.state.read(cx).completion_menu_state().open);
        }
        decor::edited(self, cx);
        if !self.plugin_marks.is_empty() || self.hints.has_plugins() {
            self.plugin_marks.paint(cx);
            self.show_plugin_messages(cx);
        }
        self.recovery_touch(cx);
        if typed_here && !std::mem::take(&mut self.idle_skip) {
            self.schedule_idle_save(cx);
        }
        self.pump(cx);
        self.release_held(window, cx);
        cx.notify();
    }

    fn save_started(&mut self, cx: &mut Context<Self>) {
        self.saves += 1;
        self.typed = None;
        cx.notify();
    }

    /// Saves started on the document and whether one is under way, as the view that owns saving has them.
    fn save_state(&self, cx: &App) -> (u32, bool) {
        match self.owner.as_ref().and_then(|o| o.upgrade()) {
            Some(owner) => owner.read(cx).save_state(cx),
            None => (self.saves, self.saving || self.save_wanted),
        }
    }

    /// Drops (and so cancels) the pending request once the text, the caret or the saves are not what it was asked for.
    fn drop_stale_typed(&mut self, cx: &mut Context<Self>) {
        let Some(asked) = &self.typed else { return };
        let state = self.state.read(cx);
        let (text, caret) = (state.text(), state.selected_range());
        if caret != asked.caret
            || text.len() != asked.text.len()
            || *text != asked.text
            || self.save_state(cx).0 != asked.saves
        {
            self.typed = None;
        }
    }

    /// `languages.typescript.formatOnType`: `;` or `}` typed in TypeScript asks the language service to format the
    /// statement or block, and the answer is applied only to the very text and caret it was asked for.
    fn format_typed(&mut self, ch: char, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_stale_typed(cx);
        let (saves, saving) = self.save_state(cx);
        if self.read_only
            || self.snippet.is_some()
            || self.rename_active()
            || saving
            || !matches!(self.language.as_str(), "typescript" | "typescriptreact")
        {
            return;
        }
        let Some(provider) = self.provider.clone() else { return };
        let read = |s: &ide_core::settings::Settings| s.languages.typescript.format_on_type;
        let on = match self.backend.host.project(&self.backend.window) {
            Ok(project) => project.settings.read_effective(read),
            Err(_) => self.backend.host.global_settings.read_effective(read),
        };
        let (text, caret, pos) = {
            let s = self.state.read(cx);
            let sels = crate::actions::selections(s);
            if !on || sels.len() != 1 || sels[0].anchor != sels[0].head {
                return;
            }
            (s.text().clone(), s.selected_range(), lsp::pos_at(s.text(), sels[0].head))
        };
        let format = self.format_indent;
        let call = move |host: std::sync::Arc<ide_host::Host>, w: std::sync::Arc<str>, id, doc| async move {
            let options = ide_lsp::types::FormatOptions {
                tab_size: if format.insert_spaces { format.width() } else { format.tab_size } as u32,
                insert_spaces: format.insert_spaces,
                on_save: false,
                tool: None,
            };
            ops::lsp::lsp_format_on_type(&host, &w, id, doc, pos, ch.to_string(), options).await
        };
        let answer = provider.ask(&provider.typing, text.len(), cx, call);
        let task = cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            this.update_in(cx, |this, window, cx| match answer {
                Ok(Some(edits)) => this.apply_typed(edits, window, cx),
                _ => this.typed = None,
            })
            .ok();
        });
        self.typed = Some(TypedFormat { text, caret, saves, _task: task });
    }

    /// The third `/` of `///` typed above a C# declaration asks the language server for its XML documentation stub
    /// (Smart Keys › Insert documentation comment stub). Only Roslyn has one: with another server the `///` stays.
    fn document_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_stale_typed(cx);
        let (saves, saving) = self.save_state(cx);
        if self.read_only || self.snippet.is_some() || self.rename_active() || saving || self.language != "csharp" {
            return;
        }
        let Some(provider) = self.provider.clone() else { return };
        let (text, caret, pos) = {
            let s = self.state.read(cx);
            let sels = crate::actions::selections(s);
            if sels.len() != 1 || sels[0].anchor != sels[0].head {
                return;
            }
            (s.text().clone(), s.selected_range(), lsp::pos_at(s.text(), sels[0].head))
        };
        if !crate::doccomment::opens_xml_doc(&text.to_string(), caret.start) || !crate::doccomment::stubs_on(self) {
            return;
        }
        let format = self.format_indent;
        let tab = if format.insert_spaces { format.width() } else { format.tab_size } as u32;
        let call = move |host: std::sync::Arc<ide_host::Host>, w: std::sync::Arc<str>, _id, doc| async move {
            ops::lsp::lsp_doc_comment_stub(&host, &w, doc, pos, tab, format.insert_spaces).await
        };
        let answer = provider.ask(&provider.typing, text.len(), cx, call);
        let task = cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            this.update_in(cx, |this, window, cx| {
                this.drop_stale_typed(cx);
                let Some(asked) = this.typed.take() else { return };
                if this.read_only || this.save_state(cx).1 || this.snippet.is_some() {
                    return;
                }
                if let Ok(Some(edit)) = answer {
                    let out = crate::doccomment::stub_edit(&asked.text, &edit);
                    this.state.update(cx, |s, cx| crate::actions::apply(s, out, window, cx));
                }
            })
            .ok();
        });
        self.typed = Some(TypedFormat { text, caret, saves, _task: task });
    }

    /// `#` typed in a Ruby string that interpolates starts `#{}` (Smart Keys › Ruby). The braces are a step of their
    /// own, so one undo leaves the bare `#`.
    fn hash_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only || self.snippet.is_some() || self.rename_active() || self.language != "ruby" {
            return;
        }
        let read = |s: &ide_core::settings::Settings| s.editor.smart_keys.ruby_interpolation_on_hash;
        let on = match self.backend.host.project(&self.backend.window) {
            Ok(project) => project.settings.read_effective(read),
            Err(_) => self.backend.host.global_settings.read_effective(read),
        };
        if !on {
            return;
        }
        let (text, carets) = {
            let s = self.state.read(cx);
            let sels = crate::actions::selections(s);
            if sels.iter().any(|s| s.anchor != s.head) {
                return;
            }
            (s.text().to_string(), sels.iter().map(|s| s.head).collect::<Vec<_>>())
        };
        if self.backend.host.syntax().ruby_starts_interpolation(&text, &carets) {
            self.state.update(cx, |s, cx| s.insert_pair("{", "}", window, cx));
        }
    }

    fn apply_typed(&mut self, edits: Vec<ide_core::TextEdit>, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_stale_typed(cx);
        let Some(_asked) = self.typed.take() else { return };
        if edits.is_empty() || self.read_only || self.save_state(cx).1 || self.snippet.is_some() {
            return;
        }
        self.state.update(cx, |state, cx| apply_text_edits(state, &edits, &[], window, cx));
    }

    /// JSX: `>` closes the tag and `</` completes the closing tag. In every markup, the other tag of a pair takes a tag's new name
    /// (Smart Keys › Simultaneous tag editing).
    fn follow_tags(
        &mut self,
        start: usize,
        deleted: &str,
        inserted: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || self.snippet.is_some() || self.rename_active() {
            return;
        }
        let (text, caret) = {
            let s = self.state.read(cx);
            let sels = crate::actions::selections(s);
            if sels.len() != 1 || sels[0].anchor != sels[0].head {
                return;
            }
            (s.text().to_string(), sels[0].head)
        };
        let lang = self.language.as_str();
        let end = start + inserted.len();
        let follow = match inserted {
            ">" => crate::jsxtags::close_on_gt(lang, &text, end),
            "/" => crate::jsxtags::complete_close(lang, &text, end),
            _ => None,
        };
        let follow = follow.or_else(|| {
            let read = |s: &ide_core::settings::Settings| s.editor.smart_keys.simultaneous_tag_editing;
            let on = match self.backend.host.project(&self.backend.window) {
                Ok(project) => project.settings.read_effective(read),
                Err(_) => self.backend.host.global_settings.read_effective(read),
            };
            on.then(|| {
                crate::jsxtags::rename_partner(lang, &text, start, end, deleted)
                    .or_else(|| crate::marktags::rename_partner(lang, &text, start, end, deleted))
            })
            .flatten()
        });
        let Some(f) = follow else { return };
        let caret = f.caret.unwrap_or_else(|| {
            if f.range.end <= caret { (caret + f.insert.len()).saturating_sub(f.range.len()) } else { caret }
        });
        // The follow-up is the editor's own edit, not typing.
        self.mirrored = 1;
        self.state.update(cx, |s, cx| {
            let out =
                crate::actions::Out { edits: vec![(f.range, f.insert)], sels: vec![crate::actions::Sel::caret(caret)] };
            crate::actions::apply(s, out, window, cx);
        });
    }

    fn start_snippet(&mut self, snippet: &snippet::Snippet, at: usize, cx: &mut Context<Self>) {
        self.snippet = Session::start(snippet, at);
        let first = snippet.stops.first().map(|s| s[0].start + at..s[0].end + at);
        if let Some(range) = first {
            self.state.update(cx, |state, cx| state.set_selected_range(range, cx));
        }
    }

    /// cmd-J: the completion list with the templates applicable here only; typing keeps filtering it.
    fn insert_live_template(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.provider.clone() else { return };
        provider.templates_only.set(true);
        self.state.update(cx, |s, cx| {
            s.dismiss_completion_overlay(cx);
            s.show_completions(window, cx);
        });
    }

    /// The code action list of alt-enter with the actions of `only` alone (Generate, Refactor items of the text menu).
    fn actions_only(&mut self, only: Only, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.state.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.list_actions(Some(only), window, cx);
    }

    fn all_actions(&self) {
        if let Some(provider) = &self.provider {
            provider.only.set(None);
        }
    }

    /// The list alt-enter shows, without going through the focus: the kit's handler is crate-private.
    pub(crate) fn show_quick_fixes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.list_actions(None, window, cx);
    }

    fn list_actions(&mut self, only: Option<Only>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(provider) = &self.provider {
            provider.only.set(only);
        }
        let state = self.state.clone();
        state.update(cx, reveal_caret);
        state.update(cx, |s, cx| s.clear_hover_state(cx));
        let this = cx.weak_entity();
        // The providers read this tab, which is free once its update is over.
        window.defer(cx, move |window, cx| {
            let range = state.read(cx).selected_range();
            let providers = state.read(cx).lsp().code_action_providers.clone();
            let tasks: Vec<_> =
                providers.iter().map(|p| (p.id(), p.code_actions(state.clone(), range.clone(), window, cx))).collect();
            cx.spawn(async move |cx| {
                let (mut items, mut failed) = (Vec::new(), None);
                for (provider_id, task) in tasks {
                    let actions = task.await.unwrap_or_else(|e| {
                        failed.get_or_insert(hints::failure(e.as_ref()));
                        Vec::new()
                    });
                    items.extend(actions.into_iter().map(|action| gpui_kit::component::input::CodeActionItem {
                        provider_id: provider_id.clone(),
                        action,
                    }));
                }
                // Alt+Enter with nothing to show stays quiet; what the user asked for by name does not.
                if let Some(only) = only.filter(|_| items.is_empty()) {
                    this.update(cx, |this, cx| this.no_actions(only, failed, cx)).ok();
                }
                state.update(cx, |s, cx| s.present_code_actions(items, cx));
            })
            .detach();
        });
    }

    fn no_actions(&self, only: Only, failed: Option<ide_core::IdeError>, cx: &mut Context<Self>) {
        match failed {
            Some(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
            Some(e) => self.say(Level::Warning, e.message, cx),
            None => {
                let refusal = self.provider.as_ref().and_then(|p| p.refusal.take());
                let reason = refusal.unwrap_or_else(|| only.missing());
                let text = match only {
                    Only::Generate => reason,
                    _ => crate::locale::messages("Cannot perform refactoring. {reason}", &[("reason", &reason)]),
                };
                self.say(Level::Info, text, cx)
            }
        }
    }

    /// alt-shift-enter: the first fix of the list alt-enter shows (quick fixes first, preferred first), without the list.
    fn apply_quick_fix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.clone();
        state.update(cx, |s, cx| s.clear_hover_state(cx));
        let range = state.read(cx).selected_range();
        let Some(provider) = state.read(cx).lsp().code_action_providers.first().cloned() else { return };
        self.all_actions();
        let task = provider.code_actions(state.clone(), range, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let first = task.await.ok().and_then(|all| all.into_iter().next());
            this.update_in(cx, |this, window, cx| match first {
                Some(action) => {
                    let item = gpui_kit::component::input::CodeActionItem { provider_id: provider.id(), action };
                    this.state.update(cx, |s, cx| s.perform_code_action(&item, window, cx));
                }
                None => this.say(Level::Info, "No quick fixes available".into(), cx),
            })
            .ok();
        })
        .detach();
    }

    /// cmd-alt-T and cmd-alt-J: the surrounders of the language and the `$SELECTION$` templates around the selection,
    /// or around the line at the caret.
    fn surround_with(&mut self, templates_only: bool, window: &mut Window, cx: &mut Context<Self>) {
        use crate::templates as t;
        if self.read_only {
            return;
        }
        let state = self.state.read(cx);
        let caret = state.selected_range();
        if !caret.is_empty() || self.provider.is_none() || crate::actions::selections(state).len() > 1 {
            return self.surround_show(templates_only, None, cx);
        }
        let text = state.text().clone();
        let line = lsp::pos_at(&text, text.line_start_offset(text.offset_to_point(caret.start).row));
        let (provider, rev) = (self.provider.clone().unwrap(), self.decor.rev);
        let task = provider.ask(&provider.action, text.len(), cx, move |host, w, id, doc| async move {
            ide_host::ops::syntax::syntax_structural_ranges(&host, &w, doc, line, Some(id)).await
        });
        cx.spawn_in(window, async move |this, cx| {
            // A refused or late call leaves the caret line as the target.
            let found = task.await.ok();
            this.update(cx, |this, cx| {
                if this.decor.rev != rev || this.state.read(cx).selected_range() != caret {
                    return;
                }
                let text = this.state.read(cx).text().clone();
                macro_rules! span {
                    ($n:expr) => {
                        $n.filter(|n| !n.error)
                            .map(|n| lsp::offset_of(&text, n.range.start)..lsp::offset_of(&text, n.range.end))
                    };
                }
                let target = found
                    .and_then(|r| t::multi_line_statement(&text.to_string(), span!(r.statement), span!(r.declaration)));
                this.surround_show(
                    templates_only,
                    target.filter(|r| r.start <= caret.start && caret.start <= r.end),
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    fn surround_show(&mut self, templates_only: bool, target: Option<std::ops::Range<usize>>, cx: &mut Context<Self>) {
        use crate::templates as t;
        let state = self.state.read(cx);
        let text = state.text().to_string();
        let sel = state.selected_range();
        let selected = !sel.is_empty();
        let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |i| i + 1);
        let line_end = |at: usize| text[at..].find('\n').map_or(text.len(), |i| at + i);
        let (mut from, mut to) = if selected {
            (sel.start, sel.end)
        } else {
            target.map_or((line_start(sel.start), line_end(sel.start)), |r| (r.start, r.end))
        };
        let first = line_start(from);
        let indent: String = text[first..].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        if from - first <= indent.len() {
            from = first + indent.len();
        }
        while to > from && text[..to].ends_with(char::is_whitespace) {
            to -= text[..to].chars().next_back().map_or(1, char::len_utf8);
        }
        let last_end = line_end(to);
        let lines = !selected || (from == first + indent.len() && text[to..last_end].trim().is_empty());
        if lines && self.language == "ruby" {
            to = Some(t::heredocs_end(&text, last_end)).filter(|end| *end > last_end).unwrap_or(to);
        }
        let selection = text[from..to].to_owned();
        let inline = selected && line_start(to) == first && !selection.trim().is_empty();
        let user = t::User::load(&self.backend.dirs.config);
        let entries = t::surround_entries(&user, &self.language, lines, inline, !indent.is_empty(), templates_only);
        if entries.is_empty() {
            return;
        }
        let at = state.range_to_bounds(&(sel.start..sel.start)).unwrap_or_default();
        self.surround = Some(crate::tplui::Surround {
            at: point(at.origin.x, at.origin.y + at.size.height),
            entries,
            range: from..to,
            selection,
            indent,
            postfix: Vec::new(),
            rev: None,
        });
        cx.notify();
    }

    pub(crate) fn surround_pick(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        use crate::templates as t;
        let Some(pop) = self.surround.take() else { return };
        cx.notify();
        if pop.rev.is_some_and(|rev| rev != self.decor.rev) {
            return;
        }
        if let Some(row) = pop.postfix.get(id) {
            self.apply_row(row, pop.range.start, window, cx);
            self.state.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        let (Some(provider), Some(entry)) = (self.provider.clone(), pop.entries.get(id)) else { return };
        let state = self.state.read(cx);
        let text = state.text().clone();
        if text.slice(pop.range.clone()) != pop.selection {
            return;
        }
        let (unit, path) = (self.indent.unit(), self.path.to_string_lossy().into_owned());
        let before = lsp::text_before(&text, pop.range.start);
        let site = t::Site {
            before: &before,
            language: &self.language,
            path: &path,
            in_code: true,
            context: None,
            unit: &unit,
            go_return: None,
        };
        let snippet = crate::snippet::parse(&t::surround_snippet(entry, &pop.selection, &pop.indent, &site));
        provider.extras.expect(pop.range.start, snippet.clone());
        self.state.update(cx, |s, cx| {
            let units = |b: usize| text.offset_to_offset_utf16(b);
            s.replace_text_in_range_silent(
                Some(units(pop.range.start)..units(pop.range.end)),
                &snippet.text,
                window,
                cx,
            );
            s.focus(window, cx);
        });
    }

    /// Tab on a live template abbreviation or a postfix key: the word (and expression) before the caret becomes the
    /// expanded template, as one edit; false when there is nothing to expand.
    fn expand_template(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use crate::templates as t;
        let (Some(provider), false) = (self.provider.clone(), self.read_only) else { return false };
        let state = self.state.read(cx);
        let range = state.selected_range();
        if !range.is_empty() || state.completion_menu_state().open || self.snippet.is_some() {
            return false;
        }
        let text = state.text().clone();
        let in_code = lsp::in_code(state, range.start);
        let before = lsp::text_before(&text, range.start);
        let unit = self.indent.unit();
        let path = self.path.to_string_lossy().into_owned();
        let user = t::User::load(&self.backend.dirs.config);
        let context = lsp::template_context(&self.language, &text, range.start);
        let site = t::Site {
            before: &before,
            language: &self.language,
            path: &path,
            in_code,
            context,
            unit: &unit,
            go_return: None,
        };
        let Some(row) = t::tab_row(&site, &user) else { return false };
        if !row.postfix {
            self.apply_row(&row, range.start, window, cx);
            return true;
        }
        let dot = range.start - row.typed.len() - 1;
        let last = before[..before.len() - row.typed.len() - 1].chars().next_back().map_or(1, char::len_utf8);
        let offset = text.offset_to_offset_utf16(dot - last) as u32;
        let (language, unit) = (self.language.clone(), unit);
        let (rev, away) = (self.decor.rev, self.away);
        let len = text.len();
        let task = provider.ask(&provider.action, len, cx, move |host, w, _, doc| async move {
            ide_host::ops::doc::doc_selection_ranges(&host, &w, doc, offset).await
        });
        let go_return = lsp::go_return(&self.backend, &self.language, &text, range.start, cx);
        let done = move |this: &mut Self,
                         ranges: Vec<ide_core::Range>,
                         go_return: Option<String>,
                         window: &mut Window,
                         cx: &mut Context<Self>| {
            // A tab switch invalidates the key even if focus has yet to move or has already returned.
            if this.away != away || !this.focused(window, cx) {
                return;
            }
            if this.decor.rev != rev || this.state.read(cx).selected_range() != range {
                return this.plain_tab(window, cx);
            }
            let rope = this.state.read(cx).text().clone();
            let before = lsp::text_before(&rope, range.start);
            let base = range.start - before.len();
            let spans: Vec<_> = ranges
                .iter()
                .map(|x| lsp::offset_of(&rope, x.start)..lsp::offset_of(&rope, x.end))
                .filter(|x| x.start >= base)
                .map(|x| x.start - base..x.end.saturating_sub(base))
                .collect();
            let path = this.path.to_string_lossy().into_owned();
            let user = t::User::load(&this.backend.dirs.config);
            let site = t::Site {
                before: &before,
                language: &language,
                path: &path,
                in_code: true,
                context: None,
                unit: &unit,
                go_return: go_return.as_deref(),
            };
            let mut rows = t::tab_postfix(&site, &user, &spans);
            match rows.len() {
                0 => this.plain_tab(window, cx),
                1 => this.apply_row(&rows[0].1, range.start, window, cx),
                _ => {
                    let at = this.state.read(cx).range_to_bounds(&(range.start..range.start)).unwrap_or_default();
                    let entries = rows
                        .iter()
                        .enumerate()
                        .map(|(i, (label, _))| t::Entry {
                            id: i.to_string(),
                            label: label.clone(),
                            description: String::new(),
                            body: String::new(),
                            variables: Vec::new(),
                            mnemonic: None,
                            template: false,
                        })
                        .collect();
                    this.surround = Some(crate::tplui::Surround {
                        at: point(at.origin.x, at.origin.y + at.size.height),
                        entries,
                        range: range.clone(),
                        selection: String::new(),
                        indent: String::new(),
                        postfix: rows.drain(..).map(|r| r.1).collect(),
                        rev: None,
                    });
                    cx.notify();
                }
            }
        };
        cx.spawn_in(window, async move |this, cx| {
            // Restricted mode refuses the host call: the innermost expression still expands.
            let ranges = task.await.unwrap_or_default();
            let go_return = go_return.await;
            this.update_in(cx, |this, window, cx| done(this, ranges, go_return, window, cx)).ok();
        })
        .detach();
        true
    }

    /// The Tab whose expansion was dropped: it indents where the caret is now, if this editor still has the keys.
    fn plain_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focused(window, cx) {
            self.plain_tab = true;
            window.dispatch_action(IndentInline.boxed_clone(), cx);
        }
    }

    pub(crate) fn apply_row(
        &mut self,
        row: &crate::templates::Row,
        caret: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::templates as t;
        let Some(provider) = self.provider.clone() else { return };
        let text = self.state.read(cx).text().clone();
        let at = t::spans(row, caret);
        let snippet = t::snippet_of(row);
        provider.extras.expect(at.start, snippet.clone());
        self.state.update(cx, |s, cx| {
            let units = |b: usize| text.offset_to_offset_utf16(b);
            s.replace_text_in_range_silent(Some(units(at.start)..units(at.end)), &snippet.text, window, cx);
        });
    }

    /// Choose Lookup Item Replace (Tab): with the completion list open, accepts the selected item and replaces the rest of the word behind the caret.
    fn accept_on_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let state = self.state.read(cx);
        let menu = state.completion_menu_state();
        let Some(mut item) = menu.items.get(menu.selected).filter(|_| menu.open && !self.read_only).cloned() else {
            return false;
        };
        let (text, caret) = (state.text().clone(), state.selected_range().end);
        let start = menu.trigger_start_offset.unwrap_or(caret).min(caret);
        let mut range = start..caret;
        if let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &item.text_edit {
            range = text.position_to_offset(&edit.range.start)..text.position_to_offset(&edit.range.end);
        }
        let end = range.end.max(caret);
        let tab_end = self.provider.as_ref().and_then(|p| p.tab_end(&item, caret));
        range.end = tab_end.map_or_else(|| lsp::identifier_end(&text, end), |t| t.max(end));
        if let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &mut item.text_edit {
            edit.range =
                lsp_types::Range::new(text.offset_to_position(range.start), text.offset_to_position(range.end));
        }
        self.state.update(cx, |s, cx| {
            s.insert_completion(&item, range, window, cx);
            s.route_overlay_action(Box::new(gpui_kit::component::input::Escape), window, cx);
        });
        true
    }

    /// Tab and shift-tab while a snippet is being walked; false when there is none.
    fn snippet_step(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(session) = &mut self.snippet else { return false };
        let range = session.go(forward);
        if session.finished() {
            self.snippet = None;
        }
        self.state.update(cx, |state, cx| state.set_selected_range(range, cx));
        true
    }

    /// The user typed into range `k` of the current stop: its mirrors take the same text, the caret stays.
    fn mirror_snippet(
        &mut self,
        k: usize,
        after: &gpui_kit::component::input::Rope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &mut self.snippet else { return };
        let edits = session.mirror(k, |r| after.slice(r.start.min(after.len())..r.end.min(after.len())).to_string());
        if edits.is_empty() {
            return;
        }
        self.mirrored = edits.len();
        let units = |bytes: usize| after.offset_to_offset_utf16(bytes);
        self.state.update(cx, |state, cx| {
            let caret = state.selected_range();
            let moved: isize = edits
                .iter()
                .filter(|(r, _)| r.end <= caret.start)
                .map(|(r, t)| t.len() as isize - r.len() as isize)
                .sum();
            for (r, t) in &edits {
                state.replace_text_in_range_silent(Some(units(r.start)..units(r.end)), t, window, cx);
            }
            let shift = |p: usize| p.saturating_add_signed(moved);
            state.set_selected_range(shift(caret.start)..shift(caret.end), cx);
        });
    }

    /// The imports a completion brings along: edits above the inserted text, applied as ordinary typing.
    /// shortcut: an edit at or after the insertion is dropped; servers put imports above it.
    /// A completion accepted before its resolve answered (vtsls sends auto-imports only there): its edits are asked
    /// for now and added above the inserted text (`before..end`) when they come, unless the text up to its end changed
    /// since: an edit above it, or the accept undone.
    fn late_edits(&mut self, index: usize, before: usize, end: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.provider.clone() else { return };
        let Some(task) = provider.resolve_accepted(index, cx) else { return };
        let asked = self.state.read(cx).text().to_string();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(edits) = task.await else { return };
            this.update_in(cx, |this, window, cx| {
                let text = this.state.read(cx).text().clone();
                // The ranges end before the insertion: typing after it leaves them where they were.
                if edits.is_empty() || !same_prefix(&text.to_string(), &asked, end) {
                    return;
                }
                let inside = this.call_inside;
                this.add_edits(edits, before, Vec::new(), &text, window, cx);
                this.call_inside = inside;
            })
            .ok();
        })
        .detach();
    }

    fn add_edits(
        &mut self,
        mut edits: Vec<ide_core::TextEdit>,
        before: usize,
        behind: Vec<(std::ops::Range<usize>, String)>,
        after: &gpui_kit::component::input::Rope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        edits.sort_by_key(|e| std::cmp::Reverse((e.range.start.line, e.range.start.col)));
        let mut replaces: Vec<Replace> =
            behind.into_iter().map(|(r, text)| Replace { start: r.start, end: r.end, text }).collect();
        replaces.sort_by_key(|r| std::cmp::Reverse(r.start));
        let ahead = edits
            .into_iter()
            .map(|e| Replace {
                start: lsp::offset_of(after, e.range.start),
                end: lsp::offset_of(after, e.range.end),
                text: e.new_text,
            })
            .filter(|r| r.end <= before);
        replaces.extend(ahead);
        self.show(replaces, window, cx);
    }

    fn on_backend(&mut self, event: &BackendEvent, window: &mut Window, cx: &mut Context<Self>) {
        decor::backend_event(self, event, cx);
        crate::pydantic::on_event(self, event, cx);
        crate::csharpunused::on_event(self, event, cx);
        crate::pomdup::on_event(self, event, cx);
        crate::cucumber::on_event(self, event, cx);
        if let BackendEvent::Ide(IdeEvent::LspRefresh { server, kind: ide_core::event::LspRefreshKind::InlayHints }) =
            event
            && (self.path.extension().is_some_and(|e| e == "dart")
                || ide_host::ops::lsp::lsp_document_servers(&self.backend.host, &self.backend.window, self.doc)
                    .is_ok_and(|servers| servers.contains(server)))
            && let Some(provider) = self.provider.clone()
        {
            self.hints.lookup_inlay(&provider, &self.state, std::time::Duration::ZERO, 0, cx);
        }
        self.refactoring_event(event, cx);
        if let BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. }) = event
            && self.manifest.as_mut().is_some_and(|check| check.again_if_failed())
        {
            cx.notify();
        }
        if matches!(event, BackendEvent::Ide(IdeEvent::SettingsChanged { .. })) {
            self.plugin_marks.ask_again();
            let settings = self.backend.effective();
            self.features = theme::code_features(settings.editor.ligatures);
            let (known, editorconfig, detected) = &self.format_inputs;
            self.format_indent =
                crate::indent::effective(&settings, &self.language, *known, editorconfig.as_ref(), None);
            let indent = crate::indent::effective(&settings, &self.language, *known, editorconfig.as_ref(), *detected);
            self.state.update(cx, |state, cx| {
                state.set_tab_size(TabSize { tab_size: indent.width(), hard_tabs: !indent.insert_spaces }, cx);
            });
            self.margin_column = Backend::hard_wrap_of(&settings, &self.language);
            crate::viewopts::reapply(&self.state, &self.path, self.provider.is_none(), &settings, window, cx);
            if lsp::is_c_family(&self.path) || self.language.starts_with(crate::customtype::ID_PREFIX) {
                self.state.update(cx, |s, cx| s.refresh_semantic_tokens(window, cx));
            }
            if let Some(provider) = self.provider.clone() {
                // Hints already on screen follow the inlay options at once, not at the next edit.
                let state = self.state.clone();
                self.hints.refilter_inlays(&settings.editor, &provider, &state, cx);
            }
            self.decor.look = crate::rainbow::Look::of(&settings);
            crate::rainbow::set_look(self.decor.look, cx);
            cx.notify();
        }
        let ours = match event {
            BackendEvent::Ide(IdeEvent::DocPatched { doc, .. }) => *doc == self.doc,
            BackendEvent::Edited { doc, client, .. } | BackendEvent::Snapshot { doc, client, .. } => {
                *doc == self.doc && *client == self.client
            }
            _ => false,
        };
        if ours && (self.state.read(cx).is_composing() || !self.held.is_empty()) {
            self.held.push(event.clone());
            return self.watch_composition(window, cx);
        }
        self.apply_backend(event, window, cx);
    }

    /// The host detected another language for the document (File Types, Override File Type): the open
    /// view takes its highlighting, indentation and margin, and keeps its text, caret and selection.
    fn change_language(&mut self, language: String, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.backend.effective();
        // A large file opened without highlighting stays without it.
        if !self.state.read(cx).language_name().is_empty() && self.highlighting != Highlighting::None {
            let grammar = crate::syntax::grammar_of(&self.backend.host, &language);
            crate::indent::install_editing(&self.backend.host, &language, &grammar, cx);
            self.state.update(cx, |s, cx| s.set_highlighter(grammar, cx));
        }
        self.format_inputs.0 = crate::indent::convention(&self.backend.host, &language);
        let (known, editorconfig, detected) = &self.format_inputs;
        self.format_indent = crate::indent::effective(&settings, &language, *known, editorconfig.as_ref(), None);
        self.indent = crate::indent::effective(&settings, &language, *known, editorconfig.as_ref(), *detected);
        let indent = self.indent;
        self.state.update(cx, |state, cx| {
            state.set_tab_size(TabSize { tab_size: indent.width(), hard_tabs: !indent.insert_spaces }, cx);
        });
        self.tab_size = indent.tab_size;
        self.margin_column = Backend::hard_wrap_of(&settings, &language);
        let custom = |l: &str| l.starts_with(crate::customtype::ID_PREFIX);
        let recolour = custom(&self.language) || custom(&language);
        self.language = language;
        if recolour {
            self.state.update(cx, |s, cx| s.refresh_semantic_tokens(window, cx));
        }
        cx.notify();
    }

    /// Remembers the refactoring that just changed this file, and follows the host when it undoes or redoes it.
    fn refactoring_event(&mut self, event: &BackendEvent, cx: &mut Context<Self>) {
        match event {
            BackendEvent::Ide(IdeEvent::WorkspaceEditApplied { id, paths, changed, .. })
                if paths.iter().any(|p| p.0 == self.path) =>
            {
                let touched = changed.as_ref().is_none_or(|c| c.contains(&self.doc));
                self.refactor = Some(Refactor {
                    id: *id,
                    hash: recovery::hash(&self.text(cx)),
                    undone: false,
                    file_move: false,
                    touched,
                });
            }
            BackendEvent::Refactored { id, redo, file_move, result }
                if self.refactor.is_some_and(|r| r.id == *id && r.file_move == *file_move) =>
            {
                self.host_undo = false;
                self.state.update(cx, |s, _| s.set_history_paused(false));
                match result {
                    Ok(_) => {
                        if self.refactor.is_some_and(|r| r.touched) {
                            self.state.update(cx, |s, _| s.skip_history_step(*redo));
                        }
                        self.refactor = self.refactor.filter(|r| !r.file_move).map(|r| Refactor {
                            hash: recovery::hash(&self.text(cx)),
                            undone: !*redo,
                            ..r
                        });
                    }
                    Err(e) => {
                        self.refactor = None;
                        self.say(Level::Error, e.to_string(), cx);
                    }
                }
            }
            _ => {}
        }
    }

    /// cmd-Z and cmd-shift-Z right after a refactoring go to the host, which reverts or reapplies every file at once.
    fn history_key(&mut self, redo: bool, cx: &mut Context<Self>) {
        let Some(r) = self.refactor else { return };
        if r.undone != redo || r.hash != recovery::hash(&self.text(cx)) {
            return;
        }
        cx.stop_propagation();
        cx.emit(DocEvent::Refactoring { id: r.id, redo, file_move: r.file_move });
    }

    /// The Project tree moved this file, or updated its references, as file move `id`: undo goes to the host while the
    /// text is still what the move left.
    pub fn remember_file_move(&mut self, id: u32, cx: &mut Context<Self>) {
        self.refactor =
            Some(Refactor { id, hash: recovery::hash(&self.text(cx)), undone: false, file_move: true, touched: true });
    }

    /// Refactoring `id` moved this file here, or its undo moved it back: the host takes that back or repeats it.
    fn remember_refactoring(&mut self, id: u32, undone: bool, cx: &mut Context<Self>) {
        self.refactor =
            Some(Refactor { id, hash: recovery::hash(&self.text(cx)), undone, file_move: false, touched: false });
    }

    /// The text is still what a refactoring left, so the next undo goes to the host.
    pub fn refactoring(&self) -> bool {
        self.refactor.is_some_and(|r| !r.undone)
    }

    /// Edits that come from the host while a refactoring is undone stay out of the history.
    fn pause_for(&mut self, id: u32, file_move: bool, cx: &mut Context<Self>) {
        if self.refactor.is_some_and(|r| r.id == id && r.file_move == file_move) {
            self.host_undo = true;
            self.state.update(cx, |s, _| s.set_history_paused(true));
        }
    }

    /// Marked text is not in the mirror yet, so a patch now would land at the wrong offsets: it waits
    /// until the composition ends, ends by being cancelled, or the tab is saved.
    fn watch_composition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.watching.is_some() {
            return;
        }
        self.watching = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(20)).await;
                let done = this.update_in(cx, |this, window, cx| {
                    let release = !this.state.read(cx).is_composing() || this.save_wanted;
                    if release {
                        this.watching = None;
                        this.release_held(window, cx);
                    }
                    release
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        }));
    }

    fn release_held(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.held.is_empty() || (self.state.read(cx).is_composing() && !self.save_wanted) {
            return;
        }
        self.watching = None;
        for event in std::mem::take(&mut self.held) {
            self.apply_backend(&event, window, cx);
        }
    }

    fn apply_backend(&mut self, event: &BackendEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            BackendEvent::Ide(IdeEvent::DocPatched { doc, base_version, version, changes, .. }) if *doc == self.doc => {
                let quiet = self.quiet.iter().position(|v| v == version).map(|i| self.quiet.remove(i)).is_some();
                let replaces =
                    self.sync.patch(*base_version, *version, ide_core::ChangeSet { changes: changes.clone() });
                if quiet && !replaces.is_empty() {
                    // The editor cannot map its steps through a foreign edit, so they would undo at the wrong place.
                    self.state.update(cx, |s, _| s.set_history_paused(true));
                    self.show_from(replaces, true, window, cx);
                    self.state.update(cx, |s, _| {
                        s.set_history_paused(false);
                        s.clear_history();
                    });
                } else {
                    self.show(replaces, window, cx);
                }
            }
            BackendEvent::Ide(IdeEvent::DocDirty { doc, dirty, .. }) if *doc == self.doc => {
                self.backend_dirty = *dirty;
                if !dirty {
                    (self.conflict, self.idle_refused) = (None, false);
                    if !self.saving {
                        self.base = Some(recovery::hash(&self.text(cx)));
                    }
                    if self.sync.is_idle() {
                        self.rec_first = None;
                        self.recovery.delete(&self.path);
                    } else {
                        self.recovery_touch(cx);
                    }
                }
            }
            BackendEvent::Ide(IdeEvent::DocDiskConflict { doc, deleted, .. }) if *doc == self.doc => {
                self.conflict = Some(*deleted);
                self.gone &= *deleted;
            }
            BackendEvent::Ide(IdeEvent::DocLanguage { doc, language, .. })
                if *doc == self.doc && language.0 != self.language =>
            {
                self.change_language(language.0.clone(), window, cx);
            }
            BackendEvent::Ide(IdeEvent::DocEncoding { doc, encoding, line_ending, has_bom }) if *doc == self.doc => {
                self.has_bom = *has_bom;
                self.encoding = encoding.clone();
                self.line_ending = line_ending.clone();
            }
            BackendEvent::Ide(IdeEvent::DocReadOnly { doc, read_only })
                if *doc == self.doc && self.library.is_none() =>
            {
                self.set_read_only(*read_only, cx);
            }
            BackendEvent::Edited { doc, client, result } if *doc == self.doc && *client == self.client => {
                let replaces = match result {
                    Ok(version) => {
                        let replaces = self.sync.edit_ok(*version);
                        self.publish_unsent();
                        if let Some((base_version, version, changes)) = self.sync.take_acked() {
                            cx.emit(DocEvent::Acked { base_version, version, changes });
                        }
                        crate::importpaste::synced(self, cx);
                        replaces
                    }
                    Err(e) => {
                        self.sync.edit_failed(e.kind, e.message.clone());
                        Vec::new()
                    }
                };
                self.show(replaces, window, cx);
            }
            BackendEvent::Snapshot { doc, client, result } if *doc == self.doc && *client == self.client => {
                match &**result {
                    Ok(info) => {
                        let replaces = self.sync.snapshot(&info.text, info.version);
                        self.show(replaces, window, cx);
                    }
                    Err(e) => self.sync.snapshot_failed(e.message.clone()),
                }
            }
            BackendEvent::Saved { doc, result } if *doc == self.doc && self.owner.is_none() => {
                self.saving = false;
                let idle = std::mem::take(&mut self.save_idle);
                match result {
                    Ok(()) => {
                        (self.conflict, self.gone, self.idle_refused) = (None, false, false);
                        self.base = self.save_base.take().or(self.base);
                        self.ktlint_check(cx);
                        self.detekt_check(cx);
                        self.check_requirements(cx);
                        if self.path.file_name().is_some_and(|n| n == "go.mod") && self.edits != self.edits_at_save {
                            self.tidy_due = true;
                        }
                        self.edits_at_save = self.edits;
                        if let Some(b) = &self.bundle {
                            b.update(cx, |b, cx| b.recheck(cx));
                        }
                        cx.emit(DocEvent::Saved);
                    }
                    Err(e) => {
                        self.save_base = None;
                        self.idle_refused |= idle;
                        cx.emit(DocEvent::SaveFailed(e.message.clone()))
                    }
                }
            }
            BackendEvent::SaveRefused { doc } if *doc == self.doc && self.owner.is_none() => {
                self.saving = false;
                self.save_base = None;
                self.idle_refused |= std::mem::take(&mut self.save_idle);
                // The host reports whether the file was deleted; until then, it changed.
                self.conflict.get_or_insert(false);
                cx.emit(DocEvent::SaveRefused);
            }
            BackendEvent::SaveEdits { doc, result } if *doc == self.doc && self.owner.is_none() => {
                self.saving = false;
                // A failed action (no language server) or text typed meanwhile leaves the file as it is.
                if let Ok(found) = result
                    && !found.edits.is_empty()
                    && self.edits == self.step_at
                {
                    let found = found.clone();
                    let before = self.edits;
                    let changed = self.state.update(cx, |state, cx| {
                        let old = state.text().clone();
                        apply_text_edits(state, &found.edits, &found.moves, window, cx);
                        &old != state.text()
                    });
                    // The next step waits for `on_edits`, which sends this text to the host first.
                    if changed && self.edits == before {
                        cx.notify();
                        return;
                    }
                }
            }
            BackendEvent::Reloaded { doc, result } if *doc == self.doc && self.owner.is_none() => match result {
                Ok(()) => self.base = Some(recovery::hash(&self.text(cx))),
                Err(e) => cx.emit(DocEvent::SaveFailed(e.message.clone())),
            },
            _ => return,
        }
        self.pump(cx);
        cx.notify();
    }

    /// An echo the editor never reported (it normalised the text, or a replace changed nothing) would
    /// switch the length check off and swallow a later equal edit: once the events are in, take the
    /// editor's text as it is.
    fn settle_echoes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sync.has_echoes() {
            return;
        }
        let view = cx.entity();
        window.defer(cx, move |_, cx| {
            view.update(cx, |this, cx| {
                if this.sync.has_echoes() {
                    let text = this.state.read(cx).text().to_string();
                    this.sync.replace_local(&text);
                    this.pump(cx);
                    cx.notify();
                }
            })
        });
    }

    /// Puts what the backend changed into the editor, keeping the selection where it was.
    fn show(&mut self, replaces: Vec<Replace>, window: &mut Window, cx: &mut Context<Self>) {
        self.show_from(replaces, false, window, cx);
    }

    /// [`Self::show`]; `sibling` when another view of the document made the change.
    fn show_from(&mut self, replaces: Vec<Replace>, sibling: bool, window: &mut Window, cx: &mut Context<Self>) {
        if replaces.is_empty() {
            return;
        }
        let before = self.state.read(cx).text().clone();
        let inside = self.call_inside.take();
        let locked = self.read_only;
        self.state.update(cx, |state, cx| {
            let selection = state.selected_range();
            let (mut start, mut end) = (selection.start, selection.end);
            let shift = |p: usize, r: &Replace| match p {
                p if p >= r.end => p + r.text.len() - (r.end - r.start),
                p if p > r.start => r.start + r.text.len(),
                p => p,
            };
            let mut edits = Vec::with_capacity(replaces.len());
            for r in &replaces {
                edits.push((r.start..r.end, r.text.clone()));
                (start, end) = (shift(start, r), shift(end, r));
            }
            let landed = |r: &&Replace| inside.is_some_and(|at| r.start <= at && at <= r.end && r.text.ends_with("()"));
            if selection.is_empty() && inside == Some(selection.start) && replaces.iter().any(|r| landed(&r)) {
                (start, end) = (start - 1, end - 1);
            }
            if locked {
                state.set_readonly(false, cx);
            }
            state.edit_atomic(&edits, &[(start..end, false)], window, cx);
            if locked {
                state.set_readonly(true, cx);
            }
        });
        // The host's own changes reach every view: the one that owns the document moves the marks.
        if *self.state.read(cx).text() != before {
            let moved = sibling || self.owner.as_ref().is_some_and(|o| o.upgrade().is_some());
            self.replaced = Some(if moved { Replaced::Moved } else { Replaced::Text(before.to_string()) });
        }
        self.settle_echoes(window, cx);
    }

    /// The project's machine is out of reach: edits stay here until [`DocView::reopened`].
    pub fn set_offline(&mut self) {
        (self.offline, self.reopening) = (true, false);
        (self.saving, self.save_steps) = (false, None);
    }

    /// The file could not be opened again: a save that waited for it is refused.
    fn reopen_failed(&mut self, cx: &mut Context<Self>) {
        self.reopening = false;
        self.pump(cx);
    }

    /// The project's machine is back and has the file open as `info`: the same document, or a fresh one when its
    /// server was started again.
    pub(crate) fn reopened(
        &mut self,
        info: &ide_workspace::DocumentInfo,
        restarted: bool,
        keep: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        (self.offline, self.reopening) = (false, false);
        if info.id == self.doc && !restarted {
            self.sync.resync();
        } else {
            self.doc = info.id;
            self.backend_dirty = info.dirty;
            let replaces = self.sync.reopened(&info.text, info.version, keep);
            self.show(replaces, window, cx);
        }
        self.pump(cx);
        cx.notify();
    }

    /// Sends what is due: the next sync request, then a wanted reload or save once the backend has
    /// everything the editor has typed.
    fn pump(&mut self, cx: &mut Context<Self>) {
        if self.reopening {
            return;
        }
        if self.offline {
            self.reload_wanted = false;
            if std::mem::take(&mut self.save_wanted) && !std::mem::take(&mut self.save_auto) {
                let why = crate::locale::text("not connected, the text is kept here");
                cx.emit(DocEvent::SaveFailed(format!("{}: {why}", self.name())));
            }
            return;
        }
        let (doc, client) = (self.doc, self.client);
        match self.sync.next_request() {
            Some(Request::Edit { base_version, changes }) => self.backend.call_ordered(move |host, w| async move {
                let result = ops::doc::doc_edit(&host, &w, doc, base_version, changes).await;
                BackendEvent::Edited { doc, client, result }
            }),
            Some(Request::Snapshot) => self.backend.call_ordered(move |host, w| async move {
                let result = Box::new(ops::doc::doc_snapshot(&host, &w, doc).await);
                BackendEvent::Snapshot { doc, client, result }
            }),
            None => {}
        }
        self.publish_unsent();
        if let Some(failure) = self.sync.failure()
            && (self.save_wanted || self.reload_wanted)
        {
            self.save_wanted = false;
            self.reload_wanted = false;
            // The next save asks for its actions on save afresh.
            self.save_steps = None;
            cx.emit(DocEvent::SaveFailed(format!("{}: {failure}", self.name())));
            return;
        }
        if self.siblings_failed() && (self.save_wanted || self.reload_wanted) {
            self.save_wanted = false;
            self.reload_wanted = false;
            // The next save asks for its actions on save afresh.
            self.save_steps = None;
            cx.emit(DocEvent::SaveFailed(format!("{}: the other view's text did not reach the host", self.name())));
            return;
        }
        if !self.sync.is_idle() || self.saving || self.siblings_unsent() {
            return;
        }
        if self.reload_wanted {
            self.reload_wanted = false;
            self.backend.call_ordered(move |host, w| async move {
                let result = ops::doc::doc_reload_from_disk(&host, &w, doc).await;
                BackendEvent::Reloaded { doc, result }
            });
        } else if self.save_wanted {
            // Tools › Actions on Save: Optimize Imports, Code Cleanup, then Reformat Code, each on the text the last
            // one left.
            let (host, window) = (&self.backend.host, &self.backend.window);
            let script = is_script_language(&self.language);
            let steps = self.save_steps.get_or_insert_with(|| {
                let settings = crate::backend::effective_settings(host, window);
                let imports = settings.actions_on_save.optimize_imports;
                let cleanup = settings.actions_on_save.cleanup;
                let rearrange = settings.actions_on_save.rearrange;
                let wanted = [
                    (SaveStep::Source("source.removeUnusedImports", 0), imports && script),
                    (SaveStep::OptimizeImports, imports),
                    (SaveStep::Rearrange, rearrange),
                    // `source.fixAll` of each server in turn: vtsls, then ESLint.
                    (SaveStep::Source("source.fixAll", 0), cleanup),
                    (SaveStep::Source("source.fixAll", 1), cleanup),
                    (SaveStep::Reformat, settings.editor.format_on_save),
                ];
                wanted
                    .into_iter()
                    .filter(|(_, on)| *on && !self.read_only && !self.save_idle)
                    .map(|(step, _)| step)
                    .collect()
            });
            if !steps.is_empty() {
                let step = steps.remove(0);
                self.saving = true;
                self.step_at = self.edits;
                let format = self.format_indent;
                self.backend.call_ordered(move |host, w| async move {
                    let result = save_step(&host, &w, doc, step, format).await;
                    BackendEvent::SaveEdits { doc, result }
                });
                return;
            }
            self.save_steps = None;
            self.save_wanted = false;
            self.saving = true;
            self.save_base = Some(recovery::hash(&self.text(cx)));
            if std::mem::take(&mut self.save_auto) {
                self.backend.call_ordered(move |host, w| async move {
                    match ops::doc::doc_autosave(&host, &w, doc).await {
                        Ok(false) => BackendEvent::SaveRefused { doc },
                        result => BackendEvent::Saved { doc, result: result.map(drop) },
                    }
                });
            } else {
                self.backend.call_ordered(move |host, w| async move {
                    let result = ops::doc::doc_save(&host, &w, doc).await;
                    BackendEvent::Saved { doc, result }
                });
            }
        }
    }
}

impl Render for DocView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _render = gpui_kit::frame_trace::stage("doc_view");
        let (delimited_bar, delimited_grid) = self.delimited_views(window, cx);
        let show_text = delimited_grid.is_none();
        self.list_open = self.state.read(cx).completion_menu_state().open;
        if self.decor.run_menu.is_some() && !self.focused(window, cx) {
            self.decor.run_menu = None;
        }
        let theme = cx.theme();
        let gone = self.gone.then(|| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(theme.warning.opacity(0.2))
                .debug_selector(|| "recovered-gone".to_owned())
                .child(div().flex_1().min_w_0().truncate().child(format!(
                    "{} no longer exists on disk. This is its unsaved text, recovered.",
                    self.path.display()
                )))
                .child(
                    Button::new("gone-save")
                        .small()
                        .label("Save")
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                )
                .child(
                    Button::new("gone-save-as")
                        .small()
                        .label("Save As\u{2026}")
                        .on_click(cx.listener(|this, _, _, cx| this.save_as(cx))),
                )
        });
        let bar = self.conflict.filter(|_| !self.gone).map(|deleted| {
            let text = if deleted { "This file was deleted on disk." } else { "This file changed on disk." };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(theme.warning.opacity(0.2))
                .child(div().flex_1().child(text))
                .child(
                    Button::new("reload")
                        .small()
                        .label("Load from disk")
                        .on_click(cx.listener(|this, _, _, cx| this.reload_from_disk(cx))),
                )
                .child(
                    Button::new("keep")
                        .small()
                        .label("Keep my version")
                        .on_click(cx.listener(|this, _, _, cx| this.keep_mine(cx))),
                )
        });
        let tidy = self.tidy_due.then(|| {
            div()
                .id("go-tidy-banner")
                .debug_selector(|| "go-tidy-banner".to_owned())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(theme.muted)
                .text_color(theme.muted_foreground)
                .child(div().flex_1().truncate().child("go.mod changed: the module requirements may need go mod tidy."))
                .child(Button::new("go-tidy").small().label("Go Mod Tidy").on_click(
                    cx.listener(|_, _, window, cx| window.dispatch_action(Box::new(crate::golang::GoModTidy), cx)),
                ))
                .child(Button::new("go-tidy-dismiss").small().label("Dismiss").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.tidy_due = false;
                        cx.notify();
                    },
                )))
        });
        let library = self.library.clone();
        let note = self.note.map(|text| {
            let name = if text.contains("too large") { "info" } else { "lock" };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(theme.muted)
                .text_color(theme.muted_foreground)
                .child(icons::icon(name, px(16.), cx))
                .child(text)
                .children(library.as_ref().map(|l| {
                    let shown = l.busy.is_some().then_some("Loading library sources\u{2026}").or(l.message);
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .children(shown.map(|m| div().child(m)))
                        .children(l.description.clone().map(|d| {
                            div()
                                .id("library-detail")
                                .debug_selector(|| "library-detail".to_owned())
                                .truncate()
                                .child(d)
                        }))
                        .children(l.links().into_iter().map(|label| {
                            let id = match label {
                                "Cancel" => "library-cancel",
                                "Download Sources" => "library-download",
                                _ => "library-choose",
                            };
                            div().debug_selector(move || id.to_owned()).child(
                                Button::new(id).small().label(label).on_click(cx.listener(
                                    move |this, _, window, cx| match id {
                                        "library-cancel" => this.cancel_sources(cx),
                                        _ => this.retrieve_sources(id == "library-choose", window, cx),
                                    },
                                )),
                            )
                        }))
                }))
        });
        if let Some(provider) = self.provider.clone() {
            let state = self.state.clone();
            self.hints.tick(&provider, &state, cx);
            self.hints.scrolled(&state, window, cx);
            if let Some(check) = self.manifest.as_mut() {
                check.tick(&self.path, &provider, &state, cx);
            }
        }
        if self.state.read(cx).focus_handle(cx).contains_focused(window, cx) {
            crate::rainbow::set_look(self.decor.look, cx);
            let [wrap, whitespace] = crate::viewopts::shown(&self.state, cx);
            crate::viewopts::sync_menu([wrap, whitespace, self.blame.read(cx).inline(), self.lens.on], cx);
        }
        let signature = self.hints.signature_popup(self.state.read(cx), cx);
        let at = (self.state.read(cx).text().len(), self.state.read(cx).cursor());
        self.quick.tick(at);
        if self.quick.stale(at) {
            self.quick.follow_caret(at, &cx.weak_entity(), cx);
        }
        let quick_doc = self.quick.view(&self.state.clone(), cx);
        let macro_popup = crate::macroexp::view(self, cx);
        let token_panel = crate::tokeninfo::view(self, cx);
        if std::mem::take(&mut self.focus_pending) {
            let grid = self.grid_focus().filter(|_| !show_text);
            let handle = grid.unwrap_or_else(|| self.state.read(cx).focus_handle(cx));
            if !self.overlay.update(cx, |o, _| o.keep_focus_for(handle.clone())) {
                handle.focus(window, cx);
            }
        }
        if self.fold_open && !self.state.read(cx).fold_candidates().is_empty() {
            self.fold_open = false;
            self.state.update(cx, crate::actions::fold_imports);
        }
        if self.pending_top.is_some() && self.state.read(cx).visible_row_range().is_some() {
            let top = self.pending_top.take().unwrap_or(0);
            self.state.update(cx, |s, cx| {
                let row = s.display_map().buffer_line_to_display_row(top);
                s.set_scroll_y_f64(-(row as f64) * f64::from(crate::viewopts::code_line_height()), cx)
            });
        }
        if std::mem::take(&mut self.reveal_pending) {
            // After this frame is laid out.
            let state = self.state.downgrade();
            cx.defer(move |cx| {
                state.update(cx, reveal_caret).ok();
            });
        }
        crate::rename::tick(self, window, cx);
        decor::tick(self, cx);
        crate::rainbow::tick(self, cx);
        crate::plugins::decorations::tick(self, cx);
        crate::vim::tick(self, window, cx);
        lens::tick(self, cx);
        crate::find::tick(self, cx);
        let find_bar = crate::find::bar(self, cx);
        let crumbs = deco_ui::breadcrumbs(self, cx);
        let rename_hint = crate::rename::hint(self, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(self.is_sql(), |d| d.key_context("SqlEditor"))
            .when(self.language == "python", |d| d.key_context("PythonEditor"))
            .when(self.language == "ruby", |d| d.key_context("RubyEditor"))
            .when(self.language == "rust", |d| d.key_context("RustEditor"))
            .when(matches!(self.language.as_str(), "markdown" | "mdx"), |d| d.key_context("MarkdownEditor"))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|_, _, window, cx| window.dispatch_action(crate::lsp::NavBack.boxed_clone(), cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|_, _, window, cx| window.dispatch_action(crate::lsp::NavForward.boxed_clone(), cx)),
            )
            .on_action(cx.listener(|this, _: &crate::blame::ToggleAnnotate, _, cx| {
                this.blame.update(cx, |b, cx| b.toggle_annotate(cx))
            }))
            .on_action(cx.listener(|this, _: &FindReferences, window, cx| this.find_references(window, cx)))
            .on_action(cx.listener(|this, _: &ShowUsages, window, cx| this.show_usages_popup(window, cx)))
            .on_action(cx.listener(|this, _: &crate::fileusages::FindUsagesInFile, _, cx| {
                crate::fileusages::find(this, cx);
            }))
            .on_action(cx.listener(|this, _: &NextProblem, window, cx| decor::goto_problem(this, true, window, cx)))
            .on_action(cx.listener(|this, _: &PrevProblem, window, cx| decor::goto_problem(this, false, window, cx)))
            .on_action(cx.listener(|this, _: &GotoSuperMethod, window, cx| this.super_method(window, cx)))
            .on_action(cx.listener(|this, _: &GotoRelated, window, cx| this.goto_related(window, cx)))
            .on_action(cx.listener(|this, _: &crate::lsp::SwitchHeaderSource, w, cx| this.switch_header_source(w, cx)))
            .on_action(cx.listener(|this, _: &RenameSymbol, window, cx| crate::rename::start(this, window, cx)))
            .on_action(cx.listener(|this, _: &FormatDocument, window, cx| this.format_document(window, cx)))
            .on_action(cx.listener(|this, _: &crate::reformat::ReformatFile, w, cx| this.reformat_file(w, cx)))
            .on_action(cx.listener(|this, _: &crate::actions::ReformatChangedText, window, cx| {
                this.format_scope(None, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::menus::RunContext, w, cx| this.run_context(false, w, cx)))
            .on_action(cx.listener(|this, _: &crate::menus::DebugContext, w, cx| this.run_context(true, w, cx)))
            .on_action(
                cx.listener(|this, _: &crate::templates::InsertLiveTemplate, w, cx| this.insert_live_template(w, cx)),
            )
            .on_action(cx.listener(|this, _: &crate::templates::SurroundWith, w, cx| this.surround_with(false, w, cx)))
            .on_action(cx.listener(|this, _: &crate::templates::SurroundWithLiveTemplate, w, cx| {
                this.surround_with(true, w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ExpandMacroRecursively, window, cx| crate::macroexp::expand(this, window, cx)),
            )
            .on_action(cx.listener(|this, _: &crate::kmpactuals::GenerateMissingActuals, window, cx| {
                crate::kmpactuals::run(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &GotoImplementation, window, cx| {
                this.goto_kind(ide_lsp::types::GotoKind::Implementation, "Implementations", window, cx)
            }))
            .on_action(cx.listener(|this, _: &GotoTypeDeclaration, window, cx| {
                this.goto_kind(ide_lsp::types::GotoKind::TypeDefinition, "Type declarations", window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::lsp::GotoSourceDefinition, window, cx| {
                    this.source_definition(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &crate::lsp::GotoProjectConfig, window, cx| {
                this.open_typescript_file(ide_lsp::types::TypeScriptFile::ProjectConfig, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::lsp::OpenTsServerLog, window, cx| {
                this.open_typescript_file(ide_lsp::types::TypeScriptFile::ServerLog, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::lsp::RestartTypeScriptService, window, cx| {
                this.restart_typescript(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ApplyQuickFix, w, cx| this.apply_quick_fix(w, cx)))
            .on_action(cx.listener(|this, _: &GenerateCode, w, cx| this.actions_only(Only::Generate, w, cx)))
            .on_action(cx.listener(|this, _: &crate::memberchooser::OverrideMethods, w, cx| {
                if this.language == "java" {
                    this.start_generate(ide_lsp::jdtls::JavaGenerate::Override, w, cx)
                } else {
                    this.actions_only(Only::Generate, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &crate::memberchooser::ImplementMethods, w, cx| {
                if this.language == "java" {
                    this.start_generate(ide_lsp::jdtls::JavaGenerate::Implement, w, cx)
                } else {
                    this.actions_only(Only::Generate, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorThis, w, cx| this.actions_only(Only::Refactor, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorMove, w, cx| {
                if this.language == "python" {
                    this.start_python_move(w, cx)
                } else if this.language == "http" {
                    this.start_request_move(w, cx)
                } else {
                    this.actions_only(Only::Move, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorVariable, w, cx| this.actions_only(Only::Variable, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorConstant, w, cx| this.actions_only(Only::Constant, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorMethod, w, cx| this.actions_only(Only::Method, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorInline, w, cx| this.actions_only(Only::Inline, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorParameter, w, cx| {
                if this.language == "kotlin" {
                    this.start_introduce(false, w, cx)
                } else {
                    this.actions_only(Only::Parameter, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorField, w, cx| {
                if this.language == "kotlin" {
                    this.start_introduce(true, w, cx)
                } else {
                    this.actions_only(Only::Field, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorSignature, w, cx| {
                if matches!(this.language.as_str(), "java" | "kotlin" | "python" | "go") {
                    this.start_signature(w, cx)
                } else {
                    this.actions_only(Only::Signature, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorInterface, w, cx| {
                if matches!(this.language.as_str(), "java" | "kotlin") {
                    this.start_interface(w, cx)
                } else {
                    this.actions_only(Only::Interface, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorSuperclass, w, cx| {
                if this.language.as_str() == "kotlin" {
                    this.start_superclass(w, cx)
                } else {
                    this.say(Level::Info, "Extract Superclass works on Kotlin classes".into(), cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorTypeAlias, w, cx| this.actions_only(Only::TypeAlias, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorSafeDelete, w, cx| this.safe_delete(w, cx)))
            .on_action(cx.listener(|this, _: &RefactorPullUp, w, cx| {
                this.start_hierarchy(ide_lsp::types::HierarchyRefactoring::PullUp, w, cx)
            }))
            .on_action(cx.listener(|this, _: &RefactorPushDown, w, cx| {
                this.start_hierarchy(ide_lsp::types::HierarchyRefactoring::PushDown, w, cx)
            }))
            .when(self.language == "java" && !self.read_only, |d| {
                d.on_action(cx.listener(|this, _: &ConvertJavaToKotlin, w, cx| this.convert_to_kotlin(w, cx)))
            })
            .when(self.language == "kotlin", |d| {
                d.on_action(cx.listener(|this, _: &crate::tsclient::GenerateTypeScriptClient, w, cx| {
                    this.generate_ts_client(w, cx)
                }))
            })
            .when(self.language == "kotlin" && !self.read_only, |d| {
                d.on_action(cx.listener(|this, _: &crate::kotlinfill::FillMissingArguments, w, cx| {
                    this.fill_arguments(false, w, cx)
                }))
                .on_action(
                    cx.listener(|this, _: &crate::kotlinfill::FillAllArguments, w, cx| {
                        this.fill_arguments(true, w, cx)
                    }),
                )
            })
            .on_action(cx.listener(|this, _: &crate::lsp::ChooseLookupItemReplace, w, cx| {
                // Without an open list the key goes on to its next binding.
                if !this.accept_on_tab(w, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ParameterInfo, _, cx| {
                if let Some(provider) = this.provider.clone() {
                    let state = this.state.clone();
                    this.hints.show_signature(&provider, &state, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &crate::lsp::ShowMacroExpansion, window, cx| {
                if let Some(provider) = this.provider.clone() {
                    let (state, view) = (this.state.clone(), cx.entity());
                    this.quick.close();
                    window.defer(cx, move |_, cx| {
                        crate::quickdoc::QuickDoc::open_macro_expansion(view, &provider, &state, cx)
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &crate::lsp::ExpressionTypeInfo, window, cx| {
                if let Some(provider) = this.provider.clone() {
                    let (state, view) = (this.state.clone(), cx.entity());
                    this.quick.close();
                    this.key_hover = true;
                    window.defer(cx, move |_, cx| crate::quickdoc::QuickDoc::open_type(view, &provider, &state, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &crate::lsp::ExternalDocumentation, _, cx| {
                crate::pydoc::open_external(this, cx);
            }))
            .on_action(cx.listener(|this, _: &QuickDocumentation, window, cx| {
                if this.quick.pin_open() {
                    cx.notify();
                } else if let Some(provider) = this.provider.clone() {
                    let (state, view) = (this.state.clone(), cx.entity());
                    this.key_hover = true;
                    window.defer(cx, move |_, cx| crate::quickdoc::QuickDoc::open(view, &provider, &state, cx));
                }
            }))
            .capture_action(cx.listener(|this, action: &gpui_kit::base::input::Enter, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                if this.rename.is_some() {
                    this.rename_key(true, w, cx)
                } else if this.read_only {
                    if this.state.update(cx, |s, cx| s.route_overlay_action(Box::new(action.clone()), w, cx)) {
                        cx.stop_propagation();
                    }
                } else if !this.state.read(cx).code_action_menu_state().open
                    && (crate::smartkeys::enter(this, w, cx)
                        || crate::doccomment::enter(this, w, cx)
                        || crate::goblocks::enter(this, w, cx))
                {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, action: &gpui_kit::base::input::Escape, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                if this.read_only {
                    let handled = this.state.update(cx, |s, cx| {
                        if s.route_overlay_action(Box::new(action.clone()), w, cx) {
                            return true;
                        }
                        s.dismiss_completion_overlay(cx);
                        s.dismiss_code_action_overlay(cx);
                        if s.selections().len() > 1 {
                            let range = s.selected_range();
                            s.set_selected_range(range, cx);
                            return true;
                        }
                        false
                    });
                    if handled {
                        cx.stop_propagation();
                    }
                    return;
                }
                this.rename_key(false, w, cx)
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::Undo, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                this.snippet = None;
                this.rename_key(false, w, cx);
                this.history_key(false, cx)
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::Redo, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                this.snippet = None;
                this.history_key(true, cx)
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                if std::mem::take(&mut this.plain_tab) {
                    this.rename_key(true, w, cx);
                } else if this.snippet_step(true, cx)
                    || this.expand_template(w, cx)
                    || crate::smartkeys::table_tab(this, true, cx)
                {
                    cx.stop_propagation();
                } else {
                    this.rename_key(true, w, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &OutdentInline, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                if this.snippet_step(false, cx) || crate::smartkeys::table_tab(this, false, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if !this.list_open {
                        this.snippet = None;
                    }
                    let menu = this.decor.run_menu.take().is_some();
                    if menu {
                        cx.stop_propagation();
                        cx.notify();
                    }
                    if this.has_card() {
                        this.close_card(window, cx);
                        cx.stop_propagation();
                    }
                    if this.moving.is_some() {
                        this.close_move_card(window, cx);
                        cx.stop_propagation();
                    }
                    let closed = this.hints.close_signature() | this.quick.close_unpinned() | this.macros.close();
                    let editing = this.state.read(cx).focus_handle(cx).is_focused(window);
                    if closed
                        || (editing
                            && !menu
                            && !this.list_open
                            && this.rename.is_none()
                            && this.close_token_inspector())
                    {
                        cx.notify();
                    }
                }
            }))
            .children(note)
            .children(
                (self.path.file_name().is_some_and(|p| p == "pubspec.yaml")
                    && crate::flutter::is_pubspec(&self.path, &self.text(cx)))
                .then(|| crate::flutter::banner(cx)),
            )
            .children(self.requirements.clone().and_then(|r| crate::requirements::banner(&r, &self.path, cx)))
            .children(self.missing_interpreter(cx).map(|text| crate::python::banner(text, cx)))
            .children(self.load_changes.clone().and_then(|c| crate::loadchanges::banner(&c, &self.path, cx)))
            .children(gone)
            .children(self.bundle.clone().and_then(|b| crate::bundler::banner(&b, cx)))
            .children(bar)
            .children(tidy)
            .children(find_bar)
            .map(|d| crate::recorder::observe(d, cx))
            .map(|d| crate::actions::attach(d, cx))
            .when(crate::study::supports_records(&self.path), |d| d.child(crate::study::records_button()))
            .when(crate::study::is_dot(&self.path), |d| d.child(crate::study::preview_button()))
            .when(self.is_sql(), |d| d.child(self.sql_bar(cx)))
            .on_action(cx.listener(|this, _: &ToggleHeader, _, cx| this.toggle_header(cx)))
            .children(delimited_bar)
            .children(delimited_grid)
            .when(show_text, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_row()
                        .children(crate::blame::Blame::strip(&self.blame, cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .relative()
                                .font_features(self.features.clone())
                                .capture_any_mouse_down(cx.listener(Self::gutter_click))
                                .id("doc-text")
                                .on_mouse_move(
                                    cx.listener(|this, event, _, cx| crate::plugins::markers::hovered(this, event, cx)),
                                )
                                .on_hover(cx.listener(|this, over: &bool, _, cx| {
                                    if !over && this.marker_tip.take().is_some() {
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    Editor::new(&self.state)
                                        .xsmall()
                                        .readonly(self.read_only)
                                        .h(relative(1.))
                                        .bordered(false)
                                        .text_size(crate::viewopts::code_size())
                                        .line_height(crate::viewopts::code_line_height())
                                        .gutter_style(
                                            theme::gutter_style(theme::palette(cx)).with_gap(metrics::GUTTER_GAP),
                                        ),
                                )
                                .child(lens::paint(self, cx))
                                .children(self.plugin_labels(cx))
                                .child(self.hints.paint_bulb(&self.state, cx))
                                .children(signature)
                                .children(quick_doc)
                                .children(macro_popup)
                                .children(token_panel)
                                .children(self.hierarchy_view(cx))
                                .children(self.java_card_view(cx))
                                .children(self.move_card_view(cx))
                                .children(self.chooser_view(cx))
                                .children(crate::fieldchooser::render(self, cx))
                                .children(deco_ui::overlays(self, cx))
                                .children(crate::plugins::markers::tip(self, cx))
                                .children(self.plugin_marks.more_menu(cx))
                                .children(crate::ctxmenu::menu_view(self, window, cx))
                                .children(self.surround.as_ref().map(|s| crate::tplui::view(s, &cx.entity(), cx)))
                                .child(self.blame.clone()),
                        ),
                )
            })
            .when_some(self.sql_console.clone(), |d, console| d.child(div().h(relative(0.38)).min_h_0().child(console)))
            .children(rename_hint)
            .children(crumbs)
    }
}

/// What Reformat Code says after changing `lines` lines.
pub fn formatted_message(lines: usize) -> String {
    match lines {
        0 => "No lines changed: content is already properly formatted".to_owned(),
        1 => "Formatted 1 line".to_owned(),
        n => format!("Formatted {n} lines"),
    }
}

/// The lines of the formatted text the edits touch, as IDEA counts "Formatted N lines".
pub fn formatted_lines(edits: &[ide_core::TextEdit]) -> usize {
    let mut sorted: Vec<_> = edits.iter().collect();
    sorted.sort_by_key(|e| (e.range.start.line, e.range.start.col));
    let (mut touched, mut shift) = (std::collections::BTreeSet::new(), 0i64);
    for e in sorted {
        let first = e.range.start.line as i64 + shift;
        let inserted = e.new_text.matches('\n').count() as i64;
        touched.extend(first..=first + inserted);
        shift += inserted - (e.range.end.line as i64 - e.range.start.line as i64);
    }
    touched.len()
}

/// An action on save (Tools › Actions on Save; Reformat Code on save is `editor.formatOnSave`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveStep {
    OptimizeImports,
    Rearrange,
    /// The first source action of this kind (or below it) of the n-th server that offers one.
    Source(&'static str, usize),
    Reformat,
}

/// TypeScript and JavaScript: their Optimize Imports removes unused imports first, as the web version does.
pub(crate) fn is_script_language(language: &str) -> bool {
    matches!(language, "typescript" | "typescriptreact" | "javascript" | "javascriptreact")
}

/// The edits of `action` to the file `path`, resolved first when the server leaves them to `codeAction/resolve`.
async fn action_edits(
    host: &ide_host::Host,
    window: &str,
    doc: DocId,
    path: &Path,
    action: Option<ide_lsp::types::CodeAction>,
) -> ide_core::IdeResult<Vec<ide_core::TextEdit>> {
    let edit = match action {
        Some(a) if a.edit.is_none() => ide_host::ops::lsp::lsp_resolve_code_action(host, window, doc, a).await?.edit,
        a => a.and_then(|a| a.edit),
    };
    Ok(edit
        .into_iter()
        .flat_map(|e| e.files)
        .filter_map(|f| match f {
            FileEdit::Edit { path: p, edits, .. } if p == path => Some(edits),
            _ => None,
        })
        .flatten()
        .collect())
}

/// The first enabled action of kind `kind` or below of the `nth` server (in answer order) that offers one.
pub(crate) fn nth_server_action(
    found: Vec<ide_lsp::types::CodeAction>,
    kind: &str,
    nth: usize,
) -> Option<ide_lsp::types::CodeAction> {
    let below = format!("{kind}.");
    let mut servers = Vec::new();
    found
        .into_iter()
        .filter(|a| {
            a.disabled_reason.is_none() && a.kind.as_deref().is_some_and(|k| k == kind || k.starts_with(&below))
        })
        .find(|a| {
            if !servers.contains(&a.server) {
                servers.push(a.server);
            }
            servers.len() == nth + 1 && servers[nth] == a.server
        })
}

/// The first enabled action of kind `source.organizeImports` or below; servers may answer with other kinds too.
pub(crate) fn organize_imports_action(found: Vec<ide_lsp::types::CodeAction>) -> Option<ide_lsp::types::CodeAction> {
    found.into_iter().find(|a| {
        a.disabled_reason.is_none()
            && a.kind
                .as_deref()
                .is_some_and(|k| k == "source.organizeImports" || k.starts_with("source.organizeImports."))
    })
}

struct TypedFormat {
    text: gpui_kit::component::input::Rope,
    caret: std::ops::Range<usize>,
    saves: u32,
    _task: Task<()>,
}

/// The edits `step` makes to `doc` as the host has it.
pub(crate) async fn save_step(
    host: &ide_host::Host,
    window: &str,
    doc: DocId,
    step: SaveStep,
    format: crate::indent::Indent,
) -> ide_core::IdeResult<ide_core::Rearrangement> {
    let plain = |edits: Vec<ide_core::TextEdit>| ide_core::Rearrangement { edits, moves: Vec::new() };
    match step {
        SaveStep::OptimizeImports => {
            let path = ops::doc::doc_snapshot(host, window, doc).await?.path;
            let at = Pos::new(0, 0);
            let kinds = vec!["source.organizeImports".to_owned()];
            let found =
                ide_host::ops::lsp::lsp_code_actions(host, window, doc, ide_core::Range { start: at, end: at }, kinds)
                    .await?;
            action_edits(host, window, doc, &path, organize_imports_action(found)).await.map(plain)
        }
        SaveStep::Rearrange => ops::doc::doc_rearrange(host, window, doc).await,
        SaveStep::Source(kind, nth) => {
            let path = ops::doc::doc_snapshot(host, window, doc).await?.path;
            let at = Pos::new(0, 0);
            let range = ide_core::Range { start: at, end: at };
            let found = ide_host::ops::lsp::lsp_code_actions(host, window, doc, range, vec![kind.to_owned()]).await?;
            action_edits(host, window, doc, &path, nth_server_action(found, kind, nth)).await.map(plain)
        }
        SaveStep::Reformat => {
            let options = ide_lsp::types::FormatOptions {
                tab_size: format.tab_size as u32,
                insert_spaces: format.insert_spaces,
                on_save: true,
                tool: None,
            };
            ide_host::ops::lsp::lsp_format(host, window, doc, None, options).await.map(plain)
        }
    }
}

/// Adds the rows `top..=bottom` to the touched rows, joining the parts it overlaps or adjoins.
fn touch(touched: &mut Vec<(usize, usize)>, top: usize, bottom: usize) {
    let (mut first, mut last) = (top, bottom);
    touched.retain(|&(a, b)| {
        let joins = a <= last.saturating_add(1) && first <= b.saturating_add(1);
        if joins {
            (first, last) = (first.min(a), last.max(b));
        }
        !joins
    });
    touched.push((first, last));
    if touched.len() > MAX_TOUCHED_PARTS {
        let (first, last) = touched.iter().fold((usize::MAX, 0), |(f, l), &(a, b)| (f.min(a), l.max(b)));
        *touched = vec![(first, last)];
    }
}

const MAX_TOUCHED_PARTS: usize = 256;

/// `edits` (UTF-16 positions in the current text) as one undo step; the carets keep their place in the text, and
/// follow the lines of `moves` (Rearrange Code) they sit in.
pub(crate) fn apply_text_edits(
    state: &mut EditorState,
    edits: &[ide_core::TextEdit],
    moves: &[ide_core::LineMove],
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    let mut ranges: Vec<(std::ops::Range<usize>, String)> = edits
        .iter()
        .map(|e| {
            (lsp::offset_of(state.text(), e.range.start)..lsp::offset_of(state.text(), e.range.end), e.new_text.clone())
        })
        .collect();
    ranges.sort_by_key(|(r, _)| r.start);
    let moved = (!moves.is_empty()).then(|| {
        let old = state.text().to_string();
        let mut new = String::with_capacity(old.len());
        let mut at = 0;
        for (r, text) in &ranges {
            new.push_str(&old[at..r.start]);
            new.push_str(text);
            at = r.end;
        }
        new.push_str(&old[at..]);
        (old, new)
    });
    let land = |offset: usize| match &moved {
        Some((old, new)) => through_moves(old, new, moves, offset).unwrap_or_else(|| shift_through(&ranges, offset)),
        None => shift_through(&ranges, offset),
    };
    let sels: Vec<crate::actions::Sel> = crate::actions::selections(state)
        .into_iter()
        .map(|s| crate::actions::Sel { anchor: land(s.anchor), head: land(s.head) })
        .collect();
    crate::actions::apply(state, crate::actions::Out { edits: ranges, sels }, window, cx);
}

/// Where `at` of `old` is in `new` when its line sits in the innermost of `moves`: the same place in the moved line.
fn through_moves(old: &str, new: &str, moves: &[ide_core::LineMove], at: usize) -> Option<usize> {
    let line = old[..at].matches('\n').count() as u32;
    let m = moves.iter().filter(|m| m.from <= line && line < m.end).min_by_key(|m| m.end - m.from)?;
    let column = at - old[..at].rfind('\n').map_or(0, |i| i + 1);
    let target = (m.to + line - m.from) as usize;
    let start = if target == 0 { 0 } else { new.match_indices('\n').nth(target - 1)?.0 + 1 };
    let end = new[start..].find('\n').map_or(new.len(), |i| start + i);
    Some((start + column).min(end))
}

/// Where `at` lands once `ranges` (sorted, in the text before them) are applied: moved by the edits before it,
/// at the end of the new text of an edit around it.
fn shift_through(ranges: &[(std::ops::Range<usize>, String)], at: usize) -> usize {
    let mut delta = 0isize;
    for (r, text) in ranges {
        if r.end <= at {
            delta += text.len() as isize - r.len() as isize;
        } else if r.start < at {
            return (r.start as isize + delta + text.len() as isize).max(0) as usize;
        }
    }
    (at as isize + delta).max(0) as usize
}

/// Applies formatter edits computed for document `version`; refused when the text moved on since.
pub async fn apply_format(
    host: &ide_host::Host,
    window: &str,
    path: PathBuf,
    edits: Vec<ide_core::TextEdit>,
    version: u32,
) -> ide_core::IdeResult<()> {
    let edit = WorkspaceEdit {
        files: vec![FileEdit::Edit { path: path.into(), edits, version: Some(version as i32) }],
        preconditions: Vec::new(),
    };
    ide_host::ops::lsp::apply_workspace_edit(host, window, edit).await.map_err(|e| {
        if e.kind == ide_core::error::ErrorKind::OutOfSync {
            ide_core::IdeError::new(e.kind, "The file changed while formatting, try again")
        } else {
            e
        }
    })
}

/// Whether the first `len` bytes of both texts are the same, so ranges inside them still point at what they did.
fn same_prefix(now: &str, asked: &str, len: usize) -> bool {
    matches!((now.get(..len), asked.get(..len)), (Some(a), Some(b)) if a == b)
}

#[cfg(test)]
mod format_tests {
    use super::{formatted_lines, nth_server_action, organize_imports_action, same_prefix, shift_through};
    use core::prelude::v1::test;
    use ide_core::{Pos, Range, TextEdit};

    #[test]
    fn a_caret_inside_a_formatted_range_counts_the_edits_before_it() {
        let edits = [(0..0, "x".to_owned()), (10..20, "abc".to_owned())];
        assert_eq!(shift_through(&edits, 15), 14);
        assert_eq!(shift_through(&edits, 5), 6);
        assert_eq!(shift_through(&edits, 25), 19);
        assert_eq!(shift_through(&edits, 10), 11);
        assert_eq!(shift_through(&[(2..8, String::new())], 5), 2);
    }

    #[test]
    fn late_edits_survive_typing_after_the_insertion_only() {
        assert!(same_prefix("foo.bar::new()", "foo.bar", 7));
        assert!(!same_prefix("fxo.bar", "foo.bar", 7));
        assert!(!same_prefix("foo", "foo.bar", 7));
    }

    fn edit(from: (u32, u32), to: (u32, u32), text: &str) -> TextEdit {
        TextEdit { range: Range { start: Pos::new(from.0, from.1), end: Pos::new(to.0, to.1) }, new_text: text.into() }
    }

    fn action(title: &str, kind: &str, disabled: Option<&str>) -> ide_lsp::types::CodeAction {
        serde_json::from_value(serde_json::json!({
            "title": title, "kind": kind, "isPreferred": false, "disabledReason": disabled,
            "edit": null, "command": null, "data": null, "server": 0
        }))
        .unwrap()
    }

    #[test]
    fn cleanup_on_save_takes_the_fix_all_of_each_server_in_turn() {
        let on = |title: &str, kind: &str, server: u32, disabled: Option<&str>| {
            let mut a = action(title, kind, disabled);
            a.server = ide_core::ServerId(server);
            a
        };
        let found = || {
            vec![
                on("Off", "source.fixAll.ts", 3, Some("no")),
                on("Sort", "source.organizeImports", 3, None),
                on("Fix all (ts)", "source.fixAll.ts", 3, None),
                on("Fix all (ts) again", "source.fixAll", 3, None),
                on("Fix all ESLint", "source.fixAll.eslint", 7, None),
            ]
        };
        let title = |nth| nth_server_action(found(), "source.fixAll", nth).map(|a| a.title);
        assert_eq!(title(0).as_deref(), Some("Fix all (ts)"));
        assert_eq!(title(1).as_deref(), Some("Fix all ESLint"));
        assert_eq!(title(2), None);
        assert!(nth_server_action(found(), "source.fixAllX", 0).is_none());
    }

    #[test]
    fn save_only_takes_an_enabled_organize_imports_action() {
        let found = vec![
            action("Fix typo", "quickfix", None),
            action("Off", "source.organizeImports", Some("no")),
            action("Sort", "source.organizeImports.biome", None),
        ];
        assert_eq!(organize_imports_action(found).unwrap().title, "Sort");
        assert!(organize_imports_action(vec![action("Fix typo", "quickfix", None)]).is_none());
    }

    #[test]
    fn lines_are_counted_in_the_new_text() {
        assert_eq!(formatted_lines(&[]), 0);
        assert_eq!(formatted_lines(&[edit((2, 0), (2, 3), "x")]), 1);
        // Two lines become three, then a later edit lands one line further down.
        assert_eq!(formatted_lines(&[edit((1, 0), (2, 0), "a\nb\nc\n"), edit((5, 0), (5, 1), "z")]), 5);
    }
}

enum DocOp {
    /// The path, and for a recovered file that no longer exists the permission bits it had (`Some(None)`: unknown).
    Open(
        PathBuf,
        Option<Option<u32>>,
        futures::channel::oneshot::Sender<ide_core::IdeResult<(DocumentInfo, bool, Library)>>,
    ),
    Close(DocId),
}

type Then = Box<dyn FnOnce(&mut Window, &mut App)>;

pub enum AreaEvent {
    /// Run a command of a Markdown file.
    Command(crate::mdcommands::Launch),
    /// A .NET assembly: it opens as its types.
    Assembly(PathBuf),
    /// A CSV or TSV file too large to edit: it opens as a read-only table.
    LargeTable(PathBuf),
    /// The host accepted an edit of the document.
    Edited {
        path: PathBuf,
        base_version: u32,
        version: u32,
        changes: ide_core::ChangeSet,
    },
    Saved(PathBuf),
    DartSaved(PathBuf),
    IgnoreSaved(PathBuf),
    Changed,
    Diff(PathBuf),
    StageHunk(PathBuf, u32, u32),
    CommitHunk(Box<crate::git::ShownHunk>),
    /// Find Usages of this file.
    FileUsages(PathBuf),
    Run(Box<ide_run::RunConfig>),
    Debug(Box<ide_run::RunConfig>),
    Coverage(Box<ide_run::RunConfig>),
    Profile(Box<ide_run::RunConfig>),
    Endpoint(Box<ide_host::ops::routes::Endpoint>),
    UrlRequest(String),
    /// Send request `index` of `text`, the buffer of the `.http` file `path`.
    Http {
        path: PathBuf,
        text: String,
        index: u32,
    },
    /// Open the notebook `path` in the notebook editor.
    Notebook(PathBuf),
    /// Resolve or Update Swift Packages on this `Package.swift`.
    SwiftPackage(crate::swift::PackageOperation, PathBuf),
    /// Sync Requirements from Imports on this requirements file.
    SyncRequirements(PathBuf),
    /// Install the dependencies of this package manifest.
    InstallDependencies(PathBuf),
    /// Undo in a tab the Project tree's file move `id` left: the tree takes the move back.
    UndoFileMove(u32),
    /// Save As wrote this file.
    Created(PathBuf),
    /// Rename… on the tab of this agent task.
    RenameAgentTask(String),
}

impl EventEmitter<AreaEvent> for EditorArea {}

/// A tab dragged by its title: the ghost under the pointer.
#[derive(Clone)]
struct DraggedDocTab {
    view: Entity<DocView>,
    from: usize,
    name: String,
}

impl Render for DraggedDocTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div().px(px(8.)).py(px(3.)).rounded(metrics::TAB_RADIUS).bg(p.tab_selected).child(self.name.clone())
    }
}

/// The tab being dragged, so that its own slot shows empty; the ghost dies with the drag.
struct DragFrom(EntityId, WeakEntity<DraggedDocTab>);

impl Global for DragFrom {}

/// The view of the tab being dragged now: none for a drag of something else (a tree row, a Finder file).
/// A menu hint: `text`, or its last characters after an ellipsis when it is long.
fn clipped(text: &str) -> String {
    const MAX: usize = 40;
    let count = text.chars().count();
    if count <= MAX {
        return text.to_owned();
    }
    let tail: String = text.chars().skip(count - (MAX - 1)).collect();
    format!("\u{2026}{tail}")
}

fn dragged_tab(cx: &App) -> Option<EntityId> {
    let from = cx.try_global::<DragFrom>()?;
    (cx.has_active_drag() && from.1.upgrade().is_some()).then_some(from.0)
}

/// One tab strip with its tabs. A document open in two groups is the same [`DocView`] in both.
struct Group {
    id: usize,
    tabs: Vec<Entity<DocView>>,
    active: usize,
    scroll: ScrollHandle,
    /// The diff viewer tab of this group, one at most; `diff_front` tells it is the shown one.
    diff: Option<Entity<DiffTab>>,
    diff_front: bool,
    /// The second view of the file the diff shows side by side: while the diff is in front it is the active editor.
    diff_doc: Option<Entity<DocView>>,
    /// Tabs that show a view of their own (What's New, an HTTP response, a SQL console); `extra_front` is the shown one.
    extras: Vec<ExtraTab>,
    extra_front: Option<usize>,
}

impl Group {
    /// The place of the shown tab in the strip: the documents, the diff, then the views of their own.
    fn front_slot(&self) -> usize {
        let diff = self.tabs.len();
        match self.extra_front {
            Some(i) => diff + usize::from(self.diff.is_some()) + i,
            None if self.diff_front => diff,
            None => self.active,
        }
    }

    fn new(id: usize) -> Self {
        Self {
            id,
            tabs: Vec::new(),
            active: 0,
            scroll: ScrollHandle::new(),
            diff: None,
            diff_front: false,
            diff_doc: None,
            extras: Vec::new(),
            extra_front: None,
        }
    }

    /// Nothing but file tabs is in front.
    fn show_files(&mut self) {
        self.diff_front = false;
        self.extra_front = None;
    }

    fn is_empty(&self) -> bool {
        self.tabs.is_empty() && self.diff.is_none() && self.extras.is_empty()
    }
}

/// A tab that is not a file: `key` names it, so opening the same key again shows the tab it has.
#[derive(Clone)]
pub struct ExtraTab {
    pub key: String,
    pub title: SharedString,
    pub icon: &'static str,
    pub view: AnyView,
    /// A status dot after the title, with its tooltip.
    pub mark: Option<(TabMark, SharedString)>,
}

/// The tone of a tab's status dot: work running, something waiting for the user, a failure, or news.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabMark {
    Busy,
    Warning,
    Danger,
    Success,
}

impl TabMark {
    pub fn id(self) -> &'static str {
        match self {
            TabMark::Busy => "busy",
            TabMark::Warning => "warning",
            TabMark::Danger => "danger",
            TabMark::Success => "success",
        }
    }
}

/// An editor tab that is not a file: `key` names what it shows, so opening it again brings the same tab forward.
#[derive(Clone)]
pub struct ViewTab {
    pub key: String,
    pub title: SharedString,
    pub icon: &'static str,
    pub view: AnyView,
}

/// What a session restore still waits for: the opens in flight and the order the tabs had.
#[derive(Default)]
struct Restoring {
    open: usize,
    order: HashMap<usize, Vec<PathBuf>>,
    active: HashMap<usize, PathBuf>,
    views: HashMap<PathBuf, crate::session::View>,
    focus: Option<usize>,
}

/// The menu being shown: a tab's, or the list of every tab of a group.
enum Pop {
    Tab {
        at: Point<Pixels>,
        gid: usize,
        view: Entity<DocView>,
    },
    Overflow {
        at: Point<Pixels>,
        gid: usize,
    },
    /// The tab of an extra view, by its key.
    Extra {
        at: Point<Pixels>,
        key: String,
    },
}

mod cmd {
    /// The first of the plugins' entries.
    pub const PLUGIN: usize = 1_000_000;
    pub const CLOSE: usize = 0;
    pub const OTHERS: usize = 1;
    pub const ALL: usize = 2;
    pub const UNMODIFIED: usize = 3;
    pub const LEFT: usize = 4;
    pub const RIGHT: usize = 5;
    pub const COPY_ABSOLUTE: usize = 6;
    pub const COPY_NAME: usize = 7;
    pub const COPY_RELATIVE: usize = 8;
    pub const SPLIT_RIGHT: usize = 9;
    pub const MOVE_RIGHT: usize = 10;
    pub const SPLIT_DOWN: usize = 11;
    pub const MOVE_DOWN: usize = 12;
    pub const MOVE_OPPOSITE: usize = 13;
    pub const OPEN_OPPOSITE: usize = 14;
    pub const FLIP: usize = 15;
    pub const MAXIMIZE: usize = 16;
    pub const UNSPLIT: usize = 17;
    pub const UNSPLIT_ALL: usize = 18;
    pub const PIN: usize = 19;
    pub const ALL_BUT_PINNED: usize = 20;
    pub const READ_ONLY: usize = 21;
    pub const NEW_WINDOW: usize = 22;
    pub const REOPEN: usize = 23;
    pub const REVEAL: usize = 24;
    pub const COPY_REFERENCE: usize = 25;
    pub const SWIFT_RESOLVE: usize = 26;
    pub const SWIFT_UPDATE: usize = 27;
    pub const SYNC_REQUIREMENTS: usize = 28;
    pub const INSTALL_DEPENDENCIES: usize = 29;
    pub const COPY_ABSOLUTE_LINE: usize = 39;
    pub const BOOKMARK_TABS: usize = 41;
    /// Rows of the File Color submenu: `COLOR + index`, then `CLEAR_COLOR`.
    pub const COLOR: usize = 30;
    pub const CLEAR_COLOR: usize = 37;
    pub const COPY_RELATIVE_LINE: usize = 38;
    /// Rows of the overflow list: `TAB + index`.
    pub const TAB: usize = 100;
}

/// How long opening a library source waits for the Java server before the archive's own file shows.
const LIBRARY_SOURCE_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenMode {
    Focus,
    KeepTreeFocus,
    Behind,
    Restore,
}

/// A tab whose file a refactoring moves.
struct MovedTab {
    from: PathBuf,
    to: PathBuf,
    pos: Pos,
    group: usize,
    mode: OpenMode,
}

pub struct EditorArea {
    menu: Option<Pop>,
    menu_focus: FocusHandle,
    root: Option<PathBuf>,
    /// Every open document once, whatever groups show it.
    tabs: Vec<Entity<DocView>>,
    /// Library classes no server has a document of: the next open shows the file.
    as_itself: std::collections::HashSet<PathBuf>,
    /// The files a Java server keeps for library classes.
    library_files: std::collections::HashSet<PathBuf>,
    /// The user was told the Java server uses another JDK than the library's.
    other_java_said: bool,
    groups: Vec<Group>,
    layout: Node,
    focus: usize,
    next_group: usize,
    /// The group with the keyboard as [`Self::changed`] saw it last, and the one before it.
    visited: (usize, Option<usize>),
    maximized: bool,
    /// Whether the Project tool window is hidden: only then the empty editor offers it.
    pub project_hidden: bool,
    hint_keys: Vec<Option<String>>,
    /// The file the user asked for last: a slower earlier open must not take the focus from it.
    wanted: Option<(PathBuf, OpenMode)>,
    overlay: Entity<Overlay>,
    services: Services,
    status: std::collections::HashMap<PathBuf, ide_vcs::ChangeKind>,
    /// Opens and closes of documents run in the order they were asked: a reopen must see the close before it.
    docs: Serial<DocOp>,
    reveal: bool,
    /// The group and the place in its strip that `reveal` was last set for.
    revealed: (usize, usize),
    close_when_clean: Vec<Entity<DocView>>,
    when_clean: Option<Then>,
    /// Recovered text waiting for its tab to open.
    recovered: HashMap<PathBuf, Found>,
    nav: History,
    visits: Visits,
    /// The last version of each open document that Recent Locations saw: a change is an edit.
    seen_versions: HashMap<PathBuf, u32>,
    /// The file Back or Forward is opening: the history waits until it is shown.
    nav_target: Option<PathBuf>,
    restoring: Restoring,
    /// The second views of a file, by group and tab: only the first group that shows a file shows the tab's own view.
    mirrors: HashMap<(usize, EntityId), Entity<DocView>>,
    /// Paths a diff viewer asked to open behind the tabs, and the tabs it opened that way.
    diff_wanted: std::collections::HashSet<PathBuf>,
    diff_opened: Vec<Entity<DocView>>,
    /// The tabs the open diff viewers hold on to (the viewer drops its token when it goes), and their second views,
    /// which stay until what was typed in them has reached the host.
    claims: Vec<(Entity<DocView>, std::rc::Weak<()>)>,
    diff_views: Vec<(Entity<DocView>, std::rc::Weak<()>)>,
    mirror_wait: std::collections::HashSet<(usize, EntityId)>,
    /// The focused group waits for its second view and should take the keyboard when it is there.
    focus_mirror: bool,
    /// Pinned tabs sit first in their group and keep to it when other tabs are closed.
    pinned: std::collections::HashSet<EntityId>,
    /// The preview tab: the next preview open replaces it; an edit, a double click or a pin makes it a normal tab.
    preview: Option<EntityId>,
    /// The file a preview open waits for until its tab is there.
    want_preview: Option<PathBuf>,
    /// A file move of the Project tree and where it put a file whose tab opens again there.
    file_move: Option<(u32, PathBuf)>,
    /// The files the last refactoring that moved any moved: its undo and redo take their tabs along.
    moves: (u32, Vec<ide_core::FileMove>),
    /// The tabs an undo or redo on its way moves, asked before the watcher closes them.
    moving: Vec<MovedTab>,
    /// The files whose tab opens again after refactoring `id` moved them, and whether it was undone.
    moved: HashMap<PathBuf, (u32, bool)>,
    /// Paths of the documents closed last, newest at the end.
    closed: Vec<PathBuf>,
}

impl EditorArea {
    pub fn new(overlay: Entity<Overlay>, services: Services, cx: &mut Context<Self>) -> Self {
        Self {
            menu: None,
            menu_focus: cx.focus_handle(),
            root: None,
            tabs: Vec::new(),
            groups: vec![Group::new(0)],
            layout: Node::Leaf(0),
            focus: 0,
            next_group: 1,
            visited: (0, None),
            maximized: false,
            project_hidden: false,
            hint_keys: Vec::new(),
            wanted: None,
            overlay,
            docs: Serial::new(services.backend.clone(), cx, |host, w, op| async move {
                match op {
                    DocOp::Open(path, missing, reply) => {
                        let uri = path.to_string_lossy().into_owned();
                        let opened = if let Some(mode) = missing {
                            match host.project(&w) {
                                Ok(project) => host
                                    .blocking(move || {
                                        let path = ide_core::real_path::from_root(&project.root, path);
                                        project.documents.open_missing(&path, mode)
                                    })
                                    .await
                                    .map(|info| (info, false, Library::default())),
                                Err(e) => Err(e),
                            }
                        } else if ide_core::is_virtual_uri(&uri) {
                            // The host caches the contents, so the second look costs nothing.
                            let document = ops::lsp::lsp_virtual_document(&host, &w, uri.clone()).await;
                            match document {
                                Ok(document) => {
                                    let decompiled = document.decompiled;
                                    let library = uri.starts_with("jdt:") || uri.starts_with("jar:");
                                    let trusted = host.require_trust(&w).is_ok();
                                    let choose = decompiled && trusted && library;
                                    let download = choose
                                        && ops::lsp::lsp_can_download_sources(&host, &w, uri.clone())
                                            .await
                                            .unwrap_or(false);
                                    let info = Library {
                                        description: document.description,
                                        choose,
                                        download,
                                        ..Default::default()
                                    };
                                    ops::doc::doc_open_virtual(&host, &w, uri).await.map(|doc| (doc, decompiled, info))
                                }
                                Err(e) => Err(e),
                            }
                        } else {
                            ops::doc::doc_open(&host, &w, path).await.map(|info| (info, false, Library::default()))
                        };
                        reply.send(opened).ok();
                        Ok(())
                    }
                    DocOp::Close(doc) => ops::doc::doc_close(&host, &w, doc).await,
                }
            }),
            services,
            status: std::collections::HashMap::new(),
            reveal: true,
            revealed: (0, 0),
            close_when_clean: Vec::new(),
            when_clean: None,
            recovered: HashMap::new(),
            nav: History::default(),
            visits: Visits::default(),
            seen_versions: HashMap::new(),
            nav_target: None,
            restoring: Restoring::default(),
            mirrors: HashMap::new(),
            diff_wanted: Default::default(),
            diff_opened: Vec::new(),
            claims: Vec::new(),
            diff_views: Vec::new(),
            mirror_wait: Default::default(),
            focus_mirror: false,
            pinned: Default::default(),
            preview: None,
            want_preview: None,
            file_move: None,
            moves: Default::default(),
            moving: Vec::new(),
            moved: HashMap::new(),
            as_itself: Default::default(),
            library_files: Default::default(),
            other_java_said: false,
            closed: Vec::new(),
        }
    }

    pub fn requirements(&self) -> &Entity<crate::requirements::Requirements> {
        &self.services.requirements
    }

    /// The project's machine is out of reach.
    pub fn set_offline(&mut self, cx: &mut Context<Self>) {
        for view in self.views().into_iter().chain(self.diff_views()) {
            view.update(cx, |v, _| v.set_offline());
        }
    }

    fn views_of(&self, doc: DocId, path: &Path, cx: &App) -> Vec<Entity<DocView>> {
        let views = self.views().into_iter().chain(self.diff_views());
        views.filter(|v| v.read(cx).doc == doc && v.read(cx).path == path).collect()
    }

    /// The project's machine is back: every document is opened again there. A server that kept running answers
    /// with the same document; a new one gets the unsaved text.
    pub fn reconnected(&mut self, restarted: bool, window: &mut Window, cx: &mut Context<Self>) {
        for tab in self.tabs.clone() {
            let (path, doc) = (tab.read(cx).path.clone(), tab.read(cx).doc);
            let (reply, answer) = futures::channel::oneshot::channel();
            for view in self.views_of(doc, &path, cx) {
                view.update(cx, |v, _| v.reopening = v.offline);
            }
            self.docs.push(DocOp::Open(path.clone(), None, reply));
            cx.spawn_in(window, async move |this, cx| {
                let opened = answer.await.unwrap_or_else(|_| Err(ide_core::IdeError::cancelled()));
                this.update_in(cx, |this, window, cx| {
                    let of_file = this.views_of(doc, &path, cx);
                    let info = match opened {
                        Ok((info, ..)) => info,
                        Err(e) => {
                            for view in of_file {
                                view.update(cx, |v, cx| v.reopen_failed(cx));
                            }
                            let message = format!("Cannot open {}: {}", path.display(), e.message);
                            return this.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
                        }
                    };
                    if (info.id == doc && !restarted) || !this.tabs.contains(&tab) {
                        // The document had its reference already, or its tab was closed meanwhile.
                        this.docs.push(DocOp::Close(info.id));
                    }
                    let unsent = |v: &Entity<DocView>, cx: &App| !v.read(cx).sync.is_idle();
                    // One view sends the unsaved text to a new server; the others receive it as its edit.
                    let keeper = of_file
                        .iter()
                        .find(|v| unsent(v, cx))
                        .or_else(|| of_file.iter().find(|v| v.read(cx).is_dirty()));
                    let keeper = keeper.cloned();
                    for view in of_file {
                        let keep = keeper.as_ref() == Some(&view);
                        view.update(cx, |v, cx| v.reopened(&info, restarted, keep, window, cx));
                    }
                    this.changed(cx);
                })
                .ok();
            })
            .detach();
        }
    }

    pub fn set_root(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.update(cx, |v, _| v.root = root.clone());
        }
        self.root = root;
        self.other_java_said = false;
        self.services.requirements.update(cx, |r, cx| r.project_changed(cx));
    }

    /// Every open document once.
    /// The shortcuts of the empty-editor hints, looked up only while a group has no tab.
    pub fn hints_looked_up(&self) -> bool {
        !self.hint_keys.is_empty()
    }

    pub fn tabs(&self) -> &[Entity<DocView>] {
        &self.tabs
    }

    /// Every editor of the area: the tabs, and the views of a file shown in a second group.
    pub fn views(&self) -> Vec<Entity<DocView>> {
        self.tabs.iter().chain(self.mirrors.values()).cloned().collect()
    }

    /// The editable diff views, which `views` leaves out.
    pub fn diff_views(&self) -> Vec<Entity<DocView>> {
        self.diff_views.iter().map(|(v, _)| v.clone()).collect()
    }

    fn at(&self, id: usize) -> Option<usize> {
        self.groups.iter().position(|g| g.id == id)
    }

    fn cur(&self) -> &Group {
        &self.groups[self.at(self.focus).unwrap_or(0)]
    }

    fn cur_mut(&mut self) -> &mut Group {
        let i = self.at(self.focus).unwrap_or(0);
        &mut self.groups[i]
    }

    /// The paths of the tabs of every group, groups in visual order.
    pub fn group_paths(&self, cx: &App) -> Vec<Vec<PathBuf>> {
        let paths = |g: &Group| g.tabs.iter().map(|t| t.read(cx).path.clone()).collect();
        self.layout.leaves().into_iter().filter_map(|id| self.at(id)).map(|i| paths(&self.groups[i])).collect()
    }

    /// The group next to the active one; a new one when there is only one.
    fn beside(&mut self) -> usize {
        let leaves = self.layout.leaves();
        if leaves.len() > 1 {
            leaves[(leaves.iter().position(|l| *l == self.focus).unwrap_or(0) + 1) % leaves.len()]
        } else {
            let id = self.next_group;
            self.next_group += 1;
            self.layout.split(self.focus, Dir::Row, id);
            self.groups.push(Group::new(id));
            id
        }
    }

    /// Open in Right Split: the file shows in the group next to the active one (a new group when there is only one).
    pub fn open_beside(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.beside();
        self.focus = target;
        if let Some(view) = self.tabs.iter().find(|t| t.read(cx).path == path).cloned() {
            if let Some(gi) = self.at(target) {
                let g = &mut self.groups[gi];
                if !g.tabs.contains(&view) {
                    g.tabs.push(view.clone());
                }
                g.active = g.tabs.iter().position(|t| *t == view).unwrap_or(0);
                g.show_files();
            }
            view.update(cx, |v, cx| v.request_focus(cx));
            return self.changed(cx);
        }
        self.open_in(path, None, target, OpenMode::Focus, window, cx);
    }

    pub fn focused_id(&self) -> usize {
        self.focus
    }

    /// Index (visual order) of the group that has the keyboard.
    pub fn focused_group(&self) -> usize {
        self.layout.leaves().iter().position(|id| *id == self.focus).unwrap_or(0)
    }

    /// Whether the active tab lies inside the visible part of the tab strip.
    pub fn active_tab_visible(&self) -> bool {
        let g = self.cur();
        let (strip, shift) = (g.scroll.bounds(), g.scroll.offset().x);
        let tab = g.scroll.bounds_for_item(g.front_slot());
        tab.is_some_and(|tab| tab.left() + shift >= strip.left() && tab.right() + shift <= strip.right() + px(1.))
    }

    /// The editor that has the keyboard: the one the active group shows for its active tab, which is a second
    /// view when another group shows the same file in its first view.
    pub fn active(&self) -> Option<&Entity<DocView>> {
        let g = self.cur();
        if g.extra_front.is_some() {
            return None;
        }
        if g.diff_front
            && let Some(doc) = &g.diff_doc
        {
            return Some(doc);
        }
        let tab = g.tabs.get(g.active)?;
        Some(self.mirrors.get(&(g.id, tab.entity_id())).unwrap_or(tab))
    }

    /// The editor each group shows for its active tab, groups in visual order.
    pub fn shown(&self) -> Vec<Entity<DocView>> {
        let at = |id: &usize| self.at(*id).map(|i| &self.groups[i]);
        let tab =
            |g: &Group| g.tabs.get(g.active).map(|t| self.mirrors.get(&(g.id, t.entity_id())).unwrap_or(t).clone());
        self.layout.leaves().iter().filter_map(at).filter_map(tab).collect()
    }

    /// The tab a second view belongs to; a tab is its own.
    pub fn tab_of(&self, view: &Entity<DocView>, cx: &App) -> Entity<DocView> {
        view.read(cx).owner.as_ref().and_then(|o| o.upgrade()).unwrap_or_else(|| view.clone())
    }

    /// The tab of the active group that is active: the document, whichever view shows it.
    pub fn active_tab(&self) -> Option<&Entity<DocView>> {
        let g = self.cur();
        g.tabs.get(g.active)
    }

    /// Gives every group that shows a file already shown in a group before it a view of its own, drops the views
    /// of groups that show something else now.
    fn sync_mirrors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut homes = std::collections::HashSet::new();
        let mut want = Vec::new();
        for id in self.layout.leaves() {
            let Some(g) = self.at(id).map(|i| &self.groups[i]) else { continue };
            let Some(tab) = g.tabs.get(g.active) else { continue };
            if !homes.insert(tab.entity_id()) {
                want.push(((id, tab.entity_id()), tab.clone()));
            }
        }
        self.mirrors.retain(|k, m| want.iter().any(|(w, _)| w == k) || m.read(cx).unsent.get() == Unsent::Sending);
        self.mirror_wait.retain(|k| want.iter().any(|(w, _)| w == k));
        for (key, tab) in want {
            if self.mirrors.contains_key(&key) || !self.mirror_wait.insert(key) {
                continue;
            }
            let doc = tab.read(cx).doc;
            let task = self
                .services
                .backend
                .call(cx, move |host, w| async move { ops::doc::doc_snapshot(&host, &w, doc).await });
            cx.spawn_in(window, async move |this, cx| {
                let info = task.await;
                this.update_in(cx, |this, window, cx| {
                    if !this.mirror_wait.remove(&key) {
                        return;
                    }
                    let Ok(info) = info else { return };
                    let (overlay, services) = (this.overlay.clone(), this.services.clone());
                    if info.version != tab.read(cx).sync_version() {
                        return cx.notify();
                    }
                    let view = cx.new(|cx| DocView::new_sibling(info, &tab, overlay, services, window, cx));
                    view.update(cx, |v, _| v.root = this.root.clone());
                    let place = tab.read(cx).view_state(cx);
                    view.update(cx, |v, cx| v.set_view_state(place, cx));
                    cx.subscribe_in(&view, window, Self::on_doc_event).detach();
                    cx.observe(&view, |_, _, cx| cx.notify()).detach();
                    tab.update(cx, |t, cx| t.watch_sibling(&view, cx));
                    if std::mem::take(&mut this.focus_mirror) {
                        view.update(cx, |v, cx| v.request_focus(cx));
                    }
                    this.mirrors.insert(key, view);
                    this.changed(cx);
                })
                .ok();
            })
            .detach();
        }
        let g = self.cur();
        if let Some(tab) = g.tabs.get(g.active).cloned() {
            let key = (g.id, tab.entity_id());
            let wanted = tab.update(cx, |v, _| std::mem::take(&mut v.focus_pending));
            if let Some(mirror) = self.mirrors.get(&key).cloned() {
                if wanted {
                    mirror.update(cx, |v, cx| v.request_focus(cx));
                }
            } else if self.mirror_wait.contains(&key) {
                self.focus_mirror |= wanted;
                tab.update(cx, |v, _| v.focus_pending = false);
            } else {
                tab.update(cx, |v, _| v.focus_pending = wanted);
            }
        }
    }

    /// Colours the tab labels of the files git reports as changed.
    pub fn set_status(&mut self, changes: &[ide_vcs::FileStatus], cx: &mut Context<Self>) {
        let status: std::collections::HashMap<PathBuf, ide_vcs::ChangeKind> =
            changes.iter().filter_map(|c| Some((c.path.to_path_buf(), c.unstaged.or(c.staged)?))).collect();
        if status != self.status {
            self.status = status;
            cx.notify();
        }
    }

    pub(crate) fn mark(&self, view: &Entity<DocView>, cx: &App) -> (Option<ide_vcs::ChangeKind>, bool) {
        let path = &view.read(cx).path;
        let errors = self.services.intel.read(cx).has_errors(path);
        (self.status.get(path).copied(), errors)
    }

    /// Per tab of the active group: the VCS status of its file and whether the file has errors.
    pub fn tab_marks(&self, cx: &App) -> Vec<(Option<ide_vcs::ChangeKind>, bool)> {
        self.cur().tabs.iter().map(|view| self.mark(view, cx)).collect()
    }

    /// A prompt about unsaved text is about to open: no pause may write it meanwhile.
    pub fn drop_idle_saves(&mut self, cx: &mut Context<Self>) {
        for view in self.dirty(cx) {
            view.update(cx, |v, cx| v.drop_idle_save(cx));
        }
    }

    pub fn dirty(&self, cx: &App) -> Vec<Entity<DocView>> {
        self.tabs.iter().filter(|t| t.read(cx).is_dirty()).cloned().collect()
    }

    /// What an operation saves before it runs ([`Self::save_all_then`]): the unsaved tabs except recovered text of a
    /// file that no longer exists, which only the user's Save or Save As writes.
    pub fn to_save(&self, cx: &App) -> Vec<Entity<DocView>> {
        self.tabs.iter().filter(|t| t.read(cx).is_dirty() && !t.read(cx).gone).cloned().collect()
    }

    pub fn dirty_notebooks(&self, cx: &App) -> Vec<Entity<crate::notebook::NotebookView>> {
        let notebooks = self.groups.iter().flat_map(|g| &g.extras).filter_map(|x| x.view.clone().downcast().ok());
        notebooks.filter(|n: &Entity<crate::notebook::NotebookView>| n.read(cx).is_dirty(cx)).collect()
    }

    pub(crate) fn guarded_query(&self, id: Option<&str>, cx: &App) -> Option<Entity<crate::db::Console>> {
        self.tabs
            .iter()
            .filter_map(|v| v.read(cx).sql_console.clone())
            .chain(
                self.extra_keys().into_iter().filter_map(|key| self.extra(&key)?.downcast::<crate::db::Console>().ok()),
            )
            .filter(|c| id.is_none_or(|id| c.read(cx).source.id == id))
            .find(|c| c.read(cx).guard().is_some())
    }

    pub(crate) fn warn_query(
        overlay: &Entity<Overlay>,
        session: Entity<crate::db::Console>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(reason) = session.read(cx).guard() else { return };
        let mut choices = vec![Choice::cancel()];
        if session.read(cx).transaction_open && !session.read(cx).running && session.read(cx).unsafe_warning().is_none()
        {
            for (label, sql) in [("Roll back", "ROLLBACK"), ("Commit", "COMMIT")] {
                let weak = session.downgrade();
                choices.push(Choice::new(label, move |_, _, cx| {
                    weak.update(cx, |console, cx| console.finish_explicit(sql, cx)).ok();
                }));
            }
        }
        let prompt = Prompt { title: "SQL session in use".into(), body: reason, input: None, choices };
        overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Files and notebooks with unsaved work.
    pub fn unsaved(&self, cx: &App) -> usize {
        self.dirty(cx).len() + self.dirty_notebooks(cx).len()
    }

    pub fn dirty_under(&self, path: &Path, cx: &App) -> bool {
        self.tabs.iter().any(|t| t.read(cx).path.starts_with(path) && t.read(cx).is_dirty())
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        if self.visited.0 != self.focus {
            self.visited = (self.focus, Some(self.visited.0));
        }
        let front = (self.focus, self.cur().front_slot());
        if self.revealed != front {
            (self.revealed, self.reveal) = (front, true);
        }
        // What is shown or open changed: a model's file may be one of them.
        for view in self.shown() {
            cx.defer(move |cx| view.update(cx, |v, cx| crate::pydantic::schedule(v, false, cx)));
        }
        cx.emit(AreaEvent::Changed);
        cx.notify();
    }

    /// The diff viewer `tab` shows `doc` in an editor of its own (or none any more).
    pub fn set_diff_doc(&mut self, tab: &Entity<DiffTab>, doc: Option<Entity<DocView>>, cx: &mut Context<Self>) {
        if let Some(g) = self.groups.iter_mut().find(|g| g.diff.as_ref() == Some(tab)) {
            g.diff_doc = doc;
            cx.notify();
        }
    }

    /// Shows `tab` as the diff tab of the focused group, in place of the one it had.
    pub fn open_diff(&mut self, tab: Entity<DiffTab>, cx: &mut Context<Self>) {
        let g = self.cur_mut();
        (g.diff, g.diff_front, g.diff_doc) = (Some(tab), true, None);
        g.extra_front = None;
        self.changed(cx);
    }

    /// Shows the tab `key` in the focused group, adding `make()` as a new tab when no group has it.
    pub fn open_extra(
        &mut self,
        key: &str,
        title: impl Into<SharedString>,
        icon: &'static str,
        make: impl FnOnce(&mut Context<Self>) -> AnyView,
        cx: &mut Context<Self>,
    ) -> AnyView {
        if let Some((gi, i)) = self.find_extra(key) {
            let g = &mut self.groups[gi];
            (g.extra_front, g.diff_front) = (Some(i), false);
            g.extras[i].title = title.into();
            let view = g.extras[i].view.clone();
            self.focus = g.id;
            self.changed(cx);
            return view;
        }
        let view = make(cx);
        let g = self.cur_mut();
        g.extras.push(ExtraTab { key: key.to_owned(), title: title.into(), icon, view: view.clone(), mark: None });
        (g.extra_front, g.diff_front) = (Some(g.extras.len() - 1), false);
        self.changed(cx);
        view
    }

    /// As [`Self::open_extra`], in the group beside the active one, which keeps the keyboard; a lone group gets a
    /// neighbour on its right.
    pub fn open_extra_beside(
        &mut self,
        key: &str,
        title: impl Into<SharedString>,
        icon: &'static str,
        make: impl FnOnce(&mut Context<Self>) -> AnyView,
        cx: &mut Context<Self>,
    ) {
        if let Some((gi, i)) = self.find_extra(key) {
            let g = &mut self.groups[gi];
            (g.extra_front, g.diff_front) = (Some(i), false);
            return self.changed(cx);
        }
        let target = self.beside();
        let Some(gi) = self.at(target) else { return };
        let view = make(cx);
        let g = &mut self.groups[gi];
        g.extras.push(ExtraTab { key: key.to_owned(), title: title.into(), icon, view, mark: None });
        (g.extra_front, g.diff_front) = (Some(g.extras.len() - 1), false);
        self.maximized = false;
        self.changed(cx);
    }

    fn find_extra(&self, key: &str) -> Option<(usize, usize)> {
        self.groups.iter().enumerate().find_map(|(gi, g)| g.extras.iter().position(|e| e.key == key).map(|i| (gi, i)))
    }

    pub fn set_extra_title(&mut self, key: &str, title: impl Into<SharedString>, cx: &mut Context<Self>) {
        if let Some((gi, i)) = self.find_extra(key) {
            self.groups[gi].extras[i].title = title.into();
            cx.notify();
        }
    }

    /// Sets or clears the status dot of the tab `key`.
    pub fn set_extra_mark(&mut self, key: &str, mark: Option<(TabMark, SharedString)>, cx: &mut Context<Self>) {
        if let Some((gi, i)) = self.find_extra(key)
            && self.groups[gi].extras[i].mark != mark
        {
            self.groups[gi].extras[i].mark = mark;
            cx.notify();
        }
    }

    /// The view of the tab `key`, wherever it is open.
    pub fn extra(&self, key: &str) -> Option<AnyView> {
        self.find_extra(key).map(|(gi, i)| self.groups[gi].extras[i].view.clone())
    }

    /// The keys of the open tabs that are not files, groups in creation order.
    pub fn extra_keys(&self) -> Vec<String> {
        self.groups.iter().flat_map(|g| g.extras.iter().map(|e| e.key.clone())).collect()
    }

    /// The key of the tab in front of the focused group, when it is not a file.
    pub fn front_extra(&self) -> Option<String> {
        let g = self.cur();
        g.extra_front.and_then(|i| g.extras.get(i)).map(|e| e.key.clone())
    }

    /// Closes an extra tab; a notebook with unsaved edits asks Save / Don't Save / Cancel first.
    pub fn close_extra_asking(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = self
            .extra(key)
            .and_then(|v| v.downcast::<crate::db::Console>().ok())
            .filter(|c| c.read(cx).guard().is_some())
        {
            return Self::warn_query(&self.overlay, session, window, cx);
        }
        let diff = self.extra(key).and_then(|v| v.downcast::<DiffTab>().ok());
        if diff.is_some_and(|d| d.read(cx).has_unsent_comment(cx)) {
            let (area, key) = (cx.entity(), key.to_owned());
            let prompt = Prompt {
                title: crate::locale::text("Discard the comment?").into(),
                body: "The text you wrote was not posted.".into(),
                input: None,
                choices: vec![
                    Choice::new("Discard", move |_, _, cx| area.update(cx, |a, cx| a.close_extra(&key, cx))).danger(),
                    Choice::cancel(),
                ],
            };
            return self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        }
        let notebook = self.extra(key).and_then(|v| v.downcast::<crate::notebook::NotebookView>().ok());
        let Some(notebook) = notebook.filter(|n| n.read(cx).is_dirty(cx)) else { return self.close_extra(key, cx) };
        let (area, area2, key, key2) = (cx.entity(), cx.entity(), key.to_owned(), key.to_owned());
        let prompt = Prompt {
            title: crate::locale::message(
                "Save changes to {file}?",
                "file",
                &notebook.read(cx).path.file_name().unwrap_or_default().to_string_lossy(),
            ),
            body: "Your changes will be lost if you do not save them.".into(),
            input: None,
            choices: vec![
                Choice::new("Save", move |_, window, cx| {
                    let saved = notebook.update(cx, |n, cx| n.save_task(window, cx));
                    area.update(cx, |_, cx| {
                        cx.spawn(async move |this, cx| {
                            if saved.await {
                                this.update(cx, |a, cx| a.close_extra(&key, cx)).ok();
                            }
                        })
                        .detach()
                    })
                })
                .primary(),
                Choice::new("Don't Save", move |_, _, cx| area2.update(cx, |a, cx| a.close_extra(&key2, cx))).danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Saves every unsaved notebook and file, then runs `then`; nothing runs when a save fails.
    pub fn save_everything_then(
        &mut self,
        then: impl FnOnce(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saves: Vec<_> =
            self.dirty_notebooks(cx).into_iter().map(|n| n.update(cx, |n, cx| n.save_task(window, cx))).collect();
        cx.spawn_in(window, async move |this, cx| {
            let mut ok = true;
            for save in saves {
                ok &= save.await;
            }
            if ok {
                this.update_in(cx, |a, window, cx| match a.to_save(cx).is_empty() {
                    true => window.defer(cx, then),
                    false => a.save_all_then(then, cx),
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn close_extra(&mut self, key: &str, cx: &mut Context<Self>) {
        if self
            .extra(key)
            .and_then(|v| v.downcast::<crate::db::Console>().ok())
            .is_some_and(|c| c.read(cx).guard().is_some())
        {
            return;
        }

        let Some((gi, i)) = self.find_extra(key) else { return };
        let g = &mut self.groups[gi];
        g.extras.remove(i);
        g.extra_front = match g.extra_front {
            Some(f) if f == i => None,
            Some(f) if f > i => Some(f - 1),
            other => other,
        };
        if g.is_empty() {
            let id = g.id;
            self.drop_group(id);
        }
        self.changed(cx);
    }

    /// Whether tab `i` of group `gi` is the one on screen: a diff tab in front hides the active file tab.
    fn shows(&self, gi: usize, i: usize) -> bool {
        self.groups[gi].active == i && !self.groups[gi].diff_front && self.groups[gi].extra_front.is_none()
    }

    pub fn tab_is_shown(&self, i: usize) -> bool {
        self.at(self.focus).is_some_and(|gi| self.shows(gi, i))
    }

    /// The diff tab of the focused group and whether it is the shown one.
    pub fn diff_tab(&self) -> Option<(Entity<DiffTab>, bool)> {
        self.groups.get(self.at(self.focus)?).and_then(|g| Some((g.diff.clone()?, g.diff_front)))
    }

    /// The files whose uncommitted changes a diff tab shows, in any group.
    pub fn local_diffs(&self, cx: &App) -> Vec<PathBuf> {
        self.groups
            .iter()
            .filter_map(|g| g.diff.as_ref()?.read(cx).local_change().map(std::path::Path::to_path_buf))
            .collect()
    }

    /// Closes the diff tabs that show the uncommitted changes of `path`.
    pub fn close_local_diffs(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let shows = |g: &&Group| g.diff.as_ref().is_some_and(|d| d.read(cx).local_change() == Some(path));
        let groups: Vec<usize> = self.groups.iter().filter(shows).map(|g| g.id).collect();
        for id in groups {
            self.close_diff(id, cx);
        }
    }

    pub fn close_diff(&mut self, gid: usize, cx: &mut Context<Self>) {
        if let Some(gi) = self.at(gid) {
            (self.groups[gi].diff, self.groups[gi].diff_front, self.groups[gi].diff_doc) = (None, false, None);
            if self.groups[gi].is_empty() {
                self.drop_group(gid);
            }
            self.changed(cx);
        }
    }

    /// Closes the diffs of the local changes of `paths`, which a commit left without any.
    pub fn close_committed_diffs(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        let done = |g: &&Group| {
            g.diff.as_ref().is_some_and(|d| {
                let d = d.read(cx);
                d.shows_local_changes() && paths.contains(&d.path)
            })
        };
        let groups: Vec<usize> = self.groups.iter().filter(done).map(|g| g.id).collect();
        for id in groups {
            self.close_diff(id, cx);
        }
    }

    /// Keeps the history at the caret of the active tab; a jump the tab made (go to declaration, a usage, a line)
    /// or a switch of file leaves the place it came from behind.
    fn nav_tick(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.active().cloned() else { return };
        let (place, jumped, text, version) = view.update(cx, |v, cx| {
            let state = v.state.read(cx);
            let pos = lsp::pos_at(state.text(), state.cursor());
            let (from, to) =
                (state.text().line_start_offset(pos.line as usize), state.text().line_end_offset(pos.line as usize));
            let text: String = state.text().slice(from..to).to_string().trim().chars().take(300).collect();
            let place = Place { path: v.path.clone(), line: pos.line, col: pos.col };
            (place, std::mem::take(&mut v.jumped), text, v.sync_version())
        });
        let changed = self.seen_versions.insert(place.path.clone(), version).is_some_and(|old| old != version);
        let latest = self.visits.list().first();
        if changed || latest.is_none_or(|l| l.place != place || l.text != text) {
            self.visits.record(Visit { place: place.clone(), text, changed, at: std::time::SystemTime::now() });
        }
        if let Some(target) = &self.nav_target {
            if *target != place.path {
                return;
            }
            self.nav_target = None;
        }
        self.nav.update(place, jumped);
    }

    /// Recent Locations: the places of the caret and of edits, newest first, as a list to pick from.
    pub fn recent_locations(&mut self, cx: &mut Context<Self>) {
        self.nav_tick(cx);
        let now = std::time::SystemTime::now();
        let items = self
            .visits
            .list()
            .iter()
            .filter(|v| v.place.path.exists())
            .map(|v| {
                let secs = now.duration_since(v.at).map_or(0, |d| d.as_secs());
                let name = v.place.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let changed = if v.changed { " \u{b7} changed" } else { "" };
                crate::quick::Item {
                    label: if v.text.is_empty() { format!("{name}:{}", v.place.line + 1) } else { v.text.clone() },
                    detail: format!("{} \u{b7} {}{changed}", v.place.line + 1, crate::nav::ago(secs)),
                    path: v.place.path.clone(),
                    pos: Some(Pos::new(v.place.line, v.place.col)),
                    find: None,
                    run: None,
                    pinned: false,
                }
            })
            .collect();
        self.services.intel.update(cx, |i, cx| i.pick_items("Recent Locations", items, cx));
    }

    /// Back (`forward` false) or Forward in the history, across files and tabs.
    pub fn navigate(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.nav_tick(cx);
        let backend = self.services.backend.clone();
        let reachable = |p: &Place| backend.exists(&p.path);
        let target = if forward { self.nav.forward(reachable) } else { self.nav.back(reachable) };
        if let Some(place) = target {
            self.nav_target = Some(place.path.clone());
            self.open(place.path, Some(Pos::new(place.line, place.col)), window, cx);
        }
    }

    /// Shows tab `index` of the active group.
    pub fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.cur().tabs.len() {
            if let Some(old) = self.active().cloned() {
                old.update(cx, |v, cx| {
                    v.away += 1;
                    v.state.update(cx, |s, cx| s.clear_hover_state(cx));
                    v.quick.close_unpinned();
                });
            }
            self.cur_mut().active = index;
            self.cur_mut().show_files();
            self.reveal = true;
            self.cur().tabs[index].clone().update(cx, |v, cx| v.request_focus(cx));
            self.changed(cx);
        }
    }

    pub fn next(&mut self, step: isize, cx: &mut Context<Self>) {
        let (n, active) = (self.cur().tabs.len() as isize, self.cur().active as isize);
        if n > 0 {
            self.activate((active + step).rem_euclid(n) as usize, cx);
        }
    }

    /// Selects the tab at `position` (0-based) of the focused group as its strip shows them, or its last one.
    pub fn go_to_tab(&mut self, position: Option<usize>, cx: &mut Context<Self>) {
        let g = self.cur();
        let (files, diff) = (g.tabs.len(), usize::from(g.diff.is_some()));
        let count = files + diff + g.extras.len();
        let Some(at) = position.or(count.checked_sub(1)).filter(|at| *at < count) else { return };
        if at < files {
            return self.activate(at, cx);
        }
        let g = self.cur_mut();
        (g.diff_front, g.extra_front) = (at < files + diff, (at - files).checked_sub(diff));
        self.changed(cx);
    }

    /// Gives the keyboard to group `id`.
    pub fn focus_group(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.at(id).is_none() {
            return;
        }
        let was = self.focus;
        self.focus = id;
        self.reveal = true;
        if let Some(view) = self.active().cloned() {
            view.update(cx, |v, cx| v.request_focus(cx));
        }
        if was != id {
            self.changed(cx);
        }
    }

    /// Alt+Tab: the next (or previous) group, wrapping.
    pub fn next_group_by(&mut self, step: isize, cx: &mut Context<Self>) {
        let leaves = self.layout.leaves();
        let at = leaves.iter().position(|l| *l == self.focus).unwrap_or(0) as isize;
        self.focus_group(leaves[(at + step).rem_euclid(leaves.len() as isize) as usize], cx);
    }

    /// Vim's `<C-w>` commands that move between the groups or rearrange them; `false` for a key it does not know.
    pub fn window_command(&mut self, key: char, count: usize, cx: &mut Context<Self>) -> bool {
        let (id, leaves) = (self.focus, self.layout.leaves());
        let count = count.clamp(1, 1000);
        let side = |key: char| match key.to_ascii_lowercase() {
            'h' => (Dir::Row, false),
            'l' => (Dir::Row, true),
            'k' => (Dir::Column, false),
            _ => (Dir::Column, true),
        };
        let moved = match key {
            'h' | 'j' | 'k' | 'l' => {
                let (dir, forward) = side(key);
                let mut to = id;
                for _ in 0..count.min(leaves.len()) {
                    to = self.layout.adjacent(to, dir, forward).unwrap_or(to);
                }
                self.focus_group(to, cx);
                return true;
            }
            'w' => {
                self.next_group_by(count as isize, cx);
                return true;
            }
            'W' => {
                self.next_group_by(-(count as isize), cx);
                return true;
            }
            'p' | 't' | 'b' => {
                let to = match key {
                    'p' => self.visited.1,
                    't' => leaves.first().copied(),
                    _ => leaves.last().copied(),
                };
                if let Some(to) = to {
                    self.focus_group(to, cx);
                }
                return true;
            }
            'x' => self.layout.swap(id),
            'r' | 'R' => self.layout.rotate(id, key == 'r'),
            'H' | 'J' | 'K' | 'L' => {
                let (dir, forward) = side(key);
                self.layout.move_to_edge(id, dir, !forward)
            }
            _ => return false,
        };
        if moved {
            self.changed(cx);
        }
        true
    }

    /// The group that shows `view`: the active one when it does, else the first that does, else `fallback`.
    fn holder(&self, view: &Entity<DocView>, fallback: usize) -> usize {
        if self.cur().tabs.contains(view) {
            return self.focus;
        }
        self.groups.iter().find(|g| g.tabs.contains(view)).map_or(fallback, |g| g.id)
    }

    /// Puts `view` into group `target` (or the group that already shows it), keeping keyboard focus in the tree for previews.
    fn place(&mut self, view: &Entity<DocView>, target: usize, mode: OpenMode, cx: &mut Context<Self>) {
        let activate = matches!(mode, OpenMode::Focus | OpenMode::KeepTreeFocus);
        let target = if activate { self.holder(view, target) } else { target };
        let Some(gi) = self.at(target) else { return };
        let path = view.read(cx).path.clone();
        let order = self.restoring.order.get(&target).and_then(|o| Some((o, o.iter().position(|p| *p == path)?)));
        let group = &mut self.groups[gi];
        let i = match group.tabs.iter().position(|t| t == view) {
            Some(i) => i,
            None => {
                let at = order.map_or(group.tabs.len(), |(o, rank)| {
                    group
                        .tabs
                        .iter()
                        .filter(|t| o.iter().position(|p| *p == t.read(cx).path).is_some_and(|r| r < rank))
                        .count()
                });
                group.tabs.insert(at, view.clone());
                if at <= group.active && group.tabs.len() > 1 {
                    group.active += 1;
                }
                at
            }
        };
        if activate {
            self.diff_opened.retain(|t| t != view);
            let group = &mut self.groups[gi];
            group.active = i;
            group.show_files();
            self.focus = target;
            self.reveal = true;
            view.update(cx, |v, cx| {
                v.focus_pending = mode == OpenMode::Focus;
                cx.notify();
            });
        } else if let Some(k) =
            self.restoring.active.get(&target).and_then(|p| group.tabs.iter().position(|t| t.read(cx).path == *p))
        {
            group.active = k;
        }
    }

    /// Opens `path` as the preview tab, in place of the one the last preview open made; a file that is open stays as it is.
    pub fn open_preview(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.want_preview = (!self.tabs.iter().any(|t| t.read(cx).path == path)).then(|| path.clone());
        let group = self.focus;
        self.open_in(path, None, group, OpenMode::KeepTreeFocus, window, cx);
    }

    /// Autoscroll to Source: `open_preview` at `pos`, the keyboard stays in the list.
    pub fn reveal_source(&mut self, path: PathBuf, pos: Pos, window: &mut Window, cx: &mut Context<Self>) {
        self.want_preview = (!self.tabs.iter().any(|t| t.read(cx).path == path)).then(|| path.clone());
        self.open_in(path, Some(pos), self.focus, OpenMode::KeepTreeFocus, window, cx);
    }

    /// Opens `path` for an agent: as the preview tab when `preview` is set, in the next group when `beside` is
    /// set, and without taking the keyboard unless `focus` is set.
    pub(crate) fn open_shown(
        &mut self,
        path: PathBuf,
        focus: bool,
        preview: bool,
        beside: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.tabs.iter().any(|t| t.read(cx).path == path);
        if preview {
            self.want_preview = (!open).then(|| path.clone());
        } else {
            if self.preview_path(cx).as_ref() == Some(&path) {
                self.preview = None;
            }
            self.want_preview.take_if(|p| *p == path);
        }
        let group = if beside && !open { self.beside() } else { self.focus };
        self.open_in(path, None, group, if focus { OpenMode::Focus } else { OpenMode::KeepTreeFocus }, window, cx);
    }

    pub(crate) fn peek(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.peek_at(path, None, window, cx)
    }

    /// [`open`](Self::open) that leaves the keyboard focus where it is.
    pub(crate) fn peek_at(&mut self, path: PathBuf, pos: Option<Pos>, window: &mut Window, cx: &mut Context<Self>) {
        self.want_preview.take_if(|p| *p == path);
        self.open_in(path, pos, self.focus, OpenMode::KeepTreeFocus, window, cx);
    }

    pub fn preview_path(&self, cx: &App) -> Option<PathBuf> {
        let id = self.preview?;
        self.tabs.iter().find(|t| t.entity_id() == id).map(|t| t.read(cx).path.clone())
    }

    fn make_preview(&mut self, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let old = self.preview.replace(view.entity_id()).filter(|id| *id != view.entity_id());
        if let Some(old) = self.tabs.iter().find(|t| Some(t.entity_id()) == old).cloned()
            && !old.read(cx).is_dirty()
        {
            self.remove(&old, window, cx);
        }
    }

    /// A server may request a regular tab without activating it. Keep existing tabs in
    /// their own group, and don't let closing a diff viewer discard this document.
    pub(crate) fn open_background(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_wanted.remove(&path);
        if let Some(tab) = self.tabs.iter().find(|t| t.read(cx).path == path) {
            self.diff_opened.retain(|t| t != tab);
            return;
        }
        self.open_in(path, None, self.focus, OpenMode::Behind, window, cx);
    }

    /// Opens a background tab for a diff viewer, to be released with that viewer.
    pub fn open_behind(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let group = self.focus;
        if !self.tabs.iter().any(|t| t.read(cx).path == path) {
            self.diff_wanted.insert(path.clone());
        }
        self.open_in(path, None, group, OpenMode::Behind, window, cx);
    }

    /// A diff viewer holds on to `tab` for as long as it keeps the returned token.
    pub fn claim_doc(&mut self, tab: &Entity<DocView>) -> std::rc::Rc<()> {
        let token = std::rc::Rc::new(());
        self.claims.push((tab.clone(), std::rc::Rc::downgrade(&token)));
        token
    }

    /// A second view of the document of `tab` for a diff viewer; `None` when the document moved on meanwhile.
    pub fn diff_sibling(
        &mut self,
        tab: Entity<DocView>,
        claim: &std::rc::Rc<()>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Option<Entity<DocView>>> {
        let doc = tab.read(cx).doc;
        let claim = std::rc::Rc::downgrade(claim);
        let task =
            self.services.backend.call(cx, move |host, w| async move { ops::doc::doc_snapshot(&host, &w, doc).await });
        cx.spawn_in(window, async move |this, cx| {
            let info = task.await.ok()?;
            this.update_in(cx, |this, window, cx| {
                if info.version != tab.read(cx).sync_version() {
                    return None;
                }
                let (overlay, services) = (this.overlay.clone(), this.services.clone());
                let view = cx.new(|cx| DocView::new_sibling(info, &tab, overlay, services, window, cx));
                view.update(cx, |v, _| v.root = this.root.clone());
                cx.subscribe_in(&view, window, Self::on_doc_event).detach();
                tab.update(cx, |t, cx| t.watch_sibling(&view, cx));
                this.diff_views.push((view.clone(), claim));
                Some(view)
            })
            .ok()
            .flatten()
        })
    }

    /// Lets go of the tabs only a closed diff viewer opened, unless they hold unsaved text. The second views of a
    /// closed viewer stay until what was typed in them has reached the host.
    fn sweep_diff_tabs(&mut self, cx: &mut Context<Self>) {
        self.claims.retain(|(_, token)| token.strong_count() > 0);
        self.diff_views.retain(|(v, token)| token.strong_count() > 0 || v.read(cx).sending());
        let ready: Vec<_> = self
            .diff_opened
            .iter()
            .filter(|tab| {
                let doc = tab.read(cx).doc;
                !self.claims.iter().any(|(t, _)| t == *tab)
                    && !self.diff_views.iter().any(|(v, _)| v.read(cx).doc == doc)
            })
            .cloned()
            .collect();
        for tab in ready {
            self.diff_opened.retain(|t| *t != tab);
            if !tab.read(cx).is_dirty() {
                self.remove_tab(&tab, cx);
            } else if !self.groups.iter().any(|g| g.tabs.contains(&tab)) {
                self.cur_mut().tabs.push(tab);
            }
        }
    }

    pub fn open(&mut self, path: PathBuf, pos: Option<Pos>, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview_path(cx).as_ref() == Some(&path) {
            self.preview = None;
        }
        self.want_preview.take_if(|p| *p == path);
        let group = self.focus;
        self.open_in(path, pos, group, OpenMode::Focus, window, cx);
    }

    /// Shows `path` in group `gid`: its existing tab when the file is open (in the active group, else where it is),
    /// else a new one. `restore` opens belong to a session restore.
    /// The caret moves in the view the group shows: the second view of the file when it has one.
    fn goto_in(
        &mut self,
        tab: &Entity<DocView>,
        gid: usize,
        pos: Pos,
        mode: OpenMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.mirrors.get(&(gid, tab.entity_id())).unwrap_or(tab).clone();
        shown.update(cx, |view, cx| match mode {
            OpenMode::KeepTreeFocus => view.show_at(pos, cx),
            _ => view.goto(pos, window, cx),
        });
    }

    fn open_in(
        &mut self,
        path: PathBuf,
        pos: Option<Pos>,
        gid: usize,
        mode: OpenMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let activate = matches!(mode, OpenMode::Focus | OpenMode::KeepTreeFocus);
        let restore = mode == OpenMode::Restore;
        // A notebook shows its cells; the diff viewer still reads it as text.
        if crate::notebook::is_notebook(&path) && (activate || restore) && !self.diff_wanted.contains(&path) {
            if restore {
                self.restored_one(&path, None, cx);
            }
            cx.emit(AreaEvent::Notebook(path));
            return;
        }
        if (activate || restore) && crate::assembly::opens(&path) {
            if restore {
                self.restored_one(&path, None, cx);
            }
            cx.emit(AreaEvent::Assembly(path));
            return;
        }
        if (activate || restore) && crate::csvpreview::opens(&path) {
            if restore {
                self.restored_one(&path, None, cx);
            }
            cx.emit(AreaEvent::LargeTable(path));
            return;
        }
        if activate {
            self.wanted = Some((path.clone(), mode));
            if crate::librarypath::opens_through_server(&path)
                && !self.as_itself.remove(&path)
                && !self.tabs.iter().any(|t| t.read(cx).path == path)
            {
                return self.open_library_class(path, pos, gid, window, cx);
            }
        }
        if let Some(view) = self.tabs.iter().find(|t| t.read(cx).path == path).cloned() {
            self.apply_recovered(&view, window, cx);
            self.place(&view, gid, mode, cx);
            if let Some(pos) = pos {
                self.goto_in(&view, gid, pos, mode, window, cx);
            }
            if restore {
                self.restored_one(&path, Some(&view), cx);
            }
            return self.changed(cx);
        }
        let (reply, answer) = futures::channel::oneshot::channel();
        let missing =
            self.recovered.get(&path).filter(|_| !self.services.backend.exists(&path)).map(|found| found.entry.mode);
        self.docs.push(DocOp::Open(path.clone(), missing, reply));
        cx.spawn_in(window, async move |this, cx| {
            let opened = answer.await.unwrap_or_else(|_| Err(ide_core::IdeError::cancelled()));
            match opened {
                Ok((info, decompiled, library)) => {
                    this.update_in(cx, |this, window, cx| {
                        let mode = if activate {
                            this.wanted.as_ref().filter(|(p, _)| p == &path).map_or(OpenMode::Behind, |(_, m)| *m)
                        } else {
                            mode
                        };
                        // The file is open already (two opens raced, or a link to it): the host counted this
                        // open as one more reference, give it back and show the tab that exists.
                        let view = match this.tabs.iter().find(|t| t.read(cx).doc == info.id).cloned() {
                            Some(view) => {
                                this.docs.push(DocOp::Close(info.id));
                                view
                            }
                            None => {
                                let (overlay, services) = (this.overlay.clone(), this.services.clone());
                                let virtual_doc = ide_core::is_virtual_uri(&path.to_string_lossy());
                                let view = cx.new(|cx| DocView::new(info, overlay, services, window, cx));
                                if let Some((id, _)) = this.file_move.take_if(|(_, p)| *p == path) {
                                    view.update(cx, |v, cx| v.remember_file_move(id, cx));
                                }
                                if let Some((id, undone)) = this.moved.remove(&path) {
                                    view.update(cx, |v, cx| v.remember_refactoring(id, undone, cx));
                                }
                                view.update(cx, |v, _| {
                                    v.root = this.root.clone();
                                    if mode == OpenMode::Behind {
                                        v.focus_pending = false;
                                    }
                                    if virtual_doc {
                                        v.library = Some(library);
                                        v.note = Some(if decompiled {
                                            "Decompiled .class file: sources are not available."
                                        } else {
                                            "Library source (read-only)."
                                        });
                                    }
                                });
                                if this.library_files.contains(&path) {
                                    view.update(cx, |v, cx| v.set_read_only(true, cx));
                                }
                                cx.subscribe_in(&view, window, Self::on_doc_event).detach();
                                cx.observe(&view, |this, view, cx| {
                                    if this.preview == Some(view.entity_id()) && view.read(cx).is_dirty() {
                                        this.preview = None;
                                    }
                                    cx.notify()
                                })
                                .detach();
                                this.tabs.push(view.clone());
                                if this.diff_wanted.remove(&path) {
                                    this.diff_opened.push(view.clone());
                                }
                                view
                            }
                        };
                        this.apply_recovered(&view, window, cx);
                        this.place(&view, gid, mode, cx);
                        if this.want_preview.take_if(|p| *p == path).is_some() {
                            this.make_preview(&view, window, cx);
                        }
                        if let Some(pos) = pos {
                            this.goto_in(&view, gid, pos, mode, window, cx);
                        }
                        if restore {
                            this.restored_one(&path, Some(&view), cx);
                        }
                        this.changed(cx);
                    })
                    .ok();
                }
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.want_preview.take_if(|p| *p == path);
                        if restore {
                            this.restored_one(&path, None, cx);
                        }
                        let message = match this.recovered.remove(&path) {
                            Some(found) => format!(
                                "Cannot restore {}: {}. Its unsaved text stays in {}",
                                path.display(),
                                e.message,
                                found.file.display()
                            ),
                            None => format!("Cannot open {}: {}", path.display(), e.message),
                        };
                        this.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx))
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    /// Opens the Java server's document of the class or library source `path`, or `path` itself when no server
    /// has one. A source does not wait long for a server that is starting: its tab is replaced later.
    fn open_library_class(
        &mut self,
        path: PathBuf,
        pos: Option<Pos>,
        gid: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use futures::FutureExt as _;
        let source = crate::librarypath::is_library_source(&path);
        let asked = path.clone();
        let mut request = self
            .services
            .backend
            .call_trusted(cx, move |host, w| async move {
                if source {
                    ops::lsp::lsp_resolve_library_source(&host, &w, asked).await
                } else {
                    let uri = ops::lsp::lsp_resolve_class_file(&host, &w, asked).await?;
                    Ok(ops::lsp::LibrarySourceDocument { uri, other_java: None })
                }
            })
            .fuse();
        cx.spawn_in(window, async move |this, cx| {
            let mut late = cx.background_executor().timer(LIBRARY_SOURCE_WAIT).fuse();
            let found = if source {
                futures::select_biased! {
                    found = request => Some(found),
                    _ = late => None,
                }
            } else {
                Some((&mut request).await)
            };
            let waiting = found.is_none();
            let shown = this.update_in(cx, |this, window, cx| {
                let mode = this.wanted.as_ref().filter(|(p, _)| *p == path).map_or(OpenMode::Behind, |(_, m)| *m);
                let target = found.and_then(Result::ok).map(|found| this.library_target(&path, found, cx));
                if target.is_none() {
                    this.as_itself.insert(path.clone());
                }
                let target = target.unwrap_or_else(|| path.clone());
                if this.want_preview.as_ref() == Some(&path) {
                    this.want_preview = Some(target.clone());
                }
                this.open_in(target, pos, gid, mode, window, cx);
            });
            if !waiting || shown.is_err() {
                return;
            }
            let Ok(found) = request.await else { return };
            this.update_in(cx, |this, window, cx| {
                let Some(view) = this.tabs.iter().find(|t| t.read(cx).path == path).cloned() else { return };
                let target = this.library_target(&path, found, cx);
                let at = view.read(cx).state.read(cx).cursor_position();
                let focused = view.read(cx).state.read(cx).focus_handle(cx).is_focused(window);
                let mode = match this.active() == Some(&view) {
                    true if focused => OpenMode::Focus,
                    true => OpenMode::KeepTreeFocus,
                    false => OpenMode::Behind,
                };
                this.open_in(target, Some(Pos::new(at.line, at.character)), gid, mode, window, cx);
                this.close_everywhere(&view, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// The path to open for what the Java server answered for `path`. The file a server keeps for a class of
    /// an archive is read-only.
    fn library_target(
        &mut self,
        path: &Path,
        found: ops::lsp::LibrarySourceDocument,
        cx: &mut Context<Self>,
    ) -> PathBuf {
        if let Some(version) = found.other_java.filter(|_| !std::mem::replace(&mut self.other_java_said, true)) {
            let title = crate::locale::message("JDK classes open from Java {version}", "version", &version.to_string());
            let hint = crate::locale::text(
                "The Java language server uses another JDK than this library. Choose the project JDK in Project Structure.",
            );
            self.overlay.update(cx, |o, cx| o.notify(Level::Info, format!("{title}. {hint}"), cx));
        }
        let target = PathBuf::from(found.uri);
        if ide_vfs::is_archive_path(path) && !ide_core::is_virtual_uri(&target.to_string_lossy()) {
            self.library_files.insert(target.clone());
        }
        target
    }

    /// One open of a session restore is over: the caret comes back, and with the last one the layout is final.
    fn restored_one(&mut self, path: &Path, view: Option<&Entity<DocView>>, cx: &mut Context<Self>) {
        if let (Some(view), Some(state)) = (view, self.restoring.views.get(path).copied()) {
            view.update(cx, |v, cx| v.set_view_state(state, cx));
        }
        self.restoring.open = self.restoring.open.saturating_sub(1);
        if self.restoring.open > 0 {
            return;
        }
        let focus = self.restoring.focus.take();
        self.restoring = Restoring::default();
        for id in self.groups.iter().filter(|g| g.is_empty()).map(|g| g.id).collect::<Vec<_>>() {
            self.drop_group(id);
        }
        if let Some(id) = focus.filter(|id| self.at(*id).is_some()) {
            self.focus_group(id, cx);
        }
        self.changed(cx);
    }

    /// A session restore has opens in flight.
    pub fn restoring(&self) -> bool {
        self.restoring.open > 0
    }

    /// Opens `found.entry.path` and puts the recovered text into its tab.
    pub fn open_recovered(&mut self, found: Found, window: &mut Window, cx: &mut Context<Self>) {
        let path = found.entry.path.clone();
        self.recovered.insert(path.clone(), found);
        self.open(path, None, window, cx);
    }

    fn apply_recovered(&mut self, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let path = view.read(cx).path.clone();
        if let Some(found) = self.recovered.remove(&path) {
            view.update(cx, |v, cx| v.restore(found.entry.text, found.entry.base, window, cx));
        }
    }

    pub fn flush_recovery(&mut self, cx: &mut Context<Self>) {
        for view in self.tabs.clone() {
            view.update(cx, |v, cx| v.recovery_flush(cx));
        }
    }

    /// "Don't Save": the unsaved text of every dirty tab is gone for good.
    pub fn discard_recovery(&mut self, cx: &mut Context<Self>) {
        for view in self.dirty(cx) {
            view.update(cx, |v, _| v.recovery_discard());
        }
    }

    fn on_doc_event(&mut self, view: &Entity<DocView>, event: &DocEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            DocEvent::ShowDiff(path) => cx.emit(AreaEvent::Diff(path.clone())),
            DocEvent::SavedAs(path) | DocEvent::Converted(path) => {
                self.remove(view, window, cx);
                self.open(path.clone(), None, window, cx);
                if matches!(event, DocEvent::SavedAs(_)) {
                    cx.emit(AreaEvent::Created(path.clone()));
                }
            }
            DocEvent::OpenSources { from, to, at } => {
                self.open(to.clone(), Some(*at), window, cx);
                if self.tabs.iter().any(|t| t.read(cx).path == *to) {
                    self.close(view, window, cx);
                }
                let _ = from;
            }
            DocEvent::StageHunk(path, start, lines) => cx.emit(AreaEvent::StageHunk(path.clone(), *start, *lines)),
            DocEvent::CommitHunk(shown) => cx.emit(AreaEvent::CommitHunk(shown.clone())),
            DocEvent::Run(config) => cx.emit(AreaEvent::Run(config.clone())),
            DocEvent::Command(launch) => cx.emit(AreaEvent::Command(launch.clone())),
            DocEvent::Endpoint(endpoint) => cx.emit(AreaEvent::Endpoint(endpoint.clone())),
            DocEvent::UrlRequest(url) => cx.emit(AreaEvent::UrlRequest(url.clone())),
            DocEvent::FileUsages => cx.emit(AreaEvent::FileUsages(view.read(cx).path.clone())),
            DocEvent::HttpRequest(row) => {
                let text = view.read(cx).text(cx);
                let found = ide_http::parse::requests(&text).unwrap_or_default().into_iter().find(|r| r.line == *row);
                if let Some(request) = found {
                    cx.emit(AreaEvent::Http { path: view.read(cx).path.clone(), text, index: request.index });
                }
            }
            DocEvent::Debug(config) => cx.emit(AreaEvent::Debug(config.clone())),
            DocEvent::Coverage(config) => cx.emit(AreaEvent::Coverage(config.clone())),
            DocEvent::Profile(config) => cx.emit(AreaEvent::Profile(config.clone())),
            // The tree that made the move takes it back, and the tabs it moved with it.
            DocEvent::Refactoring { id, redo: false, file_move: true } => cx.emit(AreaEvent::UndoFileMove(*id)),
            DocEvent::Refactoring { file_move: true, .. } => {}
            DocEvent::Refactoring { id, redo, file_move: false } => {
                let (id, redo) = (*id, *redo);
                self.pause_for(id, false, cx);
                self.moving = if self.moves.0 == id { self.moved_tabs(!redo, window, cx) } else { Vec::new() };
                view.read(cx).backend.call_ordered(move |host, w| async move {
                    let result = if redo {
                        ops::lsp::redo_workspace_edit(&host, &w, id).await
                    } else {
                        ops::lsp::undo_workspace_edit(&host, &w, id).await
                    };
                    BackendEvent::Refactored { id, redo, file_move: false, result }
                });
            }
            DocEvent::Acked { base_version, version, changes } => {
                let doc = view.read(cx).doc;
                let others: Vec<_> = self
                    .tabs
                    .iter()
                    .chain(self.mirrors.values())
                    .cloned()
                    .chain(self.diff_views.iter().map(|(v, _)| v.clone()))
                    .filter(|v| v != view && v.read(cx).doc == doc)
                    .collect();
                for other in others {
                    other.update(cx, |v, cx| v.sibling_patch(*base_version, *version, changes.clone(), window, cx));
                }
                self.tab_of(view, cx).update(cx, |v, cx| v.poke(cx));
                let path = view.read(cx).path.clone();
                let (base_version, version) = (*base_version, *version);
                cx.emit(AreaEvent::Edited { path, base_version, version, changes: changes.clone() });
                cx.notify();
            }
            DocEvent::Saved => {
                cx.emit(AreaEvent::Saved(view.read(cx).path.clone()));
                // Typed again while saving: what was asked for is not true any more.
                if view.read(cx).is_dirty() {
                    self.when_clean = None;
                    self.close_when_clean.retain(|v| v != view);
                } else if view.read(cx).path.extension().is_some_and(|e| e == "dart") {
                    cx.emit(AreaEvent::DartSaved(view.read(cx).path.clone()));
                } else if view.read(cx).path.file_name().is_some_and(|n| n == ".gitignore") {
                    cx.emit(AreaEvent::IgnoreSaved(view.read(cx).path.clone()));
                }
                self.after_save(window, cx)
            }
            DocEvent::SaveFailed(message) => {
                self.close_when_clean.clear();
                self.when_clean = None;
                let message = format!("Not saved: {message}");
                self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
            }
            // The editor shows the conflict bar; an operation waiting for the save does not run.
            DocEvent::SaveRefused => {
                if self.when_clean.take().is_some() {
                    let name = view.read(cx).name();
                    let message =
                        format!("Not saved: {name} changed on disk. Load it from disk or save it to overwrite.");
                    self.overlay.update(cx, |o, cx| o.notify(Level::Warning, message, cx));
                }
            }
        }
    }

    fn after_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ready: Vec<_> = self.close_when_clean.iter().filter(|v| !v.read(cx).is_dirty()).cloned().collect();
        self.close_when_clean.retain(|v| v.read(cx).is_dirty());
        for view in ready {
            self.remove(&view, window, cx);
        }
        if self.to_save(cx).is_empty()
            && let Some(then) = self.when_clean.take()
        {
            window.defer(cx, then);
        }
        cx.notify();
    }

    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.active().or(self.active_tab()).cloned() {
            view.update(cx, |v, cx| v.save(cx));
        }
    }

    /// The automatic saves (leaving the window, starting a debug session): [`Self::to_save`].
    pub fn save_all(&mut self, cx: &mut Context<Self>) {
        for view in self.to_save(cx) {
            view.update(cx, |v, cx| v.autosave(cx));
        }
    }

    pub fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.diff_tab().is_some_and(|(_, front)| front) {
            return self.close_diff(self.focus, cx);
        }
        if let Some(key) = self.front_extra() {
            return self.close_extra_asking(&key, window, cx);
        }
        if let Some(view) = self.active_tab().cloned() {
            self.close(&view, window, cx);
        }
    }

    /// Closes the other tabs of the group that holds `keep`.
    pub fn close_others(&mut self, keep: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let gid = self.holder(keep, self.focus);
        let Some(i) = self.at(gid) else { return };
        for view in self.groups[i].tabs.clone() {
            if view != *keep {
                self.close_in(&view, Some(gid), window, cx);
            }
        }
    }

    /// Closes a tab in its group; a document that no other group shows is closed, and asks first when it has unsaved work.
    pub fn close(&mut self, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let view = &self.tab_of(view, cx);
        let gid = self.holder(view, self.focus);
        self.close_in(view, Some(gid), window, cx);
    }

    /// Closes the document in every group that shows it.
    pub fn close_everywhere(&mut self, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let view = &self.tab_of(view, cx);
        self.close_in(view, None, window, cx);
    }

    fn close_in(&mut self, view: &Entity<DocView>, gid: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(gid) = gid
            && self.groups.iter().any(|g| g.id != gid && g.tabs.contains(view))
        {
            self.detach(view, gid);
            if let Some(next) = self.active().cloned() {
                next.update(cx, |v, cx| v.request_focus(cx));
            }
            return self.changed(cx);
        }
        if let Some(session) = view.read(cx).sql_console.clone().filter(|c| c.read(cx).guard().is_some()) {
            return Self::warn_query(&self.overlay, session, window, cx);
        }
        if !view.read(cx).is_dirty() {
            return self.remove(view, window, cx);
        }
        view.update(cx, |v, cx| v.drop_idle_save(cx));
        // A diff viewer that shows the document stays in front: the prompt names the file.
        if let Some(gi) = self.groups.iter().position(|g| g.tabs.contains(view)).filter(|_| !self.claimed(view)) {
            let (id, at) = (self.groups[gi].id, self.groups[gi].tabs.iter().position(|t| t == view).unwrap_or(0));
            self.focus = id;
            self.activate(at, cx);
        }
        let (area, save_view, drop_view) = (cx.entity(), view.clone(), view.clone());
        let area2 = area.clone();
        let prompt = Prompt {
            title: crate::locale::message("Save changes to {file}?", "file", &view.read(cx).name()),
            body: "Your changes will be lost if you do not save them.".into(),
            input: None,
            choices: vec![
                Choice::new("Save", move |_, _, cx| {
                    area.update(cx, |a, cx| {
                        a.close_when_clean.push(save_view.clone());
                        save_view.update(cx, |v, cx| v.save(cx));
                    })
                })
                .primary(),
                Choice::new("Don't Save", move |_, window, cx| {
                    area2.update(cx, |a, cx| {
                        if a.claimed(&drop_view) {
                            drop_view.update(cx, |v, cx| v.reload_from_disk(cx));
                        }
                        a.remove(&drop_view, window, cx)
                    })
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Takes `view` out of group `gid` only; an emptied group goes away unless it is the last.
    fn detach(&mut self, view: &Entity<DocView>, gid: usize) {
        let Some(gi) = self.at(gid) else { return };
        let g = &mut self.groups[gi];
        let Some(t) = g.tabs.iter().position(|x| x == view) else { return };
        g.tabs.remove(t);
        g.active = g.active.saturating_sub(usize::from(t <= g.active && g.active > 0));
        if g.is_empty() {
            self.drop_group(gid);
        }
    }

    /// Removes group `id` from the layout; the keyboard goes to its neighbour. The last group stays.
    fn drop_group(&mut self, id: usize) {
        let Some(i) = self.at(id).filter(|_| self.groups.len() > 1) else { return };
        let before = self.layout.leaves().iter().position(|l| *l == id).unwrap_or(0);
        self.groups.remove(i);
        self.layout = self.layout.clone().remove(id).unwrap_or(Node::Leaf(self.groups[0].id));
        if self.focus == id {
            let leaves = self.layout.leaves();
            self.focus = leaves[before.saturating_sub(1).min(leaves.len() - 1)];
        }
        if self.groups.len() == 1 {
            self.maximized = false;
        }
    }

    fn claimed(&self, view: &Entity<DocView>) -> bool {
        self.claims.iter().any(|(t, token)| t == view && token.strong_count() > 0)
    }

    /// Drops the document and its backend document from every group, whatever it holds. A document a diff viewer
    /// still shows only leaves the groups: the host keeps it open for the viewer, which lets go of it later.
    pub fn remove(&mut self, view: &Entity<DocView>, _: &mut Window, cx: &mut Context<Self>) {
        // Preview replacement and delayed saves can also remove a tab without a close action.
        if view.read(cx).sql_console.as_ref().is_some_and(|c| c.read(cx).guard().is_some()) {
            return;
        }

        if self.claimed(view) {
            for id in self.groups.iter().map(|g| g.id).collect::<Vec<_>>() {
                self.detach(view, id);
            }
            self.close_when_clean.retain(|v| v != view);
            if !self.diff_opened.contains(view) {
                self.diff_opened.push(view.clone());
            }
            return self.changed(cx);
        }
        self.remove_tab(view, cx);
    }

    fn remove_tab(&mut self, view: &Entity<DocView>, cx: &mut Context<Self>) {
        let Some(i) = self.tabs.iter().position(|t| t == view) else { return };
        let gone = self.tabs.remove(i);
        gone.update(cx, |v, _| v.recovery_discard());
        let doc = gone.read(cx).doc;
        self.pinned.remove(&gone.entity_id());
        self.preview = self.preview.filter(|id| *id != gone.entity_id());
        if gone.read(cx).backend.exists(&gone.read(cx).path) {
            self.closed.push(gone.read(cx).path.clone());
        }
        self.closed.drain(..self.closed.len().saturating_sub(20));
        self.close_when_clean.retain(|v| v != view);
        for id in self.groups.iter().map(|g| g.id).collect::<Vec<_>>() {
            self.detach(view, id);
        }
        self.docs.push(DocOp::Close(doc));
        self.changed(cx);
    }

    /// Closes the tabs under `path` (deleted or moved on disk).
    pub fn overlay(&self) -> &Entity<Overlay> {
        &self.overlay
    }

    /// The Project tree's file move `id` updated the references in `edited` (paths after the move) and moved the file
    /// of a tab that opens again at `reopened`: undo in those tabs takes the move back while their text is what the
    /// move left.
    pub fn file_moved(&mut self, id: u32, edited: &[PathBuf], reopened: Option<PathBuf>, cx: &mut Context<Self>) {
        for view in self.tabs.clone() {
            if edited.contains(&view.read(cx).path) {
                view.update(cx, |v, cx| v.remember_file_move(id, cx));
            }
        }
        self.file_move = reopened.map(|path| (id, path));
    }

    /// The tabs of files a refactoring moved, or its undo or redo, open again where the files are now.
    pub fn refactoring_event(&mut self, event: &BackendEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            BackendEvent::Ide(IdeEvent::WorkspaceEditApplied { id, moves, .. }) if !moves.is_empty() => {
                self.moves = (*id, moves.clone());
                let tabs = self.moved_tabs(false, window, cx);
                self.follow_moves(*id, false, tabs, window, cx);
            }
            BackendEvent::Refactored { id, redo, file_move: false, result } => {
                let tabs = std::mem::take(&mut self.moving);
                if result.is_ok() {
                    self.follow_moves(*id, !*redo, tabs, window, cx);
                }
            }
            _ => {}
        }
    }

    /// The tabs of the files in `moves`, or with `back` of the files where they were moved to.
    fn moved_tabs(&self, back: bool, window: &Window, cx: &App) -> Vec<MovedTab> {
        let active = self.active().cloned();
        let mut tabs = Vec::new();
        for view in &self.tabs {
            let v = view.read(cx);
            let to = self.moves.1.iter().find_map(|m| {
                let (from, to) = if back { (&m.to, &m.from) } else { (&m.from, &m.to) };
                let rest = v.path.strip_prefix(&**from).ok()?;
                Some(if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) })
            });
            let Some(to) = to else { continue };
            let state = v.state.read(cx);
            let elsewhere =
                window.focused(cx).is_some_and(|f| !gpui_kit::Focusable::focus_handle(state, cx).contains(&f, window));
            tabs.push(MovedTab {
                from: v.path.clone(),
                to,
                pos: lsp::pos_at(state.text(), state.cursor()),
                group: self.groups.iter().find(|g| g.tabs.contains(view)).map_or(self.focus, |g| g.id),
                mode: match active.as_ref() == Some(view) {
                    true if elsewhere => OpenMode::KeepTreeFocus,
                    true => OpenMode::Focus,
                    false => OpenMode::Behind,
                },
            });
        }
        tabs
    }

    fn follow_moves(
        &mut self,
        id: u32,
        undone: bool,
        tabs: Vec<MovedTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for tab in tabs {
            self.forget_under(&tab.from, window, cx);
            // One typed in since stays as it is.
            let kept = self.tabs.iter().any(|t| t.read(cx).path == tab.from);
            if kept || !self.services.backend.is_file(&tab.to) {
                continue;
            }
            self.moved.insert(tab.to.clone(), (id, undone));
            let group = if self.at(tab.group).is_some() { tab.group } else { self.focus };
            self.open_in(tab.to, Some(tab.pos), group, tab.mode, window, cx);
        }
    }

    /// Edits the host makes while refactoring `id` is undone stay out of the tabs' histories.
    pub fn pause_for(&mut self, id: u32, file_move: bool, cx: &mut Context<Self>) {
        let diffs = self.diff_views.iter().map(|(v, _)| v.clone());
        for tab in self.views().into_iter().chain(diffs).collect::<Vec<_>>() {
            tab.update(cx, |v, cx| v.pause_for(id, file_move, cx));
        }
    }

    pub fn forget_under(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        for view in self.tabs.clone() {
            if view.read(cx).path.starts_with(path) && !view.read(cx).is_dirty() {
                self.remove(&view, window, cx);
            }
        }
    }

    /// Closes the tabs for a project switch; one typed in since the check keeps its text.
    pub fn close_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for view in self.tabs.clone() {
            if !view.read(cx).is_dirty() {
                self.remove(&view, window, cx);
            }
        }
    }

    /// Saves every unsaved tab, then runs `then`; nothing runs when a save fails.
    /// Saves [`Self::to_save`], then runs `then`; callers run it at once when there is nothing to save.
    pub fn save_all_then(&mut self, then: impl FnOnce(&mut Window, &mut App) + 'static, cx: &mut Context<Self>) {
        self.when_clean = Some(Box::new(then));
        self.save_all(cx);
    }

    pub fn group_ids(&self) -> Vec<usize> {
        self.layout.leaves()
    }

    /// Moves the tab at `index` of group `from` into group `to` at slot `at` (in the slots before the move);
    /// within a group it is a reorder. Pinned tabs stay in front of the others.
    pub fn move_tab(&mut self, from: usize, index: usize, to: usize, at: usize, cx: &mut Context<Self>) {
        let (Some(fi), Some(ti)) = (self.at(from), self.at(to)) else { return };
        let Some(view) = self.groups[fi].tabs.get(index).cloned() else { return };
        let pins = self.groups[ti].tabs.iter().filter(|t| self.pinned.contains(&t.entity_id())).count();
        let pinned = self.pinned.contains(&view.entity_id());
        let g = &mut self.groups[ti];
        let active = g.tabs.get(g.active).cloned().filter(|a| *a != view).unwrap_or_else(|| view.clone());
        let mut at = at.min(g.tabs.len());
        let mut removed = false;
        if from == to {
            at -= usize::from(index < at);
            g.tabs.remove(index);
            removed = true;
        } else if let Some(i) = g.tabs.iter().position(|t| *t == view) {
            g.tabs.remove(i);
            at -= usize::from(i < at);
            removed = true;
        }
        let pins = pins - usize::from(pinned && removed);
        let at = if pinned { at.min(pins) } else { at.max(pins) }.min(g.tabs.len());
        g.tabs.insert(at, view.clone());
        g.active = g.tabs.iter().position(|t| *t == active).unwrap_or(0);
        if from != to {
            self.detach(&view, from);
        }
        self.focus_tab(to, &view, cx);
        self.changed(cx);
    }

    fn drop_tab(&mut self, d: &DraggedDocTab, to: usize, at: usize, cx: &mut Context<Self>) {
        if let Some(i) = self.at(d.from).and_then(|g| self.groups[g].tabs.iter().position(|t| *t == d.view)) {
            self.move_tab(d.from, i, to, at, cx);
        }
    }

    fn drop_split(&mut self, d: &DraggedDocTab, anchor: usize, dir: Dir, before: bool, cx: &mut Context<Self>) {
        if let Some(i) = self.at(d.from).and_then(|g| self.groups[g].tabs.iter().position(|t| *t == d.view)) {
            self.split_tab(d.from, i, anchor, dir, before, cx);
        }
    }

    /// Moves the tab at `index` of group `from` into a new group on the `before` or after side of group `anchor`.
    pub fn split_tab(
        &mut self,
        from: usize,
        index: usize,
        anchor: usize,
        dir: Dir,
        before: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.at(from).and_then(|i| self.groups[i].tabs.get(index).cloned()) else { return };
        let id = self.next_group;
        if (from == anchor && self.groups[self.at(from).unwrap()].tabs.len() < 2)
            || !self.layout.split_side(anchor, dir, id, before)
        {
            return;
        }
        self.next_group += 1;
        let mut group = Group::new(id);
        group.tabs.push(view.clone());
        self.groups.push(group);
        self.detach(&view, from);
        self.maximized = false;
        self.focus_tab(id, &view, cx);
        self.changed(cx);
    }

    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// Split Right / Down: a new group next to the active one shows the active tab; `move_tab` takes it out of the old group.
    pub fn split(&mut self, dir: Dir, move_tab: bool, cx: &mut Context<Self>) {
        let Some(view) = self.active_tab().cloned() else { return };
        let (from, id) = (self.focus, self.next_group);
        if !self.layout.split(from, dir, id) {
            return;
        }
        self.next_group += 1;
        let mut group = Group::new(id);
        group.tabs.push(view.clone());
        self.groups.push(group);
        self.focus = id;
        if move_tab {
            self.detach(&view, from);
        }
        self.maximized = false;
        view.update(cx, |v, cx| v.request_focus(cx));
        self.changed(cx);
    }

    /// Folds group `id` into its neighbour: its tabs move over (a document the neighbour has stays single).
    pub fn unsplit(&mut self, id: usize, cx: &mut Context<Self>) {
        let leaves = self.layout.leaves();
        let Some(at) = leaves.iter().position(|l| *l == id).filter(|_| leaves.len() > 1) else { return };
        let into = leaves[if at > 0 { at - 1 } else { 1 }];
        let (Some(from), Some(to)) = (self.at(id), self.at(into)) else { return };
        for view in std::mem::take(&mut self.groups[from].tabs) {
            if !self.groups[to].tabs.contains(&view) {
                self.groups[to].tabs.push(view);
            }
        }
        let extras = std::mem::take(&mut self.groups[from].extras);
        self.groups[to].extras.extend(extras);
        self.drop_group(id);
        self.focus_group(into, cx);
        self.changed(cx);
    }

    pub fn unsplit_all(&mut self, cx: &mut Context<Self>) {
        for id in self.layout.leaves().into_iter().skip(1).rev() {
            self.unsplit(id, cx);
        }
    }

    pub fn flip_split(&mut self, cx: &mut Context<Self>) {
        if self.layout.flip(self.focus) {
            self.changed(cx);
        }
    }

    pub fn toggle_maximized(&mut self, cx: &mut Context<Self>) {
        if self.groups.len() > 1 {
            self.maximized = !self.maximized;
            self.changed(cx);
        }
    }

    pub fn maximized(&self) -> bool {
        self.maximized
    }

    /// What a restart needs to put the tabs back; `None` when nothing is open.
    pub fn snapshot(&self, cx: &App) -> Option<crate::session::Session> {
        use crate::session::{Layout, Session, View};
        fn walk(a: &EditorArea, node: &Node, cx: &App) -> Option<Layout> {
            match node {
                Node::Leaf(id) => {
                    let g = &a.groups[a.at(*id)?];
                    let tabs: Vec<String> = g.tabs.iter().map(|t| t.read(cx).path.display().to_string()).collect();
                    (!tabs.is_empty()).then(|| Layout::Pane { active: g.active.min(tabs.len() - 1), tabs })
                }
                Node::Split(dir, kids) => {
                    let mut kids: Vec<Layout> = kids.iter().filter_map(|k| walk(a, k, cx)).collect();
                    match kids.len() {
                        0 => None,
                        1 => kids.pop(),
                        _ => Some(Layout::Split {
                            dir: if *dir == Dir::Row { "row" } else { "column" }.into(),
                            children: kids,
                        }),
                    }
                }
            }
        }
        let layout = walk(self, &self.layout, cx)?;
        let filled: Vec<usize> = self
            .layout
            .leaves()
            .into_iter()
            .filter(|id| self.at(*id).is_some_and(|i| !self.groups[i].tabs.is_empty()))
            .collect();
        let files = self
            .tabs
            .iter()
            .map(|t| {
                let v = t.read(cx);
                (v.path.display().to_string(), v.view_state(cx))
            })
            .collect::<std::collections::BTreeMap<String, View>>();
        Some(Session {
            version: 1,
            layout,
            active_pane: filled.iter().position(|id| *id == self.focus).unwrap_or(0),
            files,
            tools: None,
        })
    }

    /// Rebuilds the groups of a saved session and opens their files. Does nothing while documents are open.
    pub fn restore(&mut self, session: &crate::session::Session, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.is_empty() {
            self.restore_layout(session, false, window, cx);
        }
    }

    /// Restores file tabs while keeping the original entities of unsaved documents, including
    /// deleted files. Extra tabs (notebooks, consoles, etc.) are outside the file layout.
    pub fn switch_context(&mut self, session: &crate::session::Session, window: &mut Window, cx: &mut Context<Self>) {
        if !self.restoring() {
            self.restore_layout(session, true, window, cx);
        }
    }

    fn restore_layout(
        &mut self,
        session: &crate::session::Session,
        switching: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::session::Layout;
        use std::collections::HashSet;
        fn build(
            l: &Layout,
            next: &mut usize,
            groups: &mut Vec<Group>,
            jobs: &mut Vec<(usize, PathBuf)>,
            r: &mut Restoring,
            dirty: &HashSet<PathBuf>,
            backend: &Backend,
        ) -> Option<Node> {
            match l {
                Layout::Pane { tabs, active } => {
                    let paths: Vec<PathBuf> =
                        tabs.iter().map(PathBuf::from).filter(|p| dirty.contains(p) || backend.is_file(p)).collect();
                    if paths.is_empty() {
                        return None;
                    }
                    let id = *next;
                    *next += 1;
                    groups.push(Group::new(id));
                    if let Some(p) = tabs.get(*active).map(PathBuf::from).filter(|p| paths.contains(p)) {
                        r.active.insert(id, p);
                    }
                    jobs.extend(paths.iter().map(|p| (id, p.clone())));
                    r.order.insert(id, paths);
                    Some(Node::Leaf(id))
                }
                Layout::Split { dir, children } => {
                    let mut kids: Vec<Node> =
                        children.iter().filter_map(|c| build(c, next, groups, jobs, r, dirty, backend)).collect();
                    match kids.len() {
                        0 => None,
                        1 => kids.pop(),
                        _ => Some(Node::Split(if dir == "row" { Dir::Row } else { Dir::Column }, kids)),
                    }
                }
            }
        }
        let (mut next, mut groups, mut jobs, mut restoring) =
            (self.next_group, Vec::new(), Vec::new(), Restoring::default());
        let dirty = self.dirty(cx).iter().map(|t| t.read(cx).path.clone()).collect();
        let layout = match build(
            &session.layout,
            &mut next,
            &mut groups,
            &mut jobs,
            &mut restoring,
            &dirty,
            &self.services.backend,
        ) {
            Some(layout) => layout,
            None if switching && session.files.is_empty() => {
                groups.push(Group::new(next));
                next += 1;
                Node::Leaf(next - 1)
            }
            None => return,
        };
        let leaves = layout.leaves();
        let focus = leaves[session.active_pane.min(leaves.len() - 1)];
        restoring.views = session.files.iter().map(|(p, v)| (PathBuf::from(p), *v)).collect();
        restoring.open = jobs.len();
        if switching {
            self.preview = None;
            self.want_preview = None;
            self.wanted = None;
            let keep: HashSet<_> = jobs.iter().map(|(_, path)| path.clone()).collect();
            let first = &mut groups[0];
            for group in &mut self.groups {
                first.extras.append(&mut group.extras);
            }
            for view in self.tabs.clone() {
                let path = &view.read(cx).path;
                if keep.contains(path) {
                    continue;
                }
                if dirty.contains(path) {
                    first.tabs.push(view);
                } else {
                    self.remove(&view, window, cx);
                }
            }
        }
        if !jobs.is_empty() {
            restoring.focus = Some(focus);
        }
        (self.groups, self.layout, self.focus, self.next_group, self.restoring) =
            (groups, layout, focus, next, restoring);
        self.maximized = false;
        for (id, path) in jobs {
            self.open_in(path, None, id, OpenMode::Restore, window, cx);
        }
        self.changed(cx);
    }

    fn plugin_tab_entries(
        &self,
        path: &PathBuf,
        cx: &App,
    ) -> (Vec<crate::plugins::ui::MenuEntry>, Vec<crate::plugins::ui::MenuEntry>) {
        let backend = &self.services.backend;
        crate::plugins::ui::file_menu("editorTab.context", std::slice::from_ref(path), false, backend, cx)
    }

    fn tab_rows(&self, gid: usize, view: &Entity<DocView>, cx: &App) -> Vec<Row> {
        use cmd::*;
        let Some(g) = self.at(gid).map(|i| &self.groups[i]) else { return Vec::new() };
        let at = g.tabs.iter().position(|t| t == view).unwrap_or(0);
        let split = self.groups.len() > 1;
        let inside = self.root.as_ref().is_some_and(|r| view.read(cx).path.starts_with(r));
        let relative =
            self.root.as_ref().and_then(|r| view.read(cx).path.strip_prefix(r).ok()).map(|p| p.display().to_string());
        let mut rows = vec![
            hinted(Row::item(CLOSE, "Close"), &crate::workspace::CloseTab, cx),
            Row::item(OTHERS, "Close Other Tabs").when(g.tabs.len() > 1),
            Row::item(ALL, "Close All Tabs"),
            Row::item(UNMODIFIED, "Close Unmodified Tabs"),
            Row::item(ALL_BUT_PINNED, "Close All but Pinned")
                .when(g.tabs.iter().any(|t| self.pinned.contains(&t.entity_id()))),
            Row::item(LEFT, "Close Tabs to the Left").when(at > 0),
            Row::item(RIGHT, "Close Tabs to the Right").when(at + 1 < g.tabs.len()),
        ];
        if g.tabs.iter().any(|t| t.read(cx).read_only && !self.pinned.contains(&t.entity_id())) {
            rows.push(Row::item(READ_ONLY, "Close All Read-Only Tabs"));
        }
        rows.push(Row::Sep);
        if let Some(rel) = relative.as_deref().filter(|r| crate::filecolor::pattern(r).is_some()) {
            let settings = self.services.backend.effective();
            let current = crate::filecolor::own(&settings, rel);
            let mut colours: Vec<Row> = crate::filecolor::NAMES
                .iter()
                .enumerate()
                .map(|(i, (name, label))| {
                    let row = Row::item(COLOR + i, *label).active(current.as_deref() == Some(*name));
                    if current.as_deref() == Some(*name) { row.hint("\u{2713}") } else { row }
                })
                .collect();
            if current.is_some() {
                colours.push(Row::Sep);
                colours.push(Row::item(CLEAR_COLOR, "Clear File Color"));
            }
            rows.extend([Row::Sub { label: "File Color".into(), rows: colours }, Row::Sep]);
        }
        rows.extend([
            Row::Sub {
                label: "Copy Path/Reference\u{2026}".into(),
                rows: [
                    Some(Row::item(COPY_ABSOLUTE, "Absolute Path")),
                    Some(Row::item(COPY_ABSOLUTE_LINE, "Absolute Path with Line Number")),
                    Some(Row::item(COPY_NAME, "File Name")),
                    inside.then(|| Row::item(COPY_RELATIVE, "Path From Content Root")),
                    inside.then(|| Row::item(COPY_RELATIVE_LINE, "Path with Line Number")),
                    Some(Row::item(COPY_REFERENCE, "Reference").hint(&clipped(&view.read(cx).reference(cx)))),
                ]
                .into_iter()
                .flatten()
                .collect(),
            },
            Row::Sep,
            hinted(Row::item(SPLIT_RIGHT, "Split Right"), &crate::workspace::SplitRight, cx),
            Row::item(MOVE_RIGHT, "Split and Move Right"),
            Row::item(SPLIT_DOWN, "Split Down"),
            Row::item(MOVE_DOWN, "Split and Move Down"),
        ]);
        if split {
            rows.extend([
                Row::item(MOVE_OPPOSITE, "Move to Opposite Group"),
                Row::item(OPEN_OPPOSITE, "Open in Opposite Group"),
                Row::item(FLIP, "Change Splitter Orientation"),
                Row::item(MAXIMIZE, if self.maximized { "Normalize Splits" } else { "Maximize Editor" }),
                Row::item(UNSPLIT, "Unsplit"),
                Row::item(UNSPLIT_ALL, "Unsplit All"),
            ]);
        }
        rows.extend([
            Row::Sep,
            Row::item(PIN, if self.pinned.contains(&view.entity_id()) { "Unpin Tab" } else { "Pin Tab" }),
        ]);
        if !view.read(cx).is_dirty() {
            rows.push(Row::item(NEW_WINDOW, "Open in New Window"));
        }
        if view.read(cx).path.file_name().is_some_and(|n| n == "Package.swift") {
            rows.extend([
                Row::Sep,
                Row::item(SWIFT_RESOLVE, crate::swift::PackageOperation::Resolve.title()),
                Row::item(SWIFT_UPDATE, crate::swift::PackageOperation::Update.title()),
            ]);
        }
        if let Some(manifest) = crate::installdeps::Manifest::of(&view.read(cx).path, self.root.as_deref()) {
            rows.extend([Row::Sep, Row::item(INSTALL_DEPENDENCIES, manifest.title())]);
        }
        let requirements = view.read(cx).path.file_name().and_then(|n| n.to_str());
        if requirements.is_some_and(ide_workspace::dependencies::python::is_requirements_file) {
            rows.extend([Row::Sep, Row::item(SYNC_REQUIREMENTS, "Sync Requirements from Imports\u{2026}")]);
        }
        rows.extend([
            Row::Sep,
            hinted(Row::item(REOPEN, "Reopen Closed Tab"), &crate::workspace::ReopenClosedTab, cx)
                .when(!self.closed.is_empty()),
            Row::Sep,
            Row::item(REVEAL, "Reveal in Finder").when(!self.services.backend.is_remote()),
            Row::Sep,
            Row::item(BOOKMARK_TABS, "Bookmark Open Tabs\u{2026}"),
        ]);
        let (list, open_in) = self.plugin_tab_entries(&view.read(cx).path, cx);
        crate::plugins::ui::extend_file_menu(&mut rows, &list, &open_in, PLUGIN);
        rows
    }

    /// Pins or unpins `view`; a pinned tab moves in front of the unpinned ones of its group.
    fn toggle_pin(&mut self, gid: usize, view: &Entity<DocView>) {
        let id = view.entity_id();
        self.preview = self.preview.filter(|p| *p != id);
        if !self.pinned.remove(&id) {
            self.pinned.insert(id);
            let Some(gi) = self.at(gid) else { return };
            let pinned = &self.pinned;
            let g = &mut self.groups[gi];
            let active = g.tabs.get(g.active).cloned();
            g.tabs.retain(|t| t != view);
            let at = g.tabs.iter().take_while(|t| pinned.contains(&t.entity_id())).count();
            g.tabs.insert(at, view.clone());
            g.active = active.and_then(|a| g.tabs.iter().position(|t| *t == a)).unwrap_or(0);
        }
    }

    /// Opens the file of the tab closed last again.
    pub fn reopen_closed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while let Some(path) = self.closed.pop() {
            if self.services.backend.exists(&path) && !self.tabs.iter().any(|t| t.read(cx).path == path) {
                return self.open(path, None, window, cx);
            }
        }
    }

    /// Runs a command of the tab menu on `view` in group `gid`.
    pub fn run_tab_command(
        &mut self,
        command: usize,
        gid: usize,
        view: &Entity<DocView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use cmd::*;
        self.menu = None;
        if command >= PLUGIN {
            let path = view.read(cx).path.clone();
            let entries = self.plugin_tab_entries(&path, cx);
            return crate::plugins::ui::run_file_entry(&entries, command - PLUGIN, &[path], window, cx);
        }
        let Some(gi) = self.at(gid) else { return };
        let tabs = self.groups[gi].tabs.clone();
        let at = tabs.iter().position(|t| t == view).unwrap_or(0);
        let close = |this: &mut Self, list: Vec<Entity<DocView>>, window: &mut Window, cx: &mut Context<Self>| {
            for v in list {
                this.close_in(&v, Some(gid), window, cx);
            }
        };
        let path = view.read(cx).path.clone();
        let pins = self.pinned.clone();
        let pinned = |t: &Entity<DocView>| pins.contains(&t.entity_id());
        let copy = |text: String, cx: &mut Context<Self>| cx.write_to_clipboard(ClipboardItem::new_string(text));
        match command {
            CLOSE => close(self, vec![view.clone()], window, cx),
            OTHERS => close(self, tabs.iter().filter(|t| *t != view && !pinned(t)).cloned().collect(), window, cx),
            ALL => close(self, tabs, window, cx),
            ALL_BUT_PINNED => close(self, tabs.iter().filter(|t| !pinned(t)).cloned().collect(), window, cx),
            UNMODIFIED => {
                close(self, tabs.iter().filter(|t| !t.read(cx).is_dirty() && !pinned(t)).cloned().collect(), window, cx)
            }
            LEFT => close(self, tabs[..at].iter().filter(|t| !pinned(t)).cloned().collect(), window, cx),
            RIGHT => close(self, tabs[at + 1..].iter().filter(|t| !pinned(t)).cloned().collect(), window, cx),
            PIN => self.toggle_pin(gid, view),
            READ_ONLY => {
                close(self, tabs.iter().filter(|t| t.read(cx).read_only && !pinned(t)).cloned().collect(), window, cx)
            }
            NEW_WINDOW => {
                self.close_in(view, Some(gid), window, cx);
                window.defer(cx, move |_, cx| {
                    crate::workspace::Workspace::open_sharing(path, cx);
                });
            }
            REOPEN => self.reopen_closed(window, cx),
            REVEAL => cx.reveal_path(&ide_vfs::file_manager_path(&path)),
            SWIFT_RESOLVE => cx.emit(AreaEvent::SwiftPackage(crate::swift::PackageOperation::Resolve, path)),
            SWIFT_UPDATE => cx.emit(AreaEvent::SwiftPackage(crate::swift::PackageOperation::Update, path)),
            SYNC_REQUIREMENTS => cx.emit(AreaEvent::SyncRequirements(path)),
            INSTALL_DEPENDENCIES => cx.emit(AreaEvent::InstallDependencies(path)),
            BOOKMARK_TABS => window.dispatch_action(Box::new(crate::bookmarks::BookmarkOpenTabs), cx),
            n @ COLOR..=CLEAR_COLOR => {
                self.set_file_color(&path, crate::filecolor::NAMES.get(n - COLOR).map(|c| c.0), cx)
            }
            COPY_ABSOLUTE => copy(path.display().to_string(), cx),
            COPY_ABSOLUTE_LINE => copy(view.read(cx).path_with_line(true, cx), cx),
            COPY_RELATIVE_LINE => copy(view.read(cx).path_with_line(false, cx), cx),
            COPY_NAME => copy(view.read(cx).name(), cx),
            COPY_REFERENCE => copy(view.read(cx).reference(cx), cx),
            COPY_RELATIVE => {
                if let Some(rel) = self.root.as_ref().and_then(|r| path.strip_prefix(r).ok()) {
                    copy(rel.display().to_string(), cx)
                }
            }
            SPLIT_RIGHT | MOVE_RIGHT | SPLIT_DOWN | MOVE_DOWN => {
                self.focus_tab(gid, view, cx);
                let dir = if matches!(command, SPLIT_RIGHT | MOVE_RIGHT) { Dir::Row } else { Dir::Column };
                self.split(dir, matches!(command, MOVE_RIGHT | MOVE_DOWN), cx);
            }
            MOVE_OPPOSITE | OPEN_OPPOSITE => {
                let leaves = self.layout.leaves();
                let from = leaves.iter().position(|l| *l == gid).unwrap_or(0);
                let to = leaves[(from + 1) % leaves.len()];
                if to != gid {
                    self.place(view, to, OpenMode::Focus, cx);
                    if command == MOVE_OPPOSITE {
                        self.detach(view, gid);
                    }
                    self.changed(cx);
                }
            }
            FLIP => {
                self.focus = gid;
                self.flip_split(cx)
            }
            MAXIMIZE => {
                self.focus = gid;
                self.toggle_maximized(cx)
            }
            UNSPLIT => self.unsplit(gid, cx),
            UNSPLIT_ALL => self.unsplit_all(cx),
            n if n >= TAB => self.activate_in(gid, n - TAB, cx),
            _ => {}
        }
        cx.notify();
    }

    fn set_file_color(&mut self, path: &Path, color: Option<&str>, cx: &mut Context<Self>) {
        let Some(rel) = self.root.as_ref().and_then(|r| path.strip_prefix(r).ok()).map(|p| p.display().to_string())
        else {
            return;
        };
        let backend = self.services.backend.clone();
        let settings = backend.effective();
        let Some((scopes, colors)) = crate::filecolor::with_own(&settings, &rel, color) else { return };
        let (scopes, colors) = (serde_json::to_string(&scopes), serde_json::to_string(&colors));
        let (Ok(scopes), Ok(colors)) = (scopes, colors) else { return };
        let task = backend.call(cx, move |host, w| async move {
            use ide_workspace::SettingsScope::Project;
            ide_host::ops::project::settings_set(&host, &w, Project, "scopes".into(), scopes)?;
            ide_host::ops::project::settings_set(&host, &w, Project, "fileColors".into(), colors)
        });
        cx.spawn(async move |_, cx| {
            if task.await.is_ok() {
                // The tab and the project view take the new colour.
                cx.update(|cx| {
                    crate::filecolor::invalidate(&backend.window, cx);
                    cx.refresh_windows();
                });
            }
        })
        .detach();
    }

    fn focus_tab(&mut self, gid: usize, view: &Entity<DocView>, cx: &mut Context<Self>) {
        if let Some(i) = self.at(gid).and_then(|g| self.groups[g].tabs.iter().position(|t| t == view)) {
            self.activate_in(gid, i, cx);
        }
    }

    fn activate_in(&mut self, gid: usize, index: usize, cx: &mut Context<Self>) {
        if self.at(gid).is_some() {
            self.focus = gid;
            self.activate(index, cx);
        }
    }

    /// Opens the right-click menu of a tab.
    pub fn open_tab_menu(&mut self, at: Point<Pixels>, gid: usize, view: Entity<DocView>, cx: &mut Context<Self>) {
        self.menu = Some(Pop::Tab { at, gid, view });
        cx.notify();
    }

    fn extra_menu(&self, at: Point<Pixels>, key: String, cx: &mut Context<Self>) -> AnyElement {
        const RENAME: usize = 1;
        let mut rows = vec![hinted(Row::item(cmd::CLOSE, "Close"), &crate::workspace::CloseTab, cx)];
        if crate::agent::tab::tab_task(&key).is_some() {
            rows.extend([Row::Sep, Row::item(RENAME, "Rename\u{2026}")]);
        }
        let (pick, close) = (cx.entity(), cx.entity());
        ctxpop::menu(
            "extra-tab-menu",
            at,
            &rows,
            move |id| {
                let (area, key) = (pick.clone(), key.clone());
                Box::new(move |_, window, cx| {
                    area.update(cx, |a, cx| {
                        a.menu = None;
                        match crate::agent::tab::tab_task(&key) {
                            Some(task) if id == RENAME => cx.emit(AreaEvent::RenameAgentTask(task.to_owned())),
                            _ => a.close_extra_asking(&key, window, cx),
                        }
                        cx.notify();
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |a, cx| {
                    a.menu = None;
                    cx.notify()
                })
            },
            cx,
        )
        .into_any_element()
    }

    fn menu_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let me = cx.entity();
        if let Some(Pop::Extra { at, key }) = &self.menu {
            return Some(self.extra_menu(*at, key.clone(), cx));
        }
        let (at, gid, view, rows, prefix) = match self.menu.as_ref()? {
            Pop::Extra { .. } => return None,
            Pop::Tab { at, gid, view } => (*at, *gid, Some(view.clone()), self.tab_rows(*gid, view, cx), "tab-menu"),
            Pop::Overflow { at, gid, .. } => {
                let g = &self.groups[self.at(*gid)?];
                let rows = g
                    .tabs
                    .iter()
                    .enumerate()
                    .map(|(i, t)| Row::data(cmd::TAB + i, t.read(cx).tab_name()).active(i == g.active))
                    .collect();
                (*at, *gid, None, rows, "tabs-menu")
            }
        };
        let (pick, close) = (me.clone(), me);
        Some(
            ctxpop::menu(
                prefix,
                at,
                &rows,
                move |id| {
                    let (area, view) = (pick.clone(), view.clone());
                    Box::new(move |_, window, cx| {
                        area.update(cx, |a, cx| {
                            let view =
                                view.clone().or_else(|| a.at(gid).and_then(|g| a.groups[g].tabs.first().cloned()));
                            if let Some(view) = view {
                                a.run_tab_command(id, gid, &view, window, cx)
                            }
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |a, cx| {
                        a.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }

    fn render_tab(
        &self,
        gid: usize,
        gi: usize,
        i: usize,
        view: &Entity<DocView>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let (status, errors) = self.mark(view, cx);
        let colors = crate::filecolor::resolver(&self.services.backend, cx);
        let v = view.read(cx);
        let dirty = v.is_dirty();
        let name = v.name();
        let icon = icons::file_icon(&name, metrics::ICON, cx);
        let (name, tooltip) = (v.tab_name(), v.tab_title.tooltip().map(str::to_owned));
        let active = self.shows(gi, i);
        let (close_view, middle_view) = (view.clone(), view.clone());
        let pinned = self.pinned.contains(&view.entity_id());
        let key = if gi == 0 { format!("{i}") } else { format!("{gi}-{i}") };
        let (tab_key, close_key) = (format!("tab-{key}"), format!("tab-close-{key}"));
        let group = SharedString::from(format!("tab-{gid}-{i}"));
        let preview = self.preview == Some(view.entity_id());
        let ghost = DraggedDocTab { view: view.clone(), from: gid, name: name.clone() };
        let lifted = dragged_tab(cx) == Some(view.entity_id());
        let line = group.clone();
        let promote = view.clone();
        div()
            .id(("tab", gid * 10_000 + i))
            .relative()
            .when(lifted, |d| d.invisible())
            .on_drag(ghost, |d, _, _, cx| {
                let ghost = cx.new(|_| d.clone());
                cx.set_global(DragFrom(d.view.entity_id(), ghost.downgrade()));
                ghost
            })
            .on_drop(cx.listener(move |this, d: &DraggedDocTab, _, cx| this.drop_tab(d, gid, i, cx)))
            .debug_selector(move || tab_key.clone())
            .when_some(tooltip, |d, tip| d.tooltip(theme::tooltip(tip)))
            .group(group.clone())
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(metrics::TAB_GAP)
            .h(metrics::tab())
            .max_w(px(260.))
            .px(metrics::TAB_INSET)
            .rounded(metrics::TAB_RADIUS)
            .cursor_pointer()
            .border_1()
            .when_some(colors.tint(&v.path, crate::filecolor::Place::EditorTabs, p.island), |d, tint| d.bg(tint))
            .when(active, |d| d.bg(p.tab_selected).border_color(p.tab_selected_border).text_color(p.fg_strong))
            .when(!active, |d| {
                d.border_color(gpui_kit::transparent_black()).text_color(p.fg_secondary).hover(|d| d.bg(p.tab_hover))
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.focus = gid;
                if event.click_count() >= 2 && this.preview == Some(promote.entity_id()) {
                    this.preview = None;
                }
                if event.modifiers().alt {
                    if let Some(keep) = this.at(gid).and_then(|g| this.groups[g].tabs.get(i).cloned()) {
                        this.close_others(&keep, window, cx);
                    }
                } else {
                    this.activate(i, cx);
                }
            }))
            .on_mouse_down(MouseButton::Right, {
                let view = view.clone();
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.open_tab_menu(event.position, gid, view.clone(), cx)
                })
            })
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(move |this, _, window, cx| this.close_in(&middle_view, Some(gid), window, cx)),
            )
            .child(icon)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when_some(status, |d, kind| d.text_color(crate::tree::status_colour(kind, &p)))
                    .when(errors, |d| d.underline().text_decoration_wavy().text_decoration_color(p.wave_error))
                    .when(preview, |d| d.font_family(theme::UI_ITALIC_FONT).italic())
                    .child(name),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    // A group drag style is evaluated only for a child with a hitbox.
                    .cursor_pointer()
                    .top_0()
                    .bottom_0()
                    .w(px(2.))
                    .group_drag_over::<DraggedDocTab>(line, |d| d.bg(p.tab_selected_border)),
            )
            .child(
                div()
                    .id(("close", gid * 10_000 + i))
                    .debug_selector(move || close_key.clone())
                    .size(metrics::TAB_CLOSE)
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::control_radius())
                    .hover(|d| d.bg(p.toolbar_hover))
                    .child(
                        div()
                            .size(px(6.))
                            .rounded_full()
                            .bg(p.fg_secondary)
                            .when(!dirty, |d| d.invisible())
                            .group_hover(group.clone(), |d| d.invisible()),
                    )
                    .child(
                        div()
                            .absolute()
                            .when(!active || dirty, |d| d.invisible())
                            .group_hover(group.clone(), |d| d.visible())
                            .child(icons::icon("close", px(12.), cx)),
                    )
                    .when(pinned, |d| {
                        d.child(div().absolute().bg(p.tab_selected).child(icons::icon("pin", px(12.), cx)))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if pinned {
                            this.toggle_pin(gid, &close_view);
                            cx.notify();
                        } else {
                            this.close_in(&close_view, Some(gid), window, cx)
                        }
                    })),
            )
            .into_any_element()
    }

    fn render_extra_tab(&self, id: usize, gi: usize, i: usize, extra: ExtraTab, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let front = self.groups[gi].extra_front == Some(i);
        let (key, close_key, menu_key) = (extra.key.clone(), extra.key.clone(), extra.key.clone());
        let selector = format!("extra-tab-{}", extra.key);
        let close_selector = format!("extra-tab-close-{}", extra.key);
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .flex_none()
            .h(metrics::tab())
            .px(metrics::TAB_INSET)
            .flex()
            .flex_row()
            .items_center()
            .gap(metrics::TAB_GAP)
            .rounded(metrics::TAB_RADIUS)
            .cursor_pointer()
            .when(front, |d| d.bg(p.tab_selected))
            .when(!front, |d| d.hover(|d| d.bg(p.tab_hover)))
            .child(icons::icon(extra.icon, metrics::ICON, cx))
            .child(extra.title.clone())
            .children(extra.mark.clone().map(|(mark, tip)| {
                let selector = format!("extra-tab-mark-{}-{}", extra.key, mark.id());
                let color = match mark {
                    TabMark::Busy => p.accent,
                    TabMark::Warning => p.warning,
                    TabMark::Danger => p.danger,
                    TabMark::Success => p.success,
                };
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .size(px(6.))
                    .rounded_full()
                    .bg(color)
                    .tooltip(theme::tooltip(tip))
            }))
            .child(
                div()
                    .id(SharedString::from(close_selector.clone()))
                    .debug_selector(move || close_selector.clone())
                    .size(px(16.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::control_radius())
                    .hover(|d| d.bg(p.toolbar_hover))
                    .child(icons::icon("close", px(12.), cx))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_extra_asking(&close_key, window, cx)
                    })),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.close_extra_asking(&extra.key, window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.menu = Some(Pop::Extra { at: event.position, key: menu_key.clone() });
                    this.menu_focus.focus(window, cx);
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some((gi, i)) = this.find_extra(&key) {
                    let g = &mut this.groups[gi];
                    (g.extra_front, g.diff_front) = (Some(i), false);
                    this.focus = id;
                    this.changed(cx);
                }
            }))
            .into_any_element()
    }

    fn render_group(&mut self, id: usize, live: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(gi) = self.at(id) else { return div().into_any_element() };
        let p = *theme::palette(cx);
        if id == self.focus && self.reveal {
            if self.active_tab_visible() {
                self.reveal = false;
            } else {
                let g = &self.groups[gi];
                g.scroll.scroll_to_item(g.front_slot());
            }
        }
        let views = self.groups[gi].tabs.clone();
        let mut tabs = Vec::new();
        for (i, v) in views.iter().enumerate() {
            tabs.push(self.render_tab(id, gi, i, v, cx));
        }
        if let Some(diff) = self.groups[gi].diff.clone() {
            let front = self.groups[gi].diff_front;
            let name = diff.read(cx).tab_name();
            tabs.push(
                div()
                    .id(("diff-tab", id))
                    .debug_selector(move || format!("diff-tab-{id}"))
                    .flex_none()
                    .h(metrics::tab())
                    .px(metrics::TAB_INSET)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(metrics::TAB_GAP)
                    .rounded(metrics::TAB_RADIUS)
                    .cursor_pointer()
                    .when(front, |d| d.bg(p.tab_selected))
                    .when(!front, |d| d.hover(|d| d.bg(p.tab_hover)))
                    .child(icons::icon("diff", metrics::ICON, cx))
                    .child(name)
                    .child(
                        div()
                            .id(("diff-tab-close", id))
                            .debug_selector(move || format!("diff-tab-close-{id}"))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::control_radius())
                            .hover(|d| d.bg(p.toolbar_hover))
                            .child(icons::icon("close", px(12.), cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_diff(id, cx)
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(gi) = this.at(id) {
                            this.groups[gi].diff_front = true;
                            this.groups[gi].extra_front = None;
                            this.focus = id;
                            this.changed(cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        for (i, extra) in self.groups[gi].extras.clone().into_iter().enumerate() {
            tabs.push(self.render_extra_tab(id, gi, i, extra, cx));
        }
        let overflow = self.groups[gi].scroll.max_offset().x > px(0.);
        let more = overflow.then(|| {
            div()
                .id(("tabs-more", id))
                .debug_selector(move || format!("tabs-more-{id}"))
                .flex_none()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.toolbar_hover))
                .child(icons::icon("chevron-down", px(14.), cx))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    this.menu = Some(Pop::Overflow { at: event.position(), gid: id });
                    this.menu_focus.focus(window, cx);
                    cx.notify();
                }))
        });
        let actions = views.get(self.groups[gi].active).cloned().map(|view| {
            let button = |name: &'static str, tip: &'static str| {
                div()
                    .id(name)
                    .debug_selector(move || format!("{name}-{id}"))
                    .flex_none()
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .hover(|d| d.bg(p.toolbar_hover))
                    .tooltip(theme::tooltip(tip.to_owned()))
                    .child(icons::icon(if name == "tab-split" { "split" } else { "more" }, px(14.), cx))
            };
            let menu_view = view.clone();
            div()
                .flex()
                .flex_row()
                .flex_none()
                .gap(px(2.))
                .child(button("tab-split", "Split Right").on_click(cx.listener(move |this, _, _, cx| {
                    this.focus = id;
                    this.split(Dir::Row, false, cx)
                })))
                .child(button("tab-actions", "Tab Actions").on_click(cx.listener(
                    move |this, event: &ClickEvent, window, cx| {
                        this.menu = Some(Pop::Tab { at: event.position(), gid: id, view: menu_view.clone() });
                        this.menu_focus.focus(window, cx);
                        cx.notify();
                    },
                )))
        });
        let lone = self.groups[gi].tabs.len() < 2;
        let dragging =
            dragged_tab(cx).is_some_and(|f| !lone || self.groups[gi].tabs.iter().all(|t| t.entity_id() != f));
        let edges: Vec<_> = if dragging {
            [
                ("left", Dir::Row, true),
                ("right", Dir::Row, false),
                ("top", Dir::Column, true),
                ("bottom", Dir::Column, false),
            ]
            .into_iter()
            .map(|(name, dir, before)| {
                let row = dir == Dir::Row;
                div()
                    .id(format!("tab-edge-{id}-{name}"))
                    .debug_selector(move || format!("tab-edge-{id}-{name}"))
                    .absolute()
                    .when(row, |d| d.top_0().bottom_0().w(relative(0.25)))
                    .when(!row, |d| d.left(relative(0.25)).right(relative(0.25)).h(relative(0.25)))
                    .when(name == "left", |d| d.left_0())
                    .when(name == "right", |d| d.right_0())
                    .when(name == "top", |d| d.top_0())
                    .when(name == "bottom", |d| d.bottom_0())
                    .drag_over::<DraggedDocTab>(move |d, _, _, _| d.bg(p.hover))
                    .on_drop(cx.listener(move |this, d: &DraggedDocTab, _, cx| this.drop_split(d, id, dir, before, cx)))
            })
            .collect()
        } else {
            Vec::new()
        };
        let diff_body = self.groups[gi].diff.clone().filter(|_| self.groups[gi].diff_front);
        let extra_body =
            self.groups[gi].extra_front.and_then(|i| self.groups[gi].extras.get(i)).map(|e| e.view.clone());
        let body = match views.get(self.groups[gi].active) {
            _ if extra_body.is_some() => div().size_full().children(extra_body).into_any_element(),
            _ if diff_body.is_some() => div().size_full().child(diff_body.unwrap()).into_any_element(),
            Some(view) if live => {
                let shown = self.mirrors.get(&(id, view.entity_id())).unwrap_or(view).clone();
                div().size_full().child(shown).into_any_element()
            }
            Some(view) => {
                let name = view.read(cx).name();
                div()
                    .id(("also", id))
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(p.fg_subtle)
                    .child(format!("Opening {name}"))
                    .into_any_element()
            }
            None => {
                let (hints, hidden) = (self.hint_keys.clone(), self.project_hidden);
                div()
                    .id(("empty", id))
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .p(px(16.))
                    .overflow_y_scroll()
                    .debug_selector(|| "empty-editor".into())
                    .text_size(metrics::fs_ui() + px(3.))
                    .line_height(relative(1.8))
                    .text_color(p.fg_muted)
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                        for path in paths.paths().iter().filter(|p| p.is_file()) {
                            this.open(path.clone(), None, window, cx);
                        }
                    }))
                    .child(
                        div()
                            .flex_basis(relative(0.375))
                            .flex_shrink_1()
                            .min_h_0()
                            .mb(-((metrics::fs_ui() + px(3.)) * 1.5)),
                    )
                    .child(div().flex().flex_col().flex_none().children(EMPTY_HINTS.iter().enumerate().filter_map(
                        |(i, (label, action))| {
                            if i == 1 && !hidden {
                                return None;
                            }
                            let name =
                                div().text_color(if action.is_none() { p.fg_subtle } else { p.fg_muted }).child(*label);
                            let keys = hints.get(i).cloned().flatten();
                            let row = div()
                                .id(("empty-hint", i))
                                .debug_selector(move || format!("empty-hint-{i}"))
                                .flex()
                                .flex_row()
                                .gap(px(8.))
                                .child(name)
                                .children(
                                    keys.map(|k| div().font_family(theme::CODE_FONT).text_color(p.fg_strong).child(k)),
                                );
                            Some(match action {
                                Some(make) => row
                                    .cursor_pointer()
                                    .hover(|d| d.text_color(p.fg_secondary))
                                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                        window.dispatch_action(make(), cx)
                                    })
                                    .into_any_element(),
                                None => row.into_any_element(),
                            })
                        },
                    )))
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_none()
                    .h(metrics::header())
                    .px(metrics::TAB_INSET)
                    .child(
                        div()
                            .id(("tab-strip", id))
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_w_0()
                            .gap(px(4.))
                            .overflow_x_scroll()
                            .track_scroll(&self.groups[gi].scroll)
                            .on_drop(
                                cx.listener(move |this, d: &DraggedDocTab, _, cx| this.drop_tab(d, id, usize::MAX, cx)),
                            )
                            .children(tabs),
                    )
                    .children(more)
                    .children(actions),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .on_drop(cx.listener(move |this, d: &DraggedDocTab, _, cx| this.drop_tab(d, id, usize::MAX, cx)))
                    .children(edges)
                    .capture_any_mouse_down(cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                        if this.focus != id {
                            this.focus = id;
                            this.changed(cx);
                        }
                    }))
                    .child(body),
            )
            .into_any_element()
    }

    fn render_node(&mut self, node: &Node, live: &HashMap<usize, bool>, cx: &mut Context<Self>) -> AnyElement {
        match node {
            Node::Leaf(id) => self.render_group(*id, live.get(id).copied().unwrap_or(true), cx),
            Node::Split(dir, kids) => {
                let line = cx.theme().border;
                let row = *dir == Dir::Row;
                let cells: Vec<_> = kids
                    .iter()
                    .enumerate()
                    .map(|(i, k)| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .when(i > 0, |d| {
                                if row { d.border_l_1().border_color(line) } else { d.border_t_1().border_color(line) }
                            })
                            .child(self.render_node(k, live, cx))
                    })
                    .collect();
                div()
                    .size_full()
                    .flex()
                    .when(row, |d| d.flex_row())
                    .when(!row, |d| d.flex_col())
                    .children(cells)
                    .into_any_element()
            }
        }
    }
}

type HintAction = fn() -> Box<dyn Action>;

/// The empty editor's hints: label and the action a click runs.
const EMPTY_HINTS: [(&str, Option<HintAction>); 6] = [
    ("Search Everywhere", Some(|| Box::new(SearchEverywhere))),
    ("Project", Some(|| Box::new(crate::menus::ViewProject))),
    ("Go to File", Some(|| Box::new(OpenFile))),
    ("Recent Files", Some(|| Box::new(crate::quick::RecentFiles))),
    ("Navigation Bar", Some(|| Box::new(crate::quick::NavigationBar))),
    ("Drop files here to open them", None),
];

/// The row with the keys of its action.
fn hinted(row: Row, action: &dyn Action, cx: &App) -> Row {
    match crate::ctxmenu::keys(action, cx) {
        Some(keys) => row.hint(&keys),
        None => row,
    }
}

#[cfg(not(target_os = "macos"))]
const HINT_FALLBACKS: [Option<&str>; 5] = [Some("Double Shift"), None, None, None, None];
#[cfg(target_os = "macos")]
const HINT_FALLBACKS: [Option<&str>; 5] = [Some("Double \u{21E7}"), None, None, None, Some("\u{2325}Home")];

impl Render for EditorArea {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _render = gpui_kit::frame_trace::stage("editor_area");
        self.hint_keys = if self.groups.iter().any(|g| g.tabs.is_empty()) {
            EMPTY_HINTS
                .iter()
                .zip(HINT_FALLBACKS)
                .map(|((_, make), fallback)| {
                    make.and_then(|m| crate::ctxmenu::shortcut(window, m().as_ref(), None))
                        .or(fallback.map(str::to_owned))
                })
                .collect()
        } else {
            Vec::new()
        };
        self.sync_mirrors(window, cx);
        self.sweep_diff_tabs(cx);
        self.nav_tick(cx);
        let mut live = HashMap::new();
        for id in self.layout.leaves() {
            let Some(view) = self.at(id).and_then(|i| self.groups[i].tabs.get(self.groups[i].active).cloned()) else {
                continue;
            };
            live.insert(id, !self.mirror_wait.contains(&(id, view.entity_id())));
        }
        let layout = if self.maximized { Node::Leaf(self.focus) } else { self.layout.clone() };
        let menu = self.menu_view(cx);
        div()
            .size_full()
            .track_focus(&self.menu_focus)
            .on_action(cx.listener(|this, _: &crate::lsp::RecentLocations, _, cx| this.recent_locations(cx)))
            .child(self.render_node(&layout, &live, cx))
            .children(menu)
    }
}

impl EditorArea {
    /// Shows `tab` in front: the tab with its key wherever it is (its view replaced by the new one), else a new tab in the
    /// focused group.
    pub fn open_view(&mut self, tab: ViewTab, cx: &mut Context<Self>) {
        let extra = ExtraTab { key: tab.key, title: tab.title, icon: tab.icon, view: tab.view, mark: None };
        let (gi, i) = match self.find_extra(&extra.key) {
            Some((gi, i)) => {
                self.groups[gi].extras[i] = extra;
                (gi, i)
            }
            None => {
                let gi = self.at(self.focus).unwrap_or(0);
                self.groups[gi].extras.push(extra);
                (gi, self.groups[gi].extras.len() - 1)
            }
        };
        let g = &mut self.groups[gi];
        (g.extra_front, g.diff_front) = (Some(i), false);
        self.focus = g.id;
        self.changed(cx);
    }

    /// The view tabs of every group, in visual order of the groups.
    pub fn view_tabs(&self) -> Vec<ViewTab> {
        let tab =
            |e: &ExtraTab| ViewTab { key: e.key.clone(), title: e.title.clone(), icon: e.icon, view: e.view.clone() };
        self.groups.iter().flat_map(|g| g.extras.iter().map(tab)).collect()
    }

    /// The key of the view tab shown in front of the focused group.
    pub fn front_view(&self) -> Option<String> {
        self.front_extra()
    }

    pub fn close_view(&mut self, key: &str, cx: &mut Context<Self>) {
        self.close_extra(key, cx)
    }
}

#[cfg(test)]
mod cmd_ids {
    #[test]
    fn are_unique() {
        let src = include_str!("editor.rs");
        let body = &src[src.find("mod cmd {").unwrap()..];
        let body = &body[..body.find("\n}").unwrap()];
        let mut seen = std::collections::HashMap::new();
        for line in body.lines().filter_map(|l| l.trim().strip_prefix("pub const ")) {
            let (name, value) = line.split_once(": usize = ").unwrap();
            if name == "KINDS" {
                continue;
            }
            let value = value.trim_end_matches(';').to_string();
            if let Some(other) = seen.insert(value.clone(), name.to_string()) {
                panic!("{other} and {name} share command id {value}");
            }
        }
    }
}

#[cfg(test)]
mod touch_tests {
    use super::{MAX_TOUCHED_PARTS, touch};

    #[test]
    fn many_apart_parts_collapse_into_one_span() {
        let mut touched = Vec::new();
        for i in 0..=MAX_TOUCHED_PARTS {
            touch(&mut touched, i * 10, i * 10);
        }
        assert_eq!(touched, vec![(0, MAX_TOUCHED_PARTS * 10)]);
    }
}
