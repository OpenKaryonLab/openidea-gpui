//! Code intelligence: the editor's completion, hover and definition providers backed by the host,
//! the diagnostics store and the language server state.
//!
//! Editor positions are character columns, the host's are UTF-16 columns; every conversion goes
//! through [`pos_at`] and [`offset_of`].

use crate::backend::{Backend, BackendEvent};
use crate::editor::DocView;
use crate::snippet::{self, Snippet};
use crate::workspace::ToolId;
use futures::future::{Either, Future};
use gpui_kit::component::input::{CompletionProvider, DefinitionProvider, HoverProvider, Rope, RopeExt as _};
use gpui_kit::*;
use ide_core::event::ServerStatus;
use ide_core::{DocId, IdeEvent, Location, Pos, RequestId, Severity};
use ide_host::Host;
use ide_lsp::types::{CompletionItem, GotoKind, Hover};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

pub mod cells;

actions!(
    lsp,
    [
        FindReferences,
        RenameSymbol,
        FormatDocument,
        GotoImplementation,
        GotoTypeDeclaration,
        GotoSourceDefinition,
        GotoProjectConfig,
        OpenTsServerLog,
        RestartTypeScriptService,
        ChooseLookupItemReplace,
        ParameterInfo,
        QuickDocumentation,
        ExternalDocumentation,
        NavBack,
        NavForward,
        RecentLocations,
        ShowUsages,
        GotoSuperMethod,
        GotoRelated,
        SwitchHeaderSource,
        ShowMacroExpansion,
        ExpressionTypeInfo,
        NextProblem,
        PrevProblem,
        ApplyQuickFix,
        GenerateCode,
        ExpandMacroRecursively,
        RefactorThis,
        RefactorMove,
        RefactorVariable,
        RefactorConstant,
        RefactorParameter,
        RefactorField,
        RefactorMethod,
        RefactorInline,
        RefactorSignature,
        RefactorInterface,
        RefactorSuperclass,
        RefactorTypeAlias,
        RefactorSafeDelete,
        RefactorPullUp,
        RefactorPushDown,
        ConvertJavaToKotlin
    ]
);

/// A C, C++ or Objective-C file (by extension), whose `#include` lines and macros clangd knows.
pub fn is_c_family(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some(
            "c" | "cc"
                | "cpp"
                | "cxx"
                | "c++"
                | "h"
                | "hh"
                | "hpp"
                | "hxx"
                | "h++"
                | "ipp"
                | "inl"
                | "tpp"
                | "m"
                | "mm"
        )
    )
}

/// The byte range of the path of an `#include` / `#import` line, quotes or angle brackets included.
pub fn include_span(line: &str) -> Option<Range<usize>> {
    let t = line.trim_start();
    let rest = t.strip_prefix('#')?.trim_start();
    let rest = rest
        .strip_prefix("include_next")
        .or_else(|| rest.strip_prefix("include"))
        .or_else(|| rest.strip_prefix("import"))?;
    let path = rest.trim_start();
    let close = match path.chars().next()? {
        '"' => '"',
        '<' => '>',
        _ => return None,
    };
    let start = line.len() - path.len();
    let end = path[1..].find(close)? + 2;
    Some(start..start + end)
}

/// The host column (UTF-16 units) of byte `offset`.
pub fn pos_at(text: &Rope, offset: usize) -> Pos {
    let offset = offset.min(text.len());
    let row = text.offset_to_point(offset).row;
    let start = text.line_start_offset(row);
    Pos::new(row as u32, text.slice(start..offset).to_string().encode_utf16().count() as u32)
}

/// The byte offset of a host position; a position past the end of its line or of the text is clamped.
pub fn offset_of(text: &Rope, pos: Pos) -> usize {
    let row = (pos.line as usize).min(text.lines_len().saturating_sub(1));
    let start = text.line_start_offset(row);
    let line = text.slice(start..text.line_end_offset(row)).to_string();
    start + utf16_to_byte(&line, pos.col)
}

/// The byte index in `line` of UTF-16 column `col`, rounded up to a character boundary.
pub fn utf16_to_byte(line: &str, col: u32) -> usize {
    let (mut units, mut byte) = (0, 0);
    for c in line.chars() {
        if units >= col {
            break;
        }
        units += c.len_utf16() as u32;
        byte += c.len_utf8();
    }
    byte
}

pub fn char_pos(text: &Rope, pos: Pos) -> lsp_types::Position {
    text.offset_to_position(offset_of(text, pos))
}

fn char_range(text: &Rope, range: ide_core::Range) -> lsp_types::Range {
    lsp_types::Range::new(char_pos(text, range.start), char_pos(text, range.end))
}

/// `file:` URI of an absolute path; the editor's definition API wants one.
pub fn uri_of(path: &Path) -> Option<lsp_types::Uri> {
    ide_lsp::path_to_uri_string(path).parse().ok()
}

/// The path of a `file:` URI, with its drive or share on Windows; another URI stands for itself (a virtual document).
pub fn path_of(uri: &lsp_types::Uri) -> PathBuf {
    let path = ide_lsp::uri_target(uri.as_str()).0;
    // `file:///C:/x` of a Windows host, seen from here.
    let drive = path.to_str().and_then(|p| p.strip_prefix('/')).map(Path::new);
    match drive.filter(|p| !cfg!(windows) && ide_core::host_path::is_windows(p)) {
        Some(p) => p.to_path_buf(),
        None => path,
    }
}

/// Where `range` ends up after the text `start..old_end` was replaced by `start..new_end`.
pub fn shift(range: Range<usize>, start: usize, old_end: usize, new_end: usize) -> Range<usize> {
    let map = |p: usize| match p {
        p if p <= start => p,
        p if p >= old_end => p - old_end + new_end,
        _ => start,
    };
    map(range.start)..map(range.end)
}

/// A diagnostic as the editor shows it: byte range in the current text.
#[derive(Clone, Debug, PartialEq)]
pub struct Diag {
    pub range: Range<usize>,
    pub severity: Severity,
    pub message: String,
    /// Shown at the Typo level (the spelling producer), as the web's `cm-lsp-typo`.
    pub typo: bool,
    pub unnecessary: bool,
}

/// Whether the spelling producer reported it.
pub fn is_typo(d: &ide_core::Diagnostic) -> bool {
    d.server.as_deref().or(d.source.as_deref()) == Some("spelling")
}

/// Converts host diagnostics to byte ranges in `text`, widening empty ones so they can be seen.
pub fn diags_in(text: &Rope, items: &[ide_core::Diagnostic]) -> Vec<Diag> {
    let mut diags: Vec<Diag> = items
        .iter()
        .map(|d| {
            let start = offset_of(text, d.range.start);
            let mut end = offset_of(text, d.range.end).max(start);
            if end == start && start < text.len() {
                end = text.char_at(start).map_or(start, |c| start + c.len_utf8());
            }
            Diag {
                range: start..end,
                severity: d.severity,
                message: d.message.clone(),
                typo: is_typo(d),
                unnecessary: d.unnecessary,
            }
        })
        .collect();
    diags.sort_by_key(|d| d.range.start);
    diags
}

struct Extra {
    index: usize,
    start: usize,
    snippet: Snippet,
    edits: Vec<ide_core::TextEdit>,
    /// Those behind the item: how far their start and end are from its own end.
    behind: Vec<(Range<usize>, String)>,
    /// The resolve of the item answered: `edits` are final.
    resolved: bool,
}

/// What an accepted completion brings along besides its text.
pub struct Taken {
    pub edits: Vec<ide_core::TextEdit>,
    /// Edits behind the item, by their distance from its end.
    pub behind: Vec<(Range<usize>, String)>,
    pub snippet: Snippet,
    /// The listed item, accepted before its resolve answered: its edits may still come
    /// ([`Provider::resolve_accepted`]).
    pub unresolved: Option<usize>,
}

/// Edits an accepted completion brings along (imports); the editor applies only the main one.
#[derive(Default)]
pub struct Extras(RefCell<Vec<Extra>>);

impl Extras {
    pub fn take(&self, start: usize, text: &str, index: Option<usize>) -> Option<Taken> {
        let mut all = self.0.borrow_mut();
        let i = all
            .iter()
            .position(|e| e.start == start && e.snippet.text == text && index.is_none_or(|n| e.index == n))?;
        let e = all.swap_remove(i);
        let unresolved = (!e.resolved).then_some(e.index);
        Some(Taken { edits: e.edits, behind: e.behind, snippet: e.snippet, unresolved })
    }

    /// A snippet about to replace text at `start` that no completion item carries (Tab on an abbreviation).
    pub fn expect(&self, start: usize, snippet: Snippet) {
        let (edits, behind) = (Vec::new(), Vec::new());
        self.0.borrow_mut().push(Extra { index: usize::MAX, start, snippet, edits, behind, resolved: true });
    }

    /// The edits a resolve brought for item number `index` of the list (a late import).
    fn resolved(&self, index: usize, edits: Vec<ide_core::TextEdit>) {
        if let Some(e) = self.0.borrow_mut().iter_mut().find(|e| e.index == index) {
            e.edits = edits;
            e.resolved = true;
        }
    }
}

/// The last request of one kind; a newer one cancels it on the host.
#[derive(Default, Clone)]
pub struct Slot(Rc<Cell<Option<RequestId>>>);

struct Guard {
    host: Arc<Host>,
    slot: Rc<Cell<Option<RequestId>>>,
    id: RequestId,
}

impl Slot {
    fn cancel(&self, host: &Arc<Host>) {
        if let Some(id) = self.0.take() {
            host.cancel_request(id);
        }
    }

    fn begin(&self, host: &Arc<Host>) -> Guard {
        let id = RequestId::next();
        if let Some(previous) = self.0.replace(Some(id)) {
            host.cancel_request(previous);
        }
        Guard { host: host.clone(), slot: self.0.clone(), id }
    }
}

impl Guard {
    fn finish(&self) {
        if self.slot.get() == Some(self.id) {
            self.slot.set(None);
        }
    }
}

impl Drop for Guard {
    /// A request dropped before it finished (the editor moved on) is cancelled on the host.
    fn drop(&mut self) {
        if self.slot.get() == Some(self.id) {
            self.slot.set(None);
            self.host.cancel_request(self.id);
        }
    }
}

pub struct Provider {
    view: WeakEntity<DocView>,
    doc: DocId,
    backend: Backend,
    intel: Entity<Intel>,
    debugger: Entity<crate::debug::Debugger>,
    pub extras: Rc<Extras>,
    completion: Slot,
    /// What the language server still owes a list that shows the plugins' items so far.
    remainder: Rc<RefCell<Remainder>>,
    hover: Slot,
    /// What plugins add to the pointer's documentation once it is on screen.
    appending: Slot,
    /// F1 asks on its own slot: a pointer resting on another word must not cancel it.
    pub help: Slot,
    definition: Slot,
    pub action: Slot,
    /// Formatting as the user types `;` or `}`: its own slot, so a newer keystroke is the only thing that replaces it.
    pub typing: Slot,
    definitions: Rc<RefCell<Vec<Location>>>,
    /// What to say about `definitions` the server did not find.
    note: Rc<Cell<Option<&'static str>>>,
    listed: Rc<RefCell<Listed>>,
    shown: Cell<bool>,
    resolving: Slot,
    applying: Slot,
    /// Insert Live Template (cmd-J): the next list holds the templates only.
    pub templates_only: Cell<bool>,
    /// Generate / Refactor menu items: the next code action list holds those actions only.
    pub only: Cell<Option<crate::hints::Only>>,
    /// What the list being filled was limited to, for the providers asked after the first one.
    pub limited: Cell<Option<crate::hints::Only>>,
    /// Why the server refused what the limited list was for (a disabled action's reason).
    pub refusal: std::cell::RefCell<Option<String>>,
    /// The outdated dependencies of a `Cargo.toml`, for its quick fixes.
    pub outdated: RefCell<crate::manifest::Checked>,
    /// The document is a `Cargo.toml`: completion asks crates.io first.
    pub cargo_manifest: Cell<bool>,
    /// The document is a `pom.xml` that can be edited: `<` opens the completion list.
    pub pom: Cell<bool>,
    /// The document is Rust source that can be edited: Generate and Alt+Enter offer derives.
    pub rust: Cell<bool>,
    /// A Python document: pytest fixtures are asked for besides the server.
    python: bool,
    /// The C / C++ rows the IDE adds to the code action list.
    pub cpp: RefCell<crate::cppcode::Shared>,
}

/// An answer on its way, or arrived, for the text and caret it was asked at.
#[derive(Default)]
enum Remainder {
    #[default]
    None,
    Waiting(#[allow(dead_code)] Task<()>),
    Arrived(Rope, usize, ide_lsp::types::CompletionList),
}

/// The last completion answer: what a resolve needs to turn an item back into the host's.
#[derive(Default)]
struct Listed {
    text: Option<Rope>,
    offset: usize,
    items: Vec<CompletionItem>,
}

impl Provider {
    /// Cancels the request of the code action slot, which a refactoring card is waiting for.
    pub fn cancel_action(&self) {
        self.action.cancel(&self.backend.host);
    }

    /// The tab the provider answers for.
    pub fn view(&self) -> WeakEntity<DocView> {
        self.view.clone()
    }

    pub fn doc(&self) -> DocId {
        self.doc
    }

    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    /// The language the document is edited as, while its tab is open.
    pub fn language(&self, cx: &App) -> Option<ide_core::LanguageId> {
        self.view.upgrade().map(|v| ide_core::LanguageId::new(&v.read(cx).language))
    }

    /// Whether the document is C, C++ or Objective-C.
    pub fn is_c_family(&self, cx: &App) -> bool {
        self.view.upgrade().is_some_and(|v| is_c_family(&v.read(cx).path))
    }

    /// Whether inactive preprocessor branches are greyed out (`editor.dimInactiveCode`).
    pub fn dims_inactive(&self) -> bool {
        ide_host::ops::project::settings_get(&self.backend.host, &self.backend.window).editor.dim_inactive_code
    }

    /// The end of the range Tab replaces for the listed item `item`, when the server gave one (`replaceRangeTab`).
    pub fn tab_end(&self, item: &lsp_types::CompletionItem, caret: usize) -> Option<usize> {
        let listed = self.listed.borrow();
        let host = listed.items.get(item.data.as_ref()?.as_u64()? as usize)?;
        let end = offset_of(listed.text.as_ref()?, host.replace_range_tab?.end);
        Some(if end < listed.offset { end } else { end + caret.saturating_sub(listed.offset) })
    }

    /// Code Completion > Insert parentheses automatically.
    fn parens(&self) -> bool {
        let host = &self.backend.host;
        let read = |s: &ide_core::settings::Settings| s.editor.completion.insert_parentheses;
        match host.project(&self.backend.window) {
            Ok(project) => project.settings.read_effective(read),
            Err(_) => host.global_settings.read_effective(read),
        }
    }

    /// Code Completion > Show the parameter info popup in N ms: the delay of the automatic popup, none when it is off.
    pub fn parameter_info_delay(&self) -> Option<std::time::Duration> {
        let host = &self.backend.host;
        let read = |s: &ide_core::settings::Settings| {
            let c = &s.editor.completion;
            c.parameter_info.then_some(c.parameter_info_delay)
        };
        let ms = match host.project(&self.backend.window) {
            Ok(project) => project.settings.read_effective(read),
            Err(_) => host.global_settings.read_effective(read),
        };
        ms.map(|ms| std::time::Duration::from_millis(ms.into()))
    }

    /// An item whose server inserts it (kotlin-lsp: empty text and a command): runs the command, whose edit
    /// comes back as `workspace/applyEdit` and reaches the editor through DocSync. True when it is a call with arguments.
    pub fn accepted(&self, data: Option<usize>, cx: &mut App) -> bool {
        let item = {
            let listed = self.listed.borrow();
            let item = data.and_then(|n| listed.items.get(n)).cloned();
            item.zip(listed.text.as_ref().map(Rope::len))
        };
        let Some((item, len)) = item else { return false };
        let Some(command) = item.command.clone().filter(|_| server_inserts(&item)) else { return false };
        self.ask(&self.applying, len, cx, move |host, w, _, doc| async move {
            ide_host::ops::lsp::lsp_execute_command(&host, &w, doc, command).await
        })
        .detach();
        takes_arguments(&item)
    }

    /// The edits of listed item `index` (vtsls' auto-import), accepted before its resolve answered; `None` when the
    /// server has nothing to resolve. Asked once the host holds the text, with whatever was typed after the item.
    pub fn resolve_accepted(&self, index: usize, cx: &mut App) -> Option<Task<Result<Vec<ide_core::TextEdit>>>> {
        let item = self.listed.borrow().items.get(index).filter(|i| i.data.is_some()).cloned()?;
        Some(self.ask_at(&self.resolving, None, cx, move |host, w, _, doc| async move {
            ide_host::ops::lsp::lsp_resolve_completion(&host, &w, doc, item).await.map(|i| i.additional_edits)
        }))
    }

    /// Drops the last completion list (server data, a text snapshot) once its menu has been shown and is gone.
    pub fn menu_is_open(&self, open: bool) {
        if open {
            self.shown.set(true);
        } else if self.shown.replace(false) {
            self.templates_only.set(false);
            self.remainder.take();
            *self.listed.borrow_mut() = Listed::default();
            self.extras.0.borrow_mut().clear();
        }
    }

    /// `python`: the document is Python (its language never changes once open).
    pub fn new(
        view: WeakEntity<DocView>,
        doc: DocId,
        python: bool,
        backend: Backend,
        intel: Entity<Intel>,
        debugger: Entity<crate::debug::Debugger>,
    ) -> Rc<Self> {
        Rc::new(Self {
            view,
            doc,
            backend,
            intel,
            debugger,
            extras: Rc::default(),
            completion: Slot::default(),
            remainder: Rc::default(),
            hover: Slot::default(),
            appending: Slot::default(),
            help: Slot::default(),
            definition: Slot::default(),
            action: Slot::default(),
            typing: Slot::default(),
            definitions: Rc::default(),
            note: Rc::default(),
            listed: Rc::default(),
            shown: Cell::new(false),
            resolving: Slot::default(),
            applying: Slot::default(),
            templates_only: Cell::new(false),
            only: Cell::new(None),
            limited: Cell::new(None),
            refusal: Default::default(),
            outdated: RefCell::default(),
            cargo_manifest: Cell::new(false),
            pom: Cell::new(false),
            rust: Cell::new(false),
            python,
            cpp: RefCell::default(),
        })
    }

    pub fn intel(&self) -> &Entity<Intel> {
        &self.intel
    }

    /// Hands the providers to the editor. Cmd-click and F12 end in `show_document`.
    pub fn install(self: &Rc<Self>, state: &mut gpui_kit::component::input::EditorState) {
        let lsp = state.lsp_mut();
        lsp.completion_provider = Some(self.clone());
        lsp.hover_provider = Some(self.clone());
        lsp.definition_provider = Some(self.clone());
        let me = self.clone();
        lsp.show_document = Some(Rc::new(move |params, window, cx| {
            use crate::doclinks::Target;
            match crate::doclinks::followed(params.uri.as_str()) {
                Some(Target::Url(url)) => {
                    gpui_kit::component::open_link(&url, window, cx);
                    return true;
                }
                Some(Target::Missing(name)) => {
                    let text = crate::locale::message("Cannot find file '{file}'", "file", &name);
                    me.view.update(cx, |v, cx| v.say(crate::prompt::Level::Error, text, cx)).ok();
                    return true;
                }
                _ => {}
            }
            let several: Vec<Location> = me.definitions.borrow().clone();
            let at = params.selection.map(|r| Pos::new(r.start.line, r.start.character));
            // A link to a file without a place in it leaves the caret of an open editor alone.
            let at = at.filter(|at| !several.is_empty() || *at != Pos::new(0, 0));
            // A library target is no file: its URI travels as the path and opens as a virtual document.
            let (target, at) = match several.as_slice() {
                [one] if one.uri.is_some() => (one.path.to_path_buf(), Some(one.range.start)),
                _ => (path_of(&params.uri), at),
            };
            let items: Vec<(String, PathBuf, Pos)> = several
                .iter()
                .map(|l| {
                    let label = match l.path.is_dir() {
                        true => l.path.display().to_string(),
                        false => format!("{}:{}", l.path.display(), l.range.start.line + 1),
                    };
                    (label, l.path.to_path_buf(), l.range.start)
                })
                .collect();
            let note = me.note.get();
            me.intel.update(cx, |intel, cx| match (items.len() > 1, at) {
                (true, _) => intel.pick(note.unwrap_or("Definitions"), items, cx),
                (false, at) => intel.open(target, at, cx),
            });
            if let Some(note) = note.filter(|_| several.len() == 1) {
                let text = crate::locale::text(note).to_string();
                me.view.update(cx, |v, cx| v.say(crate::prompt::Level::Info, text, cx)).ok();
            }
            true
        }));
    }

    /// Waits until the host holds exactly the text the request was made on.
    /// Waits until the host holds the text of `len` bytes; `None`: whatever text the editor has by then.
    async fn synced(view: &WeakEntity<DocView>, len: Option<usize>, cx: &mut AsyncApp) -> bool {
        for _ in 0..200 {
            match view.read_with(cx, |v, _| v.sync_state(len.unwrap_or_else(|| v.sync_len()))) {
                Ok(Some(true)) => return true,
                Ok(Some(false)) => cx.background_executor().timer(Duration::from_millis(10)).await,
                _ => return false,
            }
        }
        false
    }

    /// Runs a host call on the text of `len` bytes once the host has it.
    /// Shows `items` as the diagnostics `source` reports for `path`, as if the host had raised them.
    pub fn publish(&self, path: PathBuf, source: &str, items: Vec<ide_core::Diagnostic>, cx: &mut App) {
        let source = source.to_owned();
        self.backend
            .events
            .update(cx, |_, cx| cx.emit(BackendEvent::Ide(IdeEvent::Diagnostics { path: path.into(), source, items })));
    }

    pub fn ask<T, F>(
        &self,
        slot: &Slot,
        len: usize,
        cx: &mut App,
        call: impl FnOnce(Arc<Host>, Arc<str>, RequestId, DocId) -> F + Send + 'static,
    ) -> Task<Result<T>>
    where
        T: Send + 'static,
        F: Future<Output = ide_core::IdeResult<T>> + Send + 'static,
    {
        self.ask_at(slot, Some(len), cx, call)
    }

    fn ask_at<T, F>(
        &self,
        slot: &Slot,
        len: Option<usize>,
        cx: &mut App,
        call: impl FnOnce(Arc<Host>, Arc<str>, RequestId, DocId) -> F + Send + 'static,
    ) -> Task<Result<T>>
    where
        T: Send + 'static,
        F: Future<Output = ide_core::IdeResult<T>> + Send + 'static,
    {
        let (view, backend, doc) = (self.view.clone(), self.backend.clone(), self.doc);
        let guard = slot.begin(&backend.host);
        cx.spawn(async move |cx| {
            if !Self::synced(&view, len, cx).await {
                return Err(ide_core::IdeError::cancelled().into());
            }
            let id = guard.id;
            let task = cx.update(|cx| backend.call_trusted(cx, move |host, w| call(host, w, id, doc)));
            let result = task.await;
            guard.finish();
            Ok(result?)
        })
    }
}

/// What the place `offset` adds to `language` for the live templates.
pub fn template_context(language: &str, text: &Rope, offset: usize) -> Option<&'static str> {
    let request = language == "http" && crate::httpedit::starts_request(&text.to_string(), offset);
    request.then_some(crate::httpedit::REQUEST)
}

/// `Site::go_return` at `offset`, when a Go postfix key is typed there.
pub fn go_return(backend: &Backend, language: &str, text: &Rope, offset: usize, cx: &App) -> Task<Option<String>> {
    if language != "go" || crate::templates::postfix_target(&text_before(text, offset), language).is_none() {
        return Task::ready(None);
    }
    let text = text.to_string();
    let task = backend.call(cx, move |host, _| async move { Ok(host.syntax().go_error_return(&text, offset)) });
    cx.spawn(async move |_| task.await.ok().flatten())
}

/// What the templates add to the list at `offset`: live templates by the word before it, postfix templates after a dot.
fn template_rows(
    view: &WeakEntity<DocView>,
    config: &Path,
    text: &Rope,
    offset: usize,
    only_templates: bool,
    go_return: Option<&str>,
    cx: &mut AsyncApp,
) -> Vec<crate::templates::Row> {
    use crate::templates as t;
    let Ok((language, path, unit, in_code)) = view.read_with(cx, |v, cx| {
        (v.language.clone(), v.path.to_string_lossy().into_owned(), v.indent.unit(), in_code(v.state.read(cx), offset))
    }) else {
        return Vec::new();
    };
    let user = t::User::load(config);
    let before = text_before(text, offset);
    let context = template_context(&language, text, offset);
    let site = t::Site { before: &before, language: &language, path: &path, in_code, context, unit: &unit, go_return };
    let after_dot = t::word_before(before.rsplit('\n').next().unwrap_or(""))
        .map_or(before.ends_with('.'), |w| before[..before.len() - w.len()].ends_with('.'));
    // After a dot, Insert Live Template lists the postfix templates that fit the expression.
    let postfix = if after_dot { t::postfix_rows(&site, &user, only_templates) } else { Vec::new() };
    if postfix.is_empty() && (only_templates || (!after_dot && user.live.show_in_completion)) {
        t::live_rows(&site, &user, false)
    } else {
        postfix
    }
}

/// Where the identifier that continues behind `offset` ends.
pub fn identifier_end(text: &Rope, offset: usize) -> usize {
    offset
        + text
            .chars_at(offset)
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
            .map(char::len_utf8)
            .sum::<usize>()
}

fn word_start(text: &Rope, offset: usize) -> usize {
    let len: usize =
        text.chars_at(offset).reversed().take_while(|c| c.is_alphanumeric() || *c == '_').map(char::len_utf8).sum();
    offset - len
}

/// Namesakes can carry different imports in their resolve data, even with identical labels and insertions.
fn without_duplicates(items: &mut Vec<CompletionItem>) {
    let mut seen = std::collections::HashSet::new();
    items.retain(|i| {
        let key =
            (i.server, &i.label, &i.label_detail, &i.label_description, &i.detail, i.kind, &i.insert_text, &i.data);
        seen.insert(format!("{key:?}{:?}", i.additional_edits))
    });
}

/// What the web filters on: a `filterText` that is not the label plus an insertion tail (`String(${0})`).
fn filter_label<'a>(label: &'a str, filter: Option<&'a str>) -> &'a str {
    match filter {
        Some(f)
            if f != label
                && !(f.starts_with(label)
                    && f[label.len()..].starts_with(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')) =>
        {
            f
        }
        _ => label,
    }
}

/// The rank a server gives an item: its `sortText` up to the item's own name. basedpyright writes
/// `12.9999.print`, clangd a score and the name; both leave equal ranks to the name. A `sortText` without the name
/// (rust-analyzer, JDT LS) is the server's whole ranking.
fn server_rank(i: &CompletionItem) -> &str {
    let Some(sort) = i.sort_text.as_deref() else { return "" };
    let bare = i.label.trim_end_matches(['=', '(', ':']);
    let at = [i.label.as_str(), bare].into_iter().filter(|n| !n.is_empty()).filter_map(|n| sort.find(n));
    &sort[..at.filter(|at| *at > 0).min().unwrap_or(sort.len())]
}

/// Values first, then callables, then types: a plain name is what a call is usually written from.
fn kind_rank(kind: Option<ide_lsp::types::CompletionKind>) -> u8 {
    use ide_lsp::types::CompletionKind::*;
    match kind {
        Some(Variable | Field | Property | Constant | Text) => 0,
        Some(Class | Interface | Struct | TypeParameter | Enum) => 2,
        Some(Keyword | Snippet) => 3,
        _ => 1,
    }
}

/// The items each matches its own typed text, best first: match score plus boost (preselect 99, deprecated -20, a
/// template's own), then the server's own rank, the nearest declaration, and values before callables.
fn rank(items: Vec<(i32, String, CompletionItem)>) -> Vec<CompletionItem> {
    let mut hits: Vec<(i32, CompletionItem)> = items
        .into_iter()
        .filter_map(|(extra, typed, i)| {
            let m = crate::fuzzy::fuzzy(&typed, filter_label(&i.label, i.filter_text.as_deref()))?;
            let boost = if i.preselect {
                99
            } else if i.deprecated {
                -20
            } else {
                0
            };
            Some((m.score + boost + extra, i))
        })
        .collect();
    let key = |i: &CompletionItem| i.sort_text.clone().unwrap_or_else(|| i.label.clone()).to_lowercase();
    hits.sort_by_cached_key(|(score, i)| {
        let distance = i.distance.unwrap_or(u32::MAX);
        (std::cmp::Reverse(*score), server_rank(i).to_lowercase(), distance, kind_rank(i.kind), key(i))
    });
    hits.into_iter().map(|(_, i)| i).collect()
}

/// Whether the word before `offset` finds one of `items`.
fn any_matches(items: &[CompletionItem], text: &Rope, offset: usize) -> bool {
    let typed = text.slice(word_start(text, offset)..offset).to_string();
    items.iter().any(|i| crate::fuzzy::fuzzy(&typed, filter_label(&i.label, i.filter_text.as_deref())).is_some())
}

/// A template row as a snippet item that replaces `from` bytes before the caret.
fn template_item(row: &crate::templates::Row, text: &Rope, offset: usize) -> CompletionItem {
    let range = ide_core::Range { start: pos_at(text, offset - row.from), end: pos_at(text, offset) };
    CompletionItem {
        label: row.label.clone(),
        label_detail: None,
        label_description: Some(row.description.clone()).filter(|d| !d.is_empty()),
        detail: None,
        kind: Some(ide_lsp::types::CompletionKind::Snippet),
        documentation: None,
        sort_text: None,
        filter_text: None,
        preselect: false,
        deprecated: false,
        insert_text: row.snippet.clone(),
        is_snippet: true,
        replace_range: Some(range),
        replace_range_tab: None,
        additional_edits: Vec::new(),
        commit_characters: Vec::new(),
        data: None,
        command: None,
        server: ide_core::ServerId(0),
        distance: None,
    }
}

/// A Docker Compose reference replacing `range` (bytes) of `text`.
fn compose_item(item: &crate::compose::Item, text: &Rope, range: Range<usize>) -> CompletionItem {
    CompletionItem {
        insert_text: item.insert.clone(),
        kind: Some(ide_lsp::types::CompletionKind::Reference),
        replace_range: Some(ide_core::Range { start: pos_at(text, range.start), end: pos_at(text, range.end) }),
        ..named_item(&item.label, item.detail, text, range.end)
    }
}

/// A method that starts a request, or a name of the script API.
fn http_item(item: &crate::httpedit::Item, text: &Rope, range: Range<usize>) -> CompletionItem {
    use ide_lsp::types::CompletionKind as K;
    CompletionItem {
        insert_text: item.insert.clone(),
        is_snippet: true,
        label_detail: item.params.clone(),
        kind: Some(match &item.params {
            _ if item.keyword => K::Keyword,
            Some(_) => K::Method,
            None => K::Property,
        }),
        replace_range: Some(ide_core::Range { start: pos_at(text, range.start), end: pos_at(text, range.end) }),
        ..named_item(item.label, "", text, range.end)
    }
}

/// A Sass member of another file, replacing the text from byte `from` to the caret.
fn sass_item(item: &crate::sassmembers::Item, text: &Rope, from: usize, offset: usize) -> CompletionItem {
    CompletionItem {
        label_detail: item.detail.clone(),
        kind: Some(match item.kind {
            ide_workspace::sass_members::SassMemberKind::Variable => ide_lsp::types::CompletionKind::Variable,
            _ => ide_lsp::types::CompletionKind::Function,
        }),
        insert_text: item.snippet.clone(),
        is_snippet: true,
        replace_range: Some(ide_core::Range { start: pos_at(text, from), end: pos_at(text, offset) }),
        ..named_item(&item.label, &item.value, text, offset)
    }
}

/// A row of the expressions of a GitHub workflow.
fn expression_item(item: crate::workflowexpr::Item, text: &Rope, range: Range<usize>) -> CompletionItem {
    use crate::workflowexpr::Item;
    use ide_lsp::types::CompletionKind;
    let (name, kind, parameters) = match item {
        Item::Context(name) => (name, CompletionKind::Variable, None),
        Item::Property(name) => (name, CompletionKind::Property, None),
        Item::Function(name, parameters) => (name.to_owned(), CompletionKind::Function, Some(parameters)),
    };
    CompletionItem {
        kind: Some(kind),
        label_detail: parameters.map(|p| format!("({p})")),
        replace_range: Some(ide_core::Range { start: pos_at(text, range.start), end: pos_at(text, range.end) }),
        ..named_item(&name, "", text, range.end)
    }
}

pub(crate) fn line_before(text: &Rope, offset: usize) -> String {
    text.slice(text.line_start_offset(text.offset_to_point(offset).row)..offset).to_string()
}

/// A plain name that replaces the word before the caret, with `description` (its file) beside it.
fn named_item(name: &str, description: &str, text: &Rope, offset: usize) -> CompletionItem {
    let range = ide_core::Range { start: pos_at(text, word_start(text, offset)), end: pos_at(text, offset) };
    CompletionItem {
        label: name.to_owned(),
        label_detail: None,
        label_description: Some(description.to_owned()).filter(|d| !d.is_empty()),
        detail: None,
        kind: Some(ide_lsp::types::CompletionKind::Variable),
        documentation: None,
        sort_text: None,
        filter_text: None,
        preselect: false,
        deprecated: false,
        insert_text: name.to_owned(),
        is_snippet: false,
        replace_range: Some(range),
        replace_range_tab: None,
        additional_edits: Vec::new(),
        commit_characters: Vec::new(),
        data: None,
        command: None,
        server: ide_core::ServerId(0),
        distance: None,
    }
}

/// Whether the caret at `offset` is outside strings and comments, as the web's `inCommentOrString` tells: the byte
/// after the caret is not inside one, nor the byte before unless that is the closing quote of a string.
pub fn in_code(state: &gpui_kit::component::input::EditorState, offset: usize) -> bool {
    // The request may be older than the text: a held backspace shortens it before the answer is built.
    if offset > state.text().len() {
        return true;
    }
    let Some(prev) = state.text().chars_at(offset).reversed().next() else { return true };
    let before = state.in_string_or_comment(offset - prev.len_utf8());
    !(before && (state.in_string_or_comment(offset) || !matches!(prev, '"' | '\'' | '`')))
}

/// The text of up to 300 lines before `offset`: what the templates read (class and function names are scanned back from it).
pub fn text_before(text: &Rope, offset: usize) -> String {
    let from = text.line_start_offset(text.offset_to_point(offset).row.saturating_sub(300));
    text.slice(from..offset).to_string()
}

/// Bold letters of the label the typed text matched, as the web marks them.
pub fn highlight(typed: &str, item: &lsp_types::CompletionItem) -> Vec<Range<usize>> {
    let name = filter_label(&item.label, item.filter_text.as_deref());
    if name != item.label {
        return Vec::new();
    }
    let word = typed.rsplit(|c: char| !(c.is_alphanumeric() || c == '_')).next().unwrap_or(typed);
    let Some(m) = crate::fuzzy::fuzzy(word, name) else { return Vec::new() };
    let at: Vec<usize> = name.char_indices().map(|(i, _)| i).chain([name.len()]).collect();
    m.ranges.into_iter().map(|r| at[r.start]..at[r.end]).collect()
}

/// The icon name of a completion kind: the web's `KIND_TO_SYMBOL` and `SYMBOL_ICONS`. Keywords have none; an operator
/// (kotlin-lsp `rangeTo`) is drawn as a function where the web has no icon for it.
fn kind_icon_name(kind: lsp_types::CompletionItemKind) -> &'static str {
    use lsp_types::CompletionItemKind as K;
    match kind {
        K::METHOD => "symbol-method",
        K::FUNCTION | K::OPERATOR => "symbol-function",
        K::CONSTRUCTOR => "symbol-constructor",
        K::FIELD | K::EVENT => "symbol-field",
        K::PROPERTY => "symbol-property",
        K::VARIABLE | K::REFERENCE => "symbol-variable",
        K::CLASS => "symbol-class",
        K::STRUCT => "symbol-struct",
        K::INTERFACE => "symbol-interface",
        K::MODULE => "symbol-module",
        K::ENUM | K::ENUM_MEMBER => "symbol-enum",
        K::CONSTANT | K::VALUE | K::UNIT | K::COLOR => "symbol-constant",
        K::SNIPPET => "symbol-snippet",
        K::TYPE_PARAMETER => "symbol-type",
        K::FOLDER => "symbol-package",
        K::FILE => "folder",
        K::TEXT => "symbol-variable",
        _ => "",
    }
}

/// The expui symbol icon of a completion kind.
pub fn kind_icon(kind: lsp_types::CompletionItemKind, cx: &App) -> AnyElement {
    crate::icons::icon(kind_icon_name(kind), px(16.), cx)
}

const CALLABLE: [ide_lsp::types::CompletionKind; 3] = [
    ide_lsp::types::CompletionKind::Function,
    ide_lsp::types::CompletionKind::Method,
    ide_lsp::types::CompletionKind::Constructor,
];

/// Whether `()` follows the name of a call completion, and if so whether the caret goes inside: no for a
/// signature without parameters. None when the name is followed by `(` or a word, or names an import.
fn call_parens(item: &CompletionItem, text: &Rope, range: &Range<usize>) -> Option<bool> {
    if item.is_snippet || item.insert_text.is_empty() || !item.kind.is_some_and(|k| CALLABLE.contains(&k)) {
        return None;
    }
    if item.insert_text.contains(['(', '<', '[', '{']) {
        return None;
    }
    let row = text.offset_to_point(range.start).row;
    let (line_start, line_end) = (text.line_start_offset(row), text.line_end_offset(row));
    let next = text.slice(range.end.min(line_end)..line_end).to_string().chars().next();
    if next.is_some_and(|c| c.is_alphanumeric() || matches!(c, '(' | '_' | '$' | '\'' | '"' | '`')) {
        return None;
    }
    let before = text.slice(line_start..range.start).to_string();
    let head = before.trim_start();
    let import = ["import", "from", "use", "pub use", "export {", "#include", "require"]
        .iter()
        .any(|k| head.strip_prefix(k).is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')));
    if import {
        return None;
    }
    let sig = item.label_detail.as_deref().or(item.detail.as_deref()).unwrap_or("").trim_start();
    let sig = sig.strip_prefix("fn").map_or(sig, str::trim_start);
    let empty = sig.strip_prefix('(').is_some_and(|rest| rest.trim_start().starts_with(')'));
    Some(!empty)
}

/// A call whose signature lists parameters: the caret goes inside the `()` the server inserts.
fn takes_arguments(item: &CompletionItem) -> bool {
    let sig = item.label_detail.as_deref().or(item.detail.as_deref()).unwrap_or("").trim_start();
    sig.strip_prefix('(').is_some_and(|rest| rest.trim_start().chars().next().is_some_and(|c| c != ')'))
}

/// kotlin-lsp sends no text: the item's command makes the server insert it, after the typed prefix.
fn server_inserts(item: &CompletionItem) -> bool {
    item.insert_text.is_empty() && item.command.as_ref().is_some_and(|c| !c.command.starts_with("editor."))
}

/// What accepting `item` replaces and inserts, with the tab stops of the inserted text.
fn insertion(item: &CompletionItem, text: &Rope, offset: usize, parens: bool) -> (Range<usize>, Snippet) {
    let range = if server_inserts(item) {
        offset..offset
    } else {
        item.replace_range
            .map_or(word_start(text, offset)..offset, |r| offset_of(text, r.start)..offset_of(text, r.end))
    };
    let snippet = if item.is_snippet {
        let mut s = snippet::parse(&item.insert_text);
        let bare_call = item.kind.is_some_and(|k| CALLABLE.contains(&k))
            && item.insert_text.ends_with("()")
            && !item.insert_text.contains('$');
        if parens && bare_call && s.stops.is_empty() {
            let at = s.text.len() - 1;
            s.stops = vec![vec![at..at], vec![at + 1..at + 1]];
        }
        s
    } else {
        let mut text_in = item.insert_text.clone();
        let mut stops = Vec::new();
        if let Some(inside) = call_parens(item, text, &range).filter(|_| parens) {
            text_in.push_str("()");
            if inside {
                let at = text_in.len() - 1;
                stops = vec![vec![at..at], vec![at + 1..at + 1]];
            }
        }
        Snippet { text: text_in, stops }
    };
    (range, snippet)
}

/// `snippet` with the `}` of the replacement field it completes; the caret ends up behind it.
fn with_brace(mut snippet: Snippet) -> Snippet {
    let end = snippet.text.len();
    snippet.text.push('}');
    if let Some(last) = snippet.stops.last_mut().filter(|last| last.iter().all(|r| *r == (end..end))) {
        last.clear();
        last.push(end + 1..end + 1);
    }
    snippet
}

/// A row the server sent without a kind still gets an icon: a function when its detail has a signature, else a variable.
fn fallback_kind(item: &CompletionItem) -> lsp_types::CompletionItemKind {
    let call = item.label_detail.as_deref().into_iter().chain(item.detail.as_deref()).any(|d| d.contains('('));
    if call { lsp_types::CompletionItemKind::FUNCTION } else { lsp_types::CompletionItemKind::VARIABLE }
}

fn lsp_item(
    item: &CompletionItem,
    text: &Rope,
    offset: usize,
    index: usize,
    parens: bool,
) -> lsp_types::CompletionItem {
    let (range, snippet) = insertion(item, text, offset, parens);
    let range = lsp_types::Range::new(text.offset_to_position(range.start), text.offset_to_position(range.end));
    let new_text = snippet.text;
    lsp_types::CompletionItem {
        label: item.label.clone(),
        label_details: Some(lsp_types::CompletionItemLabelDetails {
            detail: item.label_detail.clone(),
            description: item.label_description.clone().or_else(|| item.detail.clone()),
        }),
        detail: item.detail.clone(),
        filter_text: item.filter_text.clone(),
        sort_text: item.sort_text.clone(),
        kind: Some(item.kind.map_or_else(|| fallback_kind(item), completion_kind)),
        documentation: documentation(item),
        data: Some(index.into()),
        deprecated: item.deprecated.then_some(true),
        commit_characters: Some(item.commit_characters.clone()).filter(|c| !c.is_empty()),
        preselect: Some(item.preselect),
        text_edit: Some(lsp_types::CompletionTextEdit::Edit(lsp_types::TextEdit { range, new_text })),
        ..Default::default()
    }
}

fn documentation(item: &CompletionItem) -> Option<lsp_types::Documentation> {
    let doc = item.documentation.as_ref().filter(|d| !d.value.is_empty());
    let signature = item.detail.as_ref().filter(|d| !d.is_empty()).map(|d| format!("```\n{d}\n```"));
    let body = match (signature, doc) {
        (Some(s), Some(d)) => format!("{s}\n\n{}", d.value),
        (Some(s), None) => s,
        (None, Some(d)) => d.value.clone(),
        (None, None) => return None,
    };
    Some(lsp_types::Documentation::MarkupContent(lsp_types::MarkupContent {
        kind: lsp_types::MarkupKind::Markdown,
        value: body,
    }))
}

pub fn completion_kind(kind: ide_lsp::types::CompletionKind) -> lsp_types::CompletionItemKind {
    use ide_lsp::types::CompletionKind as K;
    use lsp_types::CompletionItemKind as L;
    match kind {
        K::Text => L::TEXT,
        K::Method => L::METHOD,
        K::Function => L::FUNCTION,
        K::Constructor => L::CONSTRUCTOR,
        K::Field => L::FIELD,
        K::Variable => L::VARIABLE,
        K::Class => L::CLASS,
        K::Interface => L::INTERFACE,
        K::Module => L::MODULE,
        K::Property => L::PROPERTY,
        K::Unit => L::UNIT,
        K::Value => L::VALUE,
        K::Enum => L::ENUM,
        K::Keyword => L::KEYWORD,
        K::Snippet => L::SNIPPET,
        K::Color => L::COLOR,
        K::File => L::FILE,
        K::Reference => L::REFERENCE,
        K::Folder => L::FOLDER,
        K::EnumMember => L::ENUM_MEMBER,
        K::Constant => L::CONSTANT,
        K::Struct => L::STRUCT,
        K::Event => L::EVENT,
        K::Operator => L::OPERATOR,
        K::TypeParameter => L::TYPE_PARAMETER,
    }
}

/// The Position of UTF-16 offset `at` in `text`.
fn utf16_pos(text: &str, at: u32) -> Pos {
    let (mut line, mut col, mut seen) = (0u32, 0u32, 0u32);
    for c in text.chars() {
        if seen >= at {
            break;
        }
        seen += c.len_utf16() as u32;
        if c == '\n' {
            (line, col) = (line + 1, 0);
        } else {
            col += c.len_utf16() as u32;
        }
    }
    Pos::new(line, col)
}

/// Repository suggestions for the coordinate part at the caret, in the order the host ranked them.
fn coordinate_items(
    text: &str,
    pom: bool,
    found: ide_build::maven::completion::PomCompletion,
) -> ide_lsp::types::CompletionList {
    use ide_build::maven::completion::PomCompletionKind as K;
    let range = ide_core::Range::new(utf16_pos(text, found.from), utf16_pos(text, found.to));
    let kind = match found.kind {
        K::GroupId => ide_lsp::types::CompletionKind::Module,
        K::ArtifactId => ide_lsp::types::CompletionKind::Unit,
        K::Version => ide_lsp::types::CompletionKind::Value,
    };
    let at = found.kind == K::ArtifactId;
    let at = at.then(|| crate::manifest::bytes(text, found.from)).filter(|_| pom);
    let siblings = |o: &ide_build::maven::completion::PomCompletionOption| {
        let edits = at.map(|at| crate::pomcomplete::siblings(text, at, o)).unwrap_or_default();
        let pos = |byte: usize| utf16_pos(text, crate::manifest::units(text, byte));
        let edit = |(r, new_text): (Range<usize>, String)| ide_core::TextEdit {
            range: ide_core::Range::new(pos(r.start), pos(r.end)),
            new_text,
        };
        edits.into_iter().map(edit).collect::<Vec<_>>()
    };
    let items = found
        .options
        .into_iter()
        .enumerate()
        .map(|(n, o)| CompletionItem {
            label: o.label.clone(),
            label_detail: None,
            // Of an artifact found without its group: the group, then the version.
            label_description: match (&o.detail, &o.version) {
                (Some(d), Some(v)) if pom && Some(d) == o.group_id.as_ref() => Some(format!("{d} {v}")),
                _ => o.detail.clone(),
            },
            additional_edits: siblings(&o),
            detail: o.detail,
            kind: Some(kind),
            documentation: None,
            sort_text: Some(format!("{n:05}")),
            filter_text: Some(o.label.clone()),
            preselect: n == 0,
            deprecated: false,
            insert_text: o.label,
            is_snippet: false,
            replace_range: Some(range),
            replace_range_tab: None,
            commit_characters: Vec::new(),
            command: None,
            data: None,
            server: ide_core::ServerId(0),
            distance: None,
        })
        .collect();
    ide_lsp::types::CompletionList { is_incomplete: true, items }
}

impl CompletionProvider for Provider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: lsp_types::CompletionContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<lsp_types::CompletionResponse>> {
        let (text, pos) = (text.clone(), pos_at(text, offset));
        let character = trigger
            .trigger_character
            .filter(|_| trigger.trigger_kind == lsp_types::CompletionTriggerKind::TRIGGER_CHARACTER)
            .and_then(|t| t.chars().last().map(String::from))
            .filter(|t| !t.chars().all(|c| c.is_alphanumeric() || c == '_'));
        let only_templates = self.templates_only.get();
        // In a Gradle script or version catalog, a `group:artifact:version` string completes from the repositories, as
        // does a coordinate element of a POM.
        let coordinates = self
            .view
            .upgrade()
            // Insert Live Template asks from inside the editor's own update, which a read of the view would panic in.
            .filter(|_| !only_templates)
            .and_then(|v| v.read(cx).path.file_name().map(|n| n.to_string_lossy().into_owned()))
            .filter(|n| self.pom.get() || ide_workspace::dependencies::gradle::is_gradle_file(n))
            .map(|_| text.to_string());
        let elements = self.view.upgrade().filter(|_| !only_templates && self.pom.get()).and_then(|v| {
            let unit = v.read(cx).indent.unit();
            crate::pomcomplete::elements(&text.to_string(), offset, &unit)
        });
        let manifest = self.cargo_manifest.get().then(|| crate::manifest::units(&text.to_string(), offset));
        // A package.json completes the versions of a dependency's requirement from the npm registry.
        let package_json = self.view.upgrade().filter(|_| !only_templates).and_then(|v| {
            let name = v.read(cx).path.file_name()?;
            (name == "package.json" || name == "Pipfile").then(|| (text.to_string(), name == "Pipfile"))
        });
        // In a Docker Compose file, references complete from the file's own declarations, ahead of the server's keys;
        // `.editorconfig` has the properties the IDE knows.
        let own_rows = self
            .view
            .upgrade()
            .filter(|_| !only_templates)
            .map(|v| v.read(cx).path.clone())
            .filter(|p| crate::compose::is_yaml(p) || crate::editorconfig::applies(p))
            .and_then(|p| {
                let whole = text.to_string();
                if crate::editorconfig::applies(&p) {
                    return crate::editorconfig::complete(&whole, offset);
                }
                crate::compose::is_compose(&p, &whole).then(|| crate::compose::complete(&whole, offset)).flatten()
            });
        // The id of a `language=` comment.
        let ids = self.view.upgrade().filter(|_| !only_templates).and_then(|v| {
            let v = v.read(cx);
            crate::langcomments::complete(&v.backend.host, &v.language, &text, offset)
        });
        // A server has nothing to say there.
        let in_id = ids.is_some();
        let own_rows = ids.or(own_rows);
        // A name typed after `{` in a plain Python string: accepting it makes the literal an f-string.
        let fstring = (self.python && !only_templates && text_before(&text, offset).contains('{'))
            .then(|| crate::fstring::request(&text.to_string(), offset))
            .flatten();
        let close = fstring.as_ref().and_then(|f| f.close).map(|at| offset_of(&text, at));
        let path = self.view.upgrade().filter(|_| fstring.is_some()).map(|v| v.read(cx).path.clone());
        let makefile = self
            .view
            .upgrade()
            .filter(|_| !only_templates)
            .filter(|v| v.read(cx).language == "makefile")
            .map(|v| (v.read(cx).path.clone(), text.clone()));
        let explicit = trigger.trigger_kind == lsp_types::CompletionTriggerKind::INVOKED;
        // Requests and their scripts have no server.
        let http = self
            .view
            .upgrade()
            .filter(|_| !only_templates)
            .filter(|v| v.read(cx).language == "http")
            .and_then(|_| crate::httpedit::complete(&text.to_string(), offset, explicit));
        let expression = self
            .view
            .upgrade()
            .filter(|_| !only_templates)
            .and_then(|v| crate::workflowexpr::file(&v.read(cx).path))
            .map(|file| (file, text.clone()));
        // The rest of an answer whose first items are on screen.
        let arrived = match self.remainder.take() {
            Remainder::Arrived(asked, at, list) if at == offset && asked == text => Some(list),
            _ => None,
        };
        let (early_tx, early_rx) = futures::channel::oneshot::channel();
        let early_tx = std::sync::Mutex::new(Some(early_tx));
        let on_early = ide_host::ops::Channel::new(move |list| {
            if let Some(tx) = early_tx.lock().ok().and_then(|mut tx| tx.take()) {
                let _ = tx.send(list);
            }
        });
        // The aliases of a Gradle version catalog in `libs.findLibrary("…")`.
        let aliases =
            self.view.upgrade().filter(|_| !only_templates && line_before(&text, offset).contains("find")).and_then(
                |v| {
                    let v = v.read(cx);
                    let root = v.root.clone().or_else(|| v.path.parent().map(Path::to_path_buf)).unwrap_or_default();
                    crate::cataloglookup::complete(&v.path, &root, &text.to_string(), offset)
                },
            );
        let pom = self.pom.get();
        let ask = (!only_templates && !in_id && arrived.is_none()).then(|| {
            self.ask(&self.completion, text.len(), cx, move |host, w, id, doc| async move {
                if let Some((path, rope)) = makefile {
                    let whole = rope.to_string();
                    let found =
                        tokio::task::spawn_blocking(move || crate::makefile::names::completion(&path, &whole, offset));
                    let items = found.await.ok().flatten().map(|(range, kind, names)| {
                        let detail = if kind == crate::makefile::names::Kind::Target { "target" } else { "variable" };
                        let item = |label: String| crate::compose::Item { insert: label.clone(), label, detail };
                        names.into_iter().map(|n| compose_item(&item(n), &rope, range.clone())).collect()
                    });
                    let items = items.unwrap_or_default();
                    return Ok((ide_lsp::types::CompletionList { is_incomplete: false, items }, false));
                }
                if let Some((file, rope)) = expression {
                    let whole = rope.to_string();
                    let found = tokio::task::spawn_blocking(move || {
                        crate::workflowexpr::complete(&whole, offset, file, explicit)
                    });
                    if let Ok(Some(found)) = found.await {
                        let range = found.range;
                        let item = |i| expression_item(i, &rope, range.clone());
                        let items = found.items.into_iter().map(item).collect();
                        return Ok((ide_lsp::types::CompletionList { is_incomplete: false, items }, false));
                    }
                }
                if let Some((request, path)) = fstring.zip(path) {
                    let (copy, at) = (request.text.clone(), request.pos);
                    let found = ide_host::ops::lsp::lsp_snapshot_completion(&host, &w, path, copy, at, id).await?;
                    let items = found.into_iter().filter_map(|i| request.item(i)).collect();
                    return Ok((ide_lsp::types::CompletionList { is_incomplete: false, items }, false));
                }
                if let Some(whole) = coordinates {
                    let at = whole[..offset.min(whole.len())].encode_utf16().count() as u32;
                    let found =
                        ide_host::ops::build::maven_dependency_completion(&host, &w, doc, at, RequestId::next()).await;
                    if let Ok(Some(found)) = found
                        && !found.options.is_empty()
                    {
                        return Ok((coordinate_items(&whole, pom, found), false));
                    }
                }
                if let Some((whole, pipfile)) = package_json {
                    let at = crate::manifest::units(&whole, offset);
                    let found = ide_host::ops::dependencies::dependency_versions(&host, &w, doc, Some(at), id).await;
                    if let Some(item) =
                        found.ok().into_iter().flatten().find(|i| i.dependency.from <= at && at <= i.dependency.to)
                    {
                        let list = if pipfile {
                            crate::manifest::pipfile_list(&whole, at, &item)
                        } else {
                            crate::manifest::version_list(&whole, at, &item)
                        };
                        return Ok((list, true));
                    }
                }
                // A Cargo.toml completes crate names, versions and features from crates.io, in the host's order.
                let cargo = ide_host::ops::dependencies::cargo_completion;
                if let Some(offset) = manifest
                    && let Ok(Some(found)) = cargo(&host, &w, doc, offset, id).await
                {
                    return Ok((crate::manifest::completion_list(found), true));
                }
                ide_host::ops::lsp::lsp_completion(&host, &w, id, doc, pos, character, on_early)
                    .await
                    .map(|list| (list, false))
            })
        });
        let before = text_before(&text, offset);
        let pydantic = self.python && crate::python::maybe_pydantic_slot(&before);
        let at_fixture = pydantic || self.python && crate::python::maybe_fixture_slot(&before);
        let fixtures = (at_fixture && !only_templates).then(|| {
            self.ask(&Slot::default(), text.len(), cx, move |host, w, _, doc| async move {
                Ok(crate::python::fixture_completions(&host, &w, doc, pos, pydantic).await)
            })
        });
        let sass = self.view.upgrade().filter(|_| !only_templates).and_then(|v| {
            let language = &v.read(cx).language;
            matches!(language.as_str(), "scss" | "vue" | "svelte")
                .then(|| crate::sassmembers::prefix(language, &text.to_string(), offset))
                .flatten()
        });
        let sass = sass.map(|at| {
            let from = at.from;
            let task = self.ask(&Slot::default(), text.len(), cx, move |host, w, _, doc| async move {
                let members = ide_host::ops::nav::web_sass_members(&host, &w, doc).await?;
                Ok(crate::sassmembers::items(&members, &at))
            });
            (from, task)
        });
        let parens = self.parens();
        let docs_on = self.backend.effective().editor.completion.show_documentation;
        let extras_cell = self.extras.clone();
        let listed_cell = self.listed.clone();
        let (view, config) = (self.view.clone(), self.backend.dirs.config.clone());
        let backend = self.backend.clone();
        let (remainder, window) = (self.remainder.clone(), window.window_handle());
        cx.spawn(async move |cx| {
            let asked = match ask {
                Some(task) => match futures::future::select(task, early_rx).await {
                    Either::Left((all, _)) => all,
                    Either::Right((Ok(first), rest)) if any_matches(&first.items, &text, offset) => {
                        let (view, text) = (view.clone(), text.clone());
                        let waiting = cx.spawn({
                            let remainder = remainder.clone();
                            async move |cx| {
                                let Ok((list, _)) = rest.await else { return };
                                // Ends this task: nothing may be awaited from here on.
                                let last = remainder.replace(Remainder::Arrived(text, offset, list));
                                window
                                    .update(cx, |_, window, cx| -> Result<()> {
                                        let state = view.read_with(cx, |v, _| v.state.clone())?;
                                        state.update(cx, |s, cx| s.refresh_completions(window, cx));
                                        Ok(())
                                    })
                                    .ok();
                                drop(last);
                            }
                        });
                        *remainder.borrow_mut() = Remainder::Waiting(waiting);
                        Ok((first, false))
                    }
                    // Nothing the plugins sent matches what is typed: wait for everyone.
                    Either::Right((_, rest)) => rest.await,
                },
                None => {
                    let none = || ide_lsp::types::CompletionList { is_incomplete: false, items: Vec::new() };
                    Ok((arrived.unwrap_or_else(none), false))
                }
            };
            let own_order = asked.as_ref().is_ok_and(|(_, own)| *own);
            let asked = asked.map(|(list, _)| list);
            let go_return = match view.read_with(cx, |v, cx| go_return(&backend, &v.language, &text, offset, cx)) {
                Ok(task) => task.await,
                Err(_) => None,
            };
            let rows = template_rows(&view, &config, &text, offset, only_templates, go_return.as_deref(), cx);
            let fixtures = match fixtures {
                Some(task) => task.await.unwrap_or_default(),
                None => Vec::new(),
            };
            let (sass_from, sass) = match sass {
                Some((from, task)) => (from, task.await.unwrap_or_default()),
                None => (offset, Vec::new()),
            };
            let mut list = match asked {
                Ok(list) => list,
                Err(e)
                    if rows.is_empty()
                        && fixtures.is_empty()
                        && sass.is_empty()
                        && own_rows.is_none()
                        && aliases.is_none()
                        && elements.is_none()
                        && http.is_none() =>
                {
                    return Err(e);
                }
                Err(_) => ide_lsp::types::CompletionList { is_incomplete: false, items: Vec::new() },
            };
            // A server snippet named like a template would be listed twice; the template wins.
            let own: std::collections::HashSet<&str> = rows.iter().map(|r| r.label.as_str()).collect();
            list.items
                .retain(|i| i.kind != Some(ide_lsp::types::CompletionKind::Snippet) || !own.contains(i.label.as_str()));
            without_duplicates(&mut list.items);
            let word = word_start(&text, offset);
            let typed = if own_order { String::new() } else { text.slice(word..offset).to_string() };
            // An item replacing more than the word (`kotlinx-coroutines-c` in a coordinate) is matched on all of it.
            let typed_for = |i: &CompletionItem| match i.replace_range.as_ref().map(|r| offset_of(&text, r.start)) {
                Some(start) if start < word && !own_order => text.slice(start..offset).to_string(),
                _ => typed.clone(),
            };
            let mut all: Vec<(i32, String, CompletionItem)> =
                std::mem::take(&mut list.items).into_iter().map(|i| (0, typed_for(&i), i)).collect();
            all.extend(rows.iter().map(|r| (r.boost, r.typed.clone(), template_item(r, &text, offset))));
            // Nearest first, as pytest picks them, and ahead of the server's names.
            let n = fixtures.len() as i32;
            let fixture = |(i, (name, place)): (usize, &(String, String))| {
                (50 + n - i as i32, typed.clone(), named_item(name, place, &text, offset))
            };
            all.extend(fixtures.iter().enumerate().map(fixture));
            if let Some((range, found)) = &own_rows {
                let typed = text.slice(range.start..offset).to_string();
                all.extend(found.iter().map(|i| (60, typed.clone(), compose_item(i, &text, range.clone()))));
            }
            if let Some((range, found)) = &http {
                // The methods in the order they are used.
                let typed = text.slice(range.start..offset).to_string();
                let item = |(n, i): (usize, &crate::httpedit::Item)| {
                    let row =
                        CompletionItem { sort_text: Some(format!("{n:02}")), ..http_item(i, &text, range.clone()) };
                    (60, typed.clone(), row)
                };
                all.extend(found.iter().enumerate().map(item));
            }
            let typed_name = text.slice(sass_from..offset).to_string();
            all.extend(sass.iter().map(|i| (0, typed_name.clone(), sass_item(i, &text, sass_from, offset))));
            if let Some((range, found)) = &elements {
                let typed = text.slice(range.start + 1..offset).to_string();
                let replaced = ide_core::Range { start: pos_at(&text, range.start), end: pos_at(&text, range.end) };
                // An XML server's own row for the element would insert less.
                all.retain(|(_, _, i)| !found.iter().any(|e| i.label.trim_matches(['<', '>', '/']) == e.name));
                all.extend(found.iter().enumerate().map(|(n, e)| {
                    let item = CompletionItem {
                        insert_text: e.snippet.clone(),
                        is_snippet: true,
                        sort_text: Some(format!("{n:02}")),
                        kind: Some(ide_lsp::types::CompletionKind::Property),
                        replace_range: Some(replaced),
                        ..named_item(e.name, "", &text, offset)
                    };
                    (60, typed.clone(), item)
                }));
            }
            if let Some((range, found)) = &aliases {
                let typed = text.slice(range.start..offset).to_string();
                let replaced = ide_core::Range { start: pos_at(&text, range.start), end: pos_at(&text, range.end) };
                all.extend(found.iter().map(|(alias, detail)| {
                    let item = named_item(alias, detail, &text, offset);
                    (60, typed.clone(), CompletionItem { replace_range: Some(replaced), ..item })
                }));
            }
            list.items = rank(all);
            let extras: Vec<Extra> = list
                .items
                .iter()
                .enumerate()
                .map(|(index, i)| {
                    let (range, snippet) = insertion(i, &text, offset, parens);
                    let snippet = if close.is_some() { with_brace(snippet) } else { snippet };
                    let edits = i.additional_edits.clone();
                    let behind = edits
                        .iter()
                        .map(|e| (offset_of(&text, e.range.start)..offset_of(&text, e.range.end), e))
                        .filter(|(r, _)| r.start >= range.end && r.end > range.start)
                        .map(|(r, e)| (r.start - range.end..r.end - range.end, e.new_text.clone()))
                        .collect();
                    Extra { index, start: range.start, snippet, edits, behind, resolved: false }
                })
                .collect();
            let items = list
                .items
                .iter()
                .enumerate()
                .map(|(n, i)| {
                    let mut item = lsp_item(i, &text, offset, n, parens);
                    if let Some(close) = close
                        && let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &mut item.text_edit
                    {
                        edit.new_text = with_brace(insertion(i, &text, offset, parens).1).text;
                        edit.range.end = edit.range.end.max(text.offset_to_position(close));
                    }
                    // Docs the server sent inline have nothing to resolve; they wait for the setting.
                    if docs_on && i.data.is_none() {
                        item
                    } else {
                        lsp_types::CompletionItem { documentation: None, ..item }
                    }
                })
                .collect();
            *extras_cell.0.borrow_mut() = extras;
            *listed_cell.borrow_mut() = Listed { text: Some(text), offset, items: list.items };
            Ok(lsp_types::CompletionResponse::Array(items))
        })
    }

    fn resolve_item(&self, item: &lsp_types::CompletionItem, cx: &mut App) -> Task<Result<lsp_types::CompletionItem>> {
        let index = item.data.as_ref().and_then(|d| d.as_u64()).map(|n| n as usize);
        let found = {
            let listed = self.listed.borrow();
            index
                .and_then(|n| listed.items.get(n))
                .filter(|i| i.data.is_some())
                .cloned()
                .zip(listed.text.clone())
                .map(|(i, t)| (i, t, listed.offset))
        };
        let (Some(index), Some((host_item, text, offset))) = (index, found) else {
            return Task::ready(Ok(item.clone()));
        };
        let asked = host_item.clone();
        let ask = self.ask(&self.resolving, text.len(), cx, move |host, w, _, doc| async move {
            ide_host::ops::lsp::lsp_resolve_completion(&host, &w, doc, asked).await
        });
        let (extras, parens) = (self.extras.clone(), self.parens());
        let completion = self.backend.effective().editor.completion;
        cx.spawn(async move |cx| {
            let mut resolved = ask.await?;
            if resolved.documentation.is_none() {
                resolved.documentation = host_item.documentation.clone();
            }
            extras.resolved(index, resolved.additional_edits.clone());
            let mut item = lsp_item(&resolved, &text, offset, index, parens);
            if completion.show_documentation {
                cx.background_executor().timer(Duration::from_millis(completion.documentation_delay.into())).await;
            } else {
                item.documentation = None;
            }
            Ok(item)
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        let mut chars = new_text.chars();
        if self.pom.get() && matches!(new_text, "<" | "-") {
            return true;
        }
        matches!((chars.next(), chars.next()), (Some(c), None) if c.is_alphanumeric() || matches!(c, '_' | '.' | ':'))
    }
}

impl HoverProvider for Provider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::Hover>>> {
        let marked = self.view.upgrade().map(|v| v.read(cx)).filter(|v| !v.plugin_marks.is_empty());
        if let Some(this) = marked.and_then(DocView::provider) {
            let text = text.clone();
            // The editor asks from inside its own update: what is drawn at the pointer is read after it.
            return window.spawn(cx, async move |cx| {
                if let Some(card) = cx.update(|window, cx| this.plugin_card(&text, offset, window, cx))? {
                    return Ok(Some(card));
                }
                cx.update(|_, cx| this.hover_in(&this.hover, &text, offset, cx))?.await
            });
        }
        self.hover_in(&self.hover, text, offset, cx)
    }
}

impl Provider {
    /// The card a plugin put at the pointer.
    fn plugin_card(&self, text: &Rope, offset: usize, window: &Window, cx: &App) -> Option<lsp_types::Hover> {
        let view = self.view.upgrade()?.read(cx);
        // The kit resolves a point beside the text to the end of the line; a message is drawn there.
        let end = text.line_end_offset(text.offset_to_point(offset).row);
        let bounds = view.state.read(cx).range_to_bounds(&(end..end))?;
        let mouse = window.mouse_position();
        let past_end = offset == end && mouse.x <= bounds.right();
        view.plugin_marks.hover(offset, past_end, text)
    }

    pub fn hover_in(
        &self,
        slot: &Slot,
        text: &Rope,
        offset: usize,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::Hover>>> {
        if let Some(hover) = self.catalog_hover(text, offset, cx) {
            return Task::ready(Ok(Some(hover)));
        }
        let (text, pos) = (text.clone(), pos_at(text, offset));
        // Only the pointer's documentation grows after it opened; what a key asked for is complete.
        let pointer = std::ptr::eq(slot, &self.hover) && self.view.read_with(cx, |v, _| !v.key_hover).unwrap_or(false);
        let ask = self.ask(slot, text.len(), cx, move |host, w, id, doc| async move {
            match pointer {
                true => ide_host::ops::lsp::lsp_mouse_hover(&host, &w, id, doc, pos).await,
                false => Ok((ide_host::ops::lsp::lsp_hover(&host, &w, id, doc, pos).await?, None)),
            }
        });
        let this = self.view.upgrade().and_then(|v| v.read(cx).provider());
        let python = self.language(cx).is_some_and(|l| l.0 == "python");
        let backend = self.backend.clone();
        // A stopped debug session answers first with the value of the word; any failure falls back to the server.
        let word = text.word_range(offset).filter(|r| !r.is_empty());
        // The pointer over a squiggle already opens the kit's diagnostic popover: do not show the message twice.
        let diags = self
            .view
            .update(cx, |v, _| if std::mem::take(&mut v.key_hover) { v.diagnostics_at(offset) } else { Vec::new() })
            .unwrap_or_default();
        let value = word.clone().and_then(|r| {
            let name = text.slice(r.clone()).to_string();
            self.debugger.update(cx, |d, cx| d.hover_value(name.clone(), cx)).map(|t| (name, r, t))
        });
        cx.spawn(async move |cx| {
            if let Some((name, range, task)) = value
                && let Some(value) = task.await
            {
                let range =
                    lsp_types::Range::new(text.offset_to_position(range.start), text.offset_to_position(range.end));
                return Ok(Some(lsp_types::Hover {
                    contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                        kind: lsp_types::MarkupKind::PlainText,
                        value: format!("{name} = {value}"),
                    }),
                    range: Some(range),
                }));
            }
            let (mut answer, source) = match ask.await {
                Ok(answer) => answer,
                Err(e) if diags.is_empty() => return Err(e),
                Err(_) => (None, None),
            };
            if let Some(hover) = answer.as_mut().filter(|h| python && h.contents.kind == "markdown") {
                hover.contents.value = cx.update(|cx| crate::pydoc::docstring(&hover.contents.value, &backend, cx));
            }
            let shown = with_diagnostics(answer.map(|h| lsp_hover(h, &text)), &diags);
            if let (Some(this), Some(source), Some(shown)) = (this, source, shown.clone()) {
                cx.update(|cx| this.append_hover(source, shown, cx));
            }
            Ok(shown)
        })
    }

    /// Asks plugins for more about the documentation in `source`, and puts it under `shown` while that is on screen.
    fn append_hover(
        self: Rc<Self>,
        (revision, markup): (u32, ide_lsp::types::Markup),
        shown: lsp_types::Hover,
        cx: &mut App,
    ) {
        let Some(state) = self.view.upgrade().map(|v| v.read(cx).state.downgrade()) else { return };
        let on_screen = {
            let shown = shown.clone();
            move |s: &gpui_kit::component::input::EditorState| {
                s.hover_popover().is_some_and(|p| p.hover.contents == shown.contents)
            }
        };
        cx.spawn(async move |cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(20)).await;
            if !state.read_with(cx, |s, _| on_screen(s)).unwrap_or(false) {
                return;
            }
            let ask = cx.update(|cx| {
                self.ask_at(&self.appending, None, cx, move |host, w, id, doc| async move {
                    ide_host::ops::lsp::lsp_hover_append(&host, &w, id, doc, revision, markup).await
                })
            });
            let Ok(more) = ask.await else { return };
            let hover = appended(shown, &more);
            state
                .update(cx, |s, cx| {
                    if !more.is_empty() && on_screen(s) {
                        s.replace_hover(Some(hover), cx);
                    }
                })
                .ok();
        })
        .detach();
    }
}

/// `hover` with the sections of `more` (Markdown) under it.
fn appended(mut hover: lsp_types::Hover, more: &[String]) -> lsp_types::Hover {
    if let lsp_types::HoverContents::Markup(m) = &mut hover.contents {
        if m.kind == lsp_types::MarkupKind::PlainText {
            m.value = format!("````text\n{}\n````", m.value);
            m.kind = lsp_types::MarkupKind::Markdown;
        }
        for section in more {
            m.value.push_str("\n\n---\n\n");
            m.value.push_str(section);
        }
    }
    hover
}

/// The diagnostics under the pointer joined to the server's hover, as the web tooltip shows them.
pub fn with_diagnostics(hover: Option<lsp_types::Hover>, diags: &[String]) -> Option<lsp_types::Hover> {
    if diags.is_empty() {
        return hover;
    }
    let list = diags.join("\n\n");
    let Some(mut hover) = hover else {
        return Some(lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::PlainText,
                value: list,
            }),
            range: None,
        });
    };
    if let lsp_types::HoverContents::Markup(m) = &mut hover.contents {
        let sep = if m.kind == lsp_types::MarkupKind::Markdown { "\n\n---\n\n" } else { "\n\n" };
        m.value = format!("{list}{sep}{}", m.value);
    }
    Some(hover)
}

fn lsp_hover(hover: Hover, text: &Rope) -> lsp_types::Hover {
    let kind = if hover.contents.kind == "markdown" {
        lsp_types::MarkupKind::Markdown
    } else {
        lsp_types::MarkupKind::PlainText
    };
    lsp_types::Hover {
        contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent { kind, value: hover.contents.value }),
        range: hover.range.map(|r| char_range(text, r)),
    }
}

impl Provider {
    /// In a Docker Compose file, a service, network, volume, config or secret reference leads to its declaration.
    fn compose_definition(&self, text: &Rope, offset: usize, cx: &App) -> Option<lsp_types::LocationLink> {
        let path = self.view.upgrade()?.read(cx).path.clone();
        if !crate::compose::is_yaml(&path) {
            return None;
        }
        let whole = text.to_string();
        if !crate::compose::is_compose(&path, &whole) {
            return None;
        }
        let (decl, origin) = crate::compose::resolve(&whole, offset)?;
        let range = ide_core::Range::new(pos_at(text, decl.from), pos_at(text, decl.to));
        self.note.set(None);
        *self.definitions.borrow_mut() = vec![Location { path: path.clone().into(), range, uri: None }];
        let to_lsp = |p: Pos| lsp_types::Position::new(p.line, p.col);
        let target = lsp_types::Range::new(to_lsp(range.start), to_lsp(range.end));
        Some(lsp_types::LocationLink {
            origin_selection_range: Some(lsp_types::Range::new(
                to_lsp(pos_at(text, origin.start)),
                to_lsp(pos_at(text, origin.end)),
            )),
            target_uri: uri_of(&path)?,
            target_range: target,
            target_selection_range: target,
        })
    }

    /// The action or reusable workflow a `uses:` of a GitHub workflow names: its file, or its page on GitHub.
    fn workflow_definition(&self, text: &Rope, offset: usize, cx: &App) -> Option<lsp_types::LocationLink> {
        let path = self.view.upgrade()?.read(cx).path.clone();
        if !crate::workflows::applies(&path) {
            return None;
        }
        let (origin, target) = crate::workflows::target(&path, &text.to_string(), offset)?;
        let target_uri = match target {
            crate::workflows::Target::Url(url) => {
                self.definitions.borrow_mut().clear();
                url.parse().ok()?
            }
            crate::workflows::Target::File(file) => {
                let start = ide_core::Range::new(Pos::new(0, 0), Pos::new(0, 0));
                *self.definitions.borrow_mut() = vec![Location { path: file.clone().into(), range: start, uri: None }];
                uri_of(&file)?
            }
        };
        let origin = lsp_types::Range::new(text.offset_to_position(origin.start), text.offset_to_position(origin.end));
        let start = lsp_types::Range::default();
        Some(lsp_types::LocationLink {
            origin_selection_range: Some(origin),
            target_uri,
            target_range: start,
            target_selection_range: start,
        })
    }

    /// The catalog alias a Gradle build script's accessor (`libs.ktor.client`) names, and the accessor's range.
    fn catalog_entry(
        &self,
        text: &Rope,
        offset: usize,
        cx: &App,
    ) -> Option<(crate::catalog::Catalog, crate::catalog::Entry, lsp_types::Range)> {
        let view = self.view.upgrade()?;
        let (path, root) = {
            let v = view.read(cx);
            (v.path.clone(), v.root.clone())
        };
        let row = text.offset_to_point(offset).row;
        let (start, end) = (text.line_start_offset(row), text.line_end_offset(row));
        let line = text.slice(start..end).to_string();
        // The nearest settings script up the folders decides the build, as Gradle finds it; without one, the
        // project's folder (or the script's own) is the build.
        let root = root.or_else(|| path.parent().map(Path::to_path_buf)).unwrap_or_default();
        if line.contains("find")
            && let Some((catalog, entry, range)) = crate::cataloglookup::entry(&path, &root, &text.to_string(), offset)
        {
            let origin =
                lsp_types::Range::new(text.offset_to_position(range.start), text.offset_to_position(range.end));
            return Some((catalog, entry, origin));
        }
        if !crate::catalog::is_script(&path) {
            return None;
        }
        let (catalogs, _) = crate::catalog::file_catalogs(&path, &root);
        let (from, to, _) = crate::catalog::chain_at(&line, offset - start)?;
        let (catalog, entry) = crate::catalog::lookup(&catalogs, &line, offset - start)?;
        let origin = lsp_types::Range::new(text.offset_to_position(start + from), text.offset_to_position(start + to));
        Some((catalog.clone(), entry.clone(), origin))
    }

    /// The coordinates and versions a version catalog accessor stands for.
    fn catalog_hover(&self, text: &Rope, offset: usize, cx: &App) -> Option<lsp_types::Hover> {
        let (catalog, entry, range) = self.catalog_entry(text, offset, cx)?;
        let lines = crate::catalog::resolved(&std::fs::read_to_string(&catalog.path).ok()?, &entry)?;
        let value = format!("```text\n{}\n```\n\n{}", lines.join("\n"), catalog.path.file_name()?.to_string_lossy());
        Some(lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value,
            }),
            range: Some(range),
        })
    }

    /// In a Gradle build script, a version catalog accessor (`libs.ktor.client`) leads to its alias in the TOML file.
    fn catalog_definition(&self, text: &Rope, offset: usize, cx: &App) -> Option<lsp_types::LocationLink> {
        let (catalog, entry, origin) = self.catalog_entry(text, offset, cx)?;
        let alias_end = entry.col + entry.alias.encode_utf16().count() as u32;
        let range = ide_core::Range::new(Pos::new(entry.line, entry.col), Pos::new(entry.line, alias_end));
        self.note.set(None);
        *self.definitions.borrow_mut() = vec![Location { path: catalog.path.clone().into(), range, uri: None }];
        let to_lsp = |p: Pos| lsp_types::Position::new(p.line, p.col);
        let target = lsp_types::Range::new(to_lsp(range.start), to_lsp(range.end));
        Some(lsp_types::LocationLink {
            origin_selection_range: Some(origin),
            target_uri: uri_of(&catalog.path)?,
            target_range: target,
            target_selection_range: target,
        })
    }

    /// Cmd+click on a module path or `replace` target of a `go.mod`: its folder (Project tree, or module cache).
    fn go_mod_folder(&self, text: &Rope, offset: usize, cx: &App) -> Option<lsp_types::LocationLink> {
        let path = self.view.upgrade()?.read(cx).path.clone();
        if path.file_name().is_none_or(|n| n != "go.mod") {
            return None;
        }
        let full = text.to_string();
        let row = full[..offset.min(full.len())].matches('\n').count();
        let col = offset - full[..offset.min(full.len())].rfind('\n').map_or(0, |i| i + 1);
        let cache = match self.backend.host.project(&self.backend.window) {
            Ok(project) => crate::golang::project_module_cache(&project.root, &project.settings.effective()),
            Err(_) => crate::golang::module_cache(),
        };
        let dir = crate::golang::go_mod_target(&full, row, col, &path, &cache?)?;
        let zero = ide_core::Range::new(Pos::new(0, 0), Pos::new(0, 0));
        self.note.set(None);
        *self.definitions.borrow_mut() = vec![Location { path: dir.clone().into(), range: zero, uri: None }];
        let word = text
            .word_range(offset)
            .map(|r| lsp_types::Range::new(text.offset_to_position(r.start), text.offset_to_position(r.end)));
        let start = lsp_types::Range::default();
        Some(lsp_types::LocationLink {
            origin_selection_range: word,
            target_uri: uri_of(&dir)?,
            target_range: start,
            target_selection_range: start,
        })
    }

    /// Go to Declaration by Rails conventions (`rails.rs`), which ruby-lsp does not know: a callback's method
    /// symbol, a route's controller action. The targets and the byte range of the name it was asked on.
    fn rails_definition(path: &Path, text: &Rope, offset: usize) -> Option<(Vec<Location>, Range<usize>)> {
        let source = text.to_string();
        let routes = crate::rails::is_routes(path).is_some();
        let reference = crate::rails::reference_at(&source, offset, routes)?;
        let origin = match &reference {
            crate::rails::Reference::Method { from, to, .. } | crate::rails::Reference::Action { from, to, .. } => {
                *from..*to
            }
        };
        let locations: Vec<Location> = crate::rails::declarations(path, &source, &reference)
            .into_iter()
            .map(|(target, line, _)| {
                let col = std::fs::read_to_string(&target)
                    .ok()
                    .and_then(|t| t.lines().nth(line as usize).map(|l| (l.len() - l.trim_start().len()) as u32))
                    .unwrap_or(0);
                let at = Pos { line, col };
                Location { path: target.into(), range: ide_core::Range { start: at, end: at }, uri: None }
            })
            .collect();
        (!locations.is_empty()).then_some((locations, origin))
    }
}

impl DefinitionProvider for Provider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::LocationLink>>> {
        let own = self.catalog_definition(text, offset, cx).or_else(|| self.compose_definition(text, offset, cx));
        if let Some(link) = own.or_else(|| self.workflow_definition(text, offset, cx)) {
            return Task::ready(Ok(vec![link]));
        }
        if let Some(view) = self.view.upgrade()
            && let path = view.read(cx).path.clone()
            && let cucumber = crate::cucumber::may_navigate(&path, text)
            && (cucumber || path.extension().is_some_and(|e| e == "rb"))
        {
            let guard = self.definition.begin(&self.backend.host);
            let version = view.read(cx).sync_version();
            let index = view.read(cx).intel.read(cx).cucumber.clone();
            let (view, text) = (self.view.clone(), text.clone());
            let (file, source) = (path.clone(), text.clone());
            let lookup = self.backend.call(cx, move |host, w| async move {
                Ok(if cucumber {
                    crate::cucumber::navigate(&index, &host, &w, &file, &source.to_string(), offset).await
                } else {
                    let look = tokio::task::spawn_blocking(move || Self::rails_definition(&file, &source, offset));
                    look.await.ok().flatten()
                })
            });
            return cx.spawn(async move |cx| {
                let found = lookup.await.ok().flatten();
                let current = view.read_with(cx, |v, _| {
                    (v.path == path && v.sync_version() == version).then(|| v.provider()).flatten()
                });
                let Ok(Some(provider)) = current else { return Ok(Vec::new()) };
                if guard.slot.get() != Some(guard.id) {
                    return Ok(Vec::new());
                }
                guard.finish();
                if let Some((locations, origin)) = found {
                    let to_lsp = |p: Pos| lsp_types::Position::new(p.line, p.col);
                    let origin = lsp_types::Range::new(
                        text.offset_to_position(origin.start),
                        text.offset_to_position(origin.end),
                    );
                    provider.note.set(None);
                    let links = locations
                        .iter()
                        .filter_map(|location| {
                            let range = lsp_types::Range::new(to_lsp(location.range.start), to_lsp(location.range.end));
                            Some(lsp_types::LocationLink {
                                origin_selection_range: Some(origin),
                                target_uri: uri_of(&location.path)?,
                                target_range: range,
                                target_selection_range: range,
                            })
                        })
                        .collect();
                    *provider.definitions.borrow_mut() = locations;
                    return Ok(links);
                }
                cx.update(|cx| provider.server_definitions(&text, offset, cx)).await
            });
        }
        self.server_definitions(text, offset, cx)
    }
}

impl Provider {
    fn server_definitions(
        &self,
        text: &Rope,
        offset: usize,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::LocationLink>>> {
        let (text, pos) = (text.clone(), pos_at(text, offset));
        let python = self.python;
        let pydantic = python && crate::python::maybe_pydantic_slot(&text_before(&text, offset));
        if let Some(link) = self.go_mod_folder(&text, offset, cx) {
            return Task::ready(Ok(vec![link]));
        }
        let path = self.view.upgrade().map(|v| v.read(cx).path.clone()).unwrap_or_default();
        let java = path
            .extension()
            .is_some_and(|e| e == "xml")
            .then(|| crate::xmljava::segment_at(&text.to_string(), offset))
            .flatten();
        let request = path
            .extension()
            .is_some_and(|e| e == "http" || e == "rest")
            .then(|| crate::httpnav::target_at(&text.to_string(), offset))
            .flatten();
        let sass = self.view.upgrade().and_then(|v| {
            let language = &v.read(cx).language;
            matches!(language.as_str(), "scss" | "vue" | "svelte")
                .then(|| crate::sassmembers::reference(language, &text.to_string(), offset))
                .flatten()
        });
        let segment = java
            .as_ref()
            .map(|s| s.range.clone())
            .or_else(|| sass.as_ref().map(|s| s.range.clone()))
            .or_else(|| request.as_ref().map(|r| r.range.clone()));
        let jvm = self.view.upgrade().map(|v| v.read(cx).path.clone()).filter(|p| crate::javanav::applies(p));
        let jvm = jvm.map(|path| (path, text.to_string()));
        let libraries = self.backend.library_roots.lock().unwrap().clone();
        let makefile = self.view.upgrade().filter(|v| v.read(cx).language == "makefile");
        let makefile = makefile.map(|v| (v.read(cx).path.clone(), text.to_string()));
        let strings = self
            .view
            .upgrade()
            .is_some_and(|v| ide_language::Syntax::PROPERTY_KEY_LANGUAGES.contains(&v.read(cx).language.as_str()));
        let named = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let by_name = named.clone();
        let plugins = self.backend.plugins();
        let ask = self.ask(&self.definition, text.len(), cx, move |host, w, id, doc| async move {
            if let Some((path, text)) = makefile {
                let found =
                    tokio::task::spawn_blocking(move || crate::makefile::names::definitions(&path, &text, offset));
                let location = |(path, text, at): (PathBuf, String, usize)| {
                    let at = pos_at(&Rope::from(text.as_str()), at);
                    Location { path: path.into(), range: ide_core::Range { start: at, end: at }, uri: None }
                };
                return Ok(found
                    .await
                    .ok()
                    .flatten()
                    .map(|(_, all)| all.into_iter().map(location).collect())
                    .unwrap_or_default());
            }
            // What a plugin's index says of its own files goes before a server that reads them as plain text.
            if let Some(plugins) = plugins
                && let Ok(Some(found)) =
                    ide_host::plugins::index_ops::plugin_navigation_goto(&host, &plugins, &w, doc, pos).await
                && !found.targets.is_empty()
            {
                return Ok(found.targets);
            }
            if let Some(segment) = java {
                return crate::xmljava::targets(&host, &w, path, segment).await;
            }
            if let Some(request) = request {
                return crate::httpnav::definitions(&host, &w, &request).await;
            }
            if let Some(at) = sass {
                let members = ide_host::ops::nav::web_sass_members(&host, &w, doc).await.unwrap_or_default();
                if let Some(member) = crate::sassmembers::find(&members, &at) {
                    return Ok(vec![member.location.clone()]);
                }
            }
            // A pytest fixture's name leads to the fixture pytest uses; the server sees a parameter.
            if python && let Some((_, fixture)) = crate::python::fixture_definition(&host, &w, doc, pos, pydantic).await
            {
                return Ok(vec![fixture]);
            }
            let found = ide_host::ops::lsp::lsp_goto(&host, &w, doc, pos, GotoKind::Definition).await;
            // A package or a property key, which a JVM server has no declaration for.
            if let Some((path, text)) = jvm.filter(|_| !found.as_ref().is_ok_and(|f| !f.is_empty())) {
                let own = crate::javanav::definitions(&host, &w, &path, &text, offset, libraries).await;
                if !own.is_empty() {
                    return Ok(own);
                }
            }
            // A string no type connects to the property it names (`['key']` for `{ key: 1 }`).
            if strings
                && !found.as_ref().is_ok_and(|f| !f.is_empty())
                && let Ok(Some(keys)) = ide_host::ops::nav::nav_string_keys(&host, &w, doc, pos, id).await
                && !keys.targets.is_empty()
            {
                named.store(true, std::sync::atomic::Ordering::Relaxed);
                return Ok(keys.targets.into_iter().map(|t| t.location).collect());
            }
            found
        });
        let (cell, note) = (self.definitions.clone(), self.note.clone());
        let view = self.view.clone();
        let c_family = self.is_c_family(cx);
        cx.spawn(async move |cx| {
            let (mut found, mut remark) = (ask.await, None);
            let nothing = match &found {
                Ok(found) => found.is_empty(),
                Err(e) => crate::hints::failure(e.as_ref()).kind != ide_core::error::ErrorKind::Cancelled,
            };
            if nothing {
                let provider = view.read_with(cx, |v, _| v.provider()).ok().flatten();
                let link = provider.map(|p| cx.update(|cx| p.link_at(&text, offset, cx)));
                if let Some(link) = link
                    && let Some(link) = link.await
                {
                    cell.borrow_mut().clear();
                    note.set(None);
                    return Ok(vec![link]);
                }
                let provider = view.read_with(cx, |v, _| v.provider()).ok().flatten();
                let answered = found.is_ok();
                let guess = provider.map(|p| cx.update(|cx| p.syntax_definitions(&text, offset, answered, cx)));
                if let Some(guess) = guess {
                    let guessed = guess.await;
                    if !guessed.is_empty() {
                        remark = match answered {
                            false => Some(crate::syntaxnav::NOTE),
                            true => c_family.then_some(crate::syntaxnav::INDEX_NOTE),
                        };
                        found = Ok(guessed);
                    }
                }
            }
            let found = match found {
                Ok(found) => found,
                Err(e) => {
                    let unavailable = e
                        .downcast_ref::<ide_core::IdeError>()
                        .is_some_and(|e| e.kind == ide_core::error::ErrorKind::Unavailable);
                    if unavailable {
                        view.update(cx, |v, cx| {
                            v.say(crate::prompt::Level::Error, crate::hints::failure(e.as_ref()).message, cx)
                        })
                        .ok();
                    }
                    return Err(e);
                }
            };
            // The whole path of an `#include` line is its link, as clangd's document link is.
            let row = text.offset_to_point(offset).row;
            let line_start = text.line_start_offset(row);
            let line = text.slice(line_start..text.line_end_offset(row)).to_string();
            let include =
                c_family.then(|| include_span(&line)).flatten().map(|s| line_start + s.start..line_start + s.end);
            let word = include
                .or(segment)
                .or_else(|| text.word_range(offset))
                .map(|r| lsp_types::Range::new(text.offset_to_position(r.start), text.offset_to_position(r.end)));
            let links = found
                .iter()
                .filter_map(|l| {
                    let to_lsp = |p: Pos| lsp_types::Position::new(p.line, p.col);
                    let range = lsp_types::Range::new(to_lsp(l.range.start), to_lsp(l.range.end));
                    Some(lsp_types::LocationLink {
                        origin_selection_range: word,
                        target_uri: uri_of(&l.path)?,
                        target_range: range,
                        target_selection_range: range,
                    })
                })
                .collect();
            *cell.borrow_mut() = found;
            let named = by_name.load(std::sync::atomic::Ordering::Relaxed);
            note.set(if named { Some("Matched by name only") } else { remark });
            Ok(links)
        })
    }
}

impl Provider {
    pub(crate) fn open_place(&self, (path, at): crate::godoc::Place, cx: &mut App) {
        self.intel.update(cx, |intel, cx| intel.open(path, Some(at), cx));
    }

    /// The document link, address or path at `offset`, for a place without a definition.
    fn link_at(&self, text: &Rope, offset: usize, cx: &mut App) -> Task<Option<lsp_types::LocationLink>> {
        let Some(view) = self.view.upgrade() else { return Task::ready(None) };
        let (path, doc, text) = (view.read(cx).path.clone(), self.doc, text.clone());
        let source = text.clone();
        let found = self.backend.call(cx, move |host, w| async move {
            Ok(crate::doclinks::at(&host, &w, doc, &path, &source, offset).await)
        });
        cx.background_spawn(async move {
            let (origin, target) = found.await.ok()??;
            let at = match &target {
                crate::doclinks::Target::Path(_, Some(at)) => lsp_types::Position::new(at.line, at.col),
                _ => lsp_types::Position::new(0, 0),
            };
            let origin =
                lsp_types::Range::new(text.offset_to_position(origin.start), text.offset_to_position(origin.end));
            Some(lsp_types::LocationLink {
                origin_selection_range: Some(origin),
                target_uri: crate::doclinks::uri(&target)?,
                target_range: lsp_types::Range::new(at, at),
                target_selection_range: lsp_types::Range::new(at, at),
            })
        })
    }
}

impl Provider {
    /// The declarations the syntax tree and the project index have for the name at `offset`: of any name when no server
    /// answers, else (`answered`) of what a running one is known to miss, C and C++ without a compilation database and
    /// Java classes in Groovy code.
    fn syntax_definitions(&self, text: &Rope, offset: usize, answered: bool, cx: &mut App) -> Task<Vec<Location>> {
        let Some(view) = self.view.upgrade() else { return Task::ready(Vec::new()) };
        let (path, language) = (view.read(cx).path.clone(), view.read(cx).language.to_string());
        let groovy = answered && language == "groovy";
        if (answered && !groovy && !is_c_family(&path)) || ide_core::is_virtual_uri(&path.to_string_lossy()) {
            return Task::ready(Vec::new());
        }
        let (doc, pos, text) = (self.doc, pos_at(text, offset), text.clone());
        let found = self.backend.call(cx, move |host, w| async move {
            let text = text.to_string();
            if groovy {
                return Ok(crate::syntaxnav::imported_class(&host, &w, &path, &text, offset).await);
            }
            let asked = crate::syntaxnav::Asked { doc, path: &path, language: &language, text: &text, offset, pos };
            Ok(crate::syntaxnav::declarations(&host, &w, asked, !answered).await)
        });
        cx.background_spawn(async move { found.await.unwrap_or_default() })
    }
}

pub enum IntelEvent {
    /// The project\'s Cucumber steps or step definitions changed.
    Cucumber,
    Open(PathBuf, Option<Pos>),
    /// Autoscroll to Source: shows the place and leaves the keyboard where it is.
    Reveal(PathBuf, Pos),
    /// A text that is not the user's to edit, such as a source the debug adapter supplied.
    OpenReadOnly(PathBuf, Option<Pos>),
    Show(ToolId),
    /// A short list to choose from: label, file, position.
    Pick(String, Vec<(String, PathBuf, Pos)>),
    /// A choice whose rows are made already.
    PickItems(String, Vec<crate::quick::Item>),
    /// The producer that just published, or None when only the inspection profile changed.
    Diagnostics(PathBuf, Option<String>),
    /// Where a symbol is used: shown in the Search window.
    /// Title, places, the caret they were asked from, and the access of each place when the server classified them.
    References(
        String,
        Vec<(PathBuf, ide_core::Range)>,
        Option<(PathBuf, Pos)>,
        Vec<Option<ide_lsp::types::ReferenceAccess>>,
    ),
    /// Asks the editor of the file to list the usages at the place again.
    Usages(PathBuf, Pos),
    /// Opens the file at the place and lists its code actions, as alt-enter does.
    QuickFixes(PathBuf, Pos),
    Changed,
    /// A language server became ready: answers asked while it started may have been empty.
    Ready,
    /// A server runs but something keeps it from working well; `install_tool` is the tool that fixes it, or empty.
    Warning {
        name: String,
        message: String,
        install_tool: String,
    },
    /// A server could not start: its program is missing, or its configuration cannot launch it.
    Unavailable {
        name: String,
        status: ServerStatus,
        message: Option<String>,
    },
}

impl EventEmitter<IntelEvent> for Intel {}

struct Server {
    name: String,
    status: ServerStatus,
    message: Option<String>,
}

/// What the host reports about code intelligence: diagnostics by file and producer, server state.
#[derive(Default)]
pub struct Intel {
    /// The interpreters of the status bar, for the banner of Python files.
    pub interpreters: Option<WeakEntity<crate::python::Interpreters>>,
    diagnostics: BTreeMap<PathBuf, HashMap<String, Vec<ide_core::Diagnostic>>>,
    /// Errors and warnings of each file with each problem once, kept up to date when its diagnostics change.
    tally: BTreeMap<PathBuf, (usize, usize)>,
    servers: BTreeMap<u32, Server>,
    warnings: Vec<String>,
    /// The inspection profile in effect (Settings › Editor › Inspections).
    profile: crate::inspections::Profile,
    /// The Cucumber steps and step definitions of the project.
    pub cucumber: crate::cucumber::Index,
    backend: Option<Backend>,
}

fn tally_of(list: &[ide_core::Diagnostic]) -> (usize, usize) {
    list.iter().fold((0, 0), |(e, w), d| match d.severity {
        Severity::Error => (e + 1, w),
        Severity::Warning => (e, w + 1),
        _ => (e, w),
    })
}

/// A Gradle Kotlin script: kotlin-lsp has no script classpath for it and reports every `plugins`/`java` as unresolved.
pub fn is_gradle_script(path: &Path) -> bool {
    path.to_string_lossy().ends_with(".gradle.kts")
}

impl Intel {
    /// The store of one window, fed by that window's events.
    pub fn new(backend: &Backend, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&backend.events, |this, _, event: &BackendEvent, cx| this.on_backend(event, cx)).detach();
        let mut this = Self { backend: Some(backend.clone()), ..Self::default() };
        this.profile = this.read_profile();
        this
    }

    /// Whether the inspection of `producer` is on.
    pub fn reports_from(&self, producer: &str) -> bool {
        crate::inspections::is_on(&self.profile, producer)
    }

    pub fn backend(&self) -> Option<Backend> {
        self.backend.clone()
    }

    fn read_profile(&self) -> crate::inspections::Profile {
        let Some(backend) = &self.backend else { return Default::default() };
        let settings = match backend.host.project(&backend.window) {
            Ok(project) => project.settings.effective(),
            Err(_) => backend.host.global_settings.effective(),
        };
        crate::inspections::profile_of(&settings)
    }

    /// The settings changed: a new profile shows every file's problems again.
    fn reload_profile(&mut self, cx: &mut Context<Self>) {
        let profile = self.read_profile();
        if profile == self.profile {
            return;
        }
        self.profile = profile;
        let paths: Vec<PathBuf> = self.diagnostics.keys().cloned().collect();
        for path in paths {
            let tally = tally_of(&self.diagnostics_for(&path));
            self.tally.insert(path.clone(), tally);
            cx.emit(IntelEvent::Diagnostics(path, None));
        }
        cx.notify();
    }

    fn on_backend(&mut self, event: &BackendEvent, cx: &mut Context<Self>) {
        let BackendEvent::Ide(event) = event else { return };
        crate::cucumber::files_changed(self, event, cx);
        match event {
            IdeEvent::Diagnostics { path, source, items } => {
                if is_gradle_script(path) {
                    return;
                }
                return self.publish(path.to_path_buf(), source, items.clone(), cx);
            }
            IdeEvent::LanguageServer { server, name, label, status, message } => {
                if matches!(status, ServerStatus::Missing | ServerStatus::Misconfigured) {
                    cx.emit(IntelEvent::Unavailable { name: name.clone(), status: *status, message: message.clone() });
                }
                let name = label.clone().unwrap_or_else(|| name.clone());
                let was = self.servers.insert(server.0, Server { name, status: *status, message: message.clone() });
                cx.emit(IntelEvent::Changed);
                if *status == ServerStatus::Ready && was.is_none_or(|s| s.status != ServerStatus::Ready) {
                    cx.emit(IntelEvent::Ready);
                }
            }
            IdeEvent::LanguageServerRemoved { server } => {
                self.servers.remove(&server.0);
                cx.emit(IntelEvent::Changed);
            }
            IdeEvent::LanguageServerWarning { name, message, install_tool } => {
                self.warnings.push(format!("{name}: {message}"));
                let (name, message, install_tool) = (name.clone(), message.clone(), install_tool.clone());
                cx.emit(IntelEvent::Warning { name, message, install_tool });
                cx.emit(IntelEvent::Changed);
            }
            IdeEvent::SettingsChanged { .. } => return self.reload_profile(cx),
            _ => return,
        }
        cx.notify();
    }

    /// Replaces what `source` reports for `path`: the host's producers, and checks the app runs itself.
    pub fn publish(&mut self, path: PathBuf, source: &str, items: Vec<ide_core::Diagnostic>, cx: &mut Context<Self>) {
        let by_source = self.diagnostics.entry(path.clone()).or_default();
        if items.is_empty() {
            if by_source.remove(source).is_none() && !by_source.is_empty() {
                return;
            }
        } else {
            by_source.insert(source.to_owned(), items);
        }
        if by_source.is_empty() {
            self.diagnostics.remove(&path);
            self.tally.remove(&path);
        } else {
            let tally = tally_of(&self.diagnostics_for(&path));
            self.tally.insert(path.clone(), tally);
        }
        cx.emit(IntelEvent::Diagnostics(path, Some(source.to_owned())));
        cx.notify();
    }

    /// Whether a language server named like `name` is starting or busy (indexing): its answers may miss things yet.
    pub fn is_busy(&self, name: &str) -> bool {
        self.servers
            .values()
            .any(|s| s.name.contains(name) && matches!(s.status, ServerStatus::Busy | ServerStatus::Starting))
    }

    pub fn diagnostics_for(&self, path: &Path) -> Vec<ide_core::Diagnostic> {
        let mut seen = std::collections::HashSet::new();
        self.reports(path).map(|(_, d)| d).filter(|d| seen.insert((d.range, d.severity, d.message.clone()))).collect()
    }

    pub(crate) fn producers(&self, path: &Path) -> impl Iterator<Item = &str> {
        self.diagnostics.get(path).into_iter().flat_map(|by| by.keys().map(String::as_str))
    }

    pub(crate) fn reports(&self, path: &Path) -> impl Iterator<Item = (&str, ide_core::Diagnostic)> {
        self.diagnostics
            .get(path)
            .into_iter()
            .flatten()
            .flat_map(|(source, items)| self.shown(source, items).into_iter().map(move |d| (source.as_str(), d)))
    }

    /// `items` reported under `source` as the inspection profile shows them.
    fn shown(&self, source: &str, items: &[ide_core::Diagnostic]) -> Vec<ide_core::Diagnostic> {
        if self.profile.is_empty() && crate::inspections::BUILTINS.iter().all(|b| b.producer != source) {
            return items.to_vec();
        }
        let mut out = Vec::with_capacity(items.len());
        let mut start = 0;
        // A source can carry several servers' diagnostics; each server is its own inspection.
        while start < items.len() {
            let producer = items[start].server.as_deref().unwrap_or(source);
            let end = items[start..]
                .iter()
                .position(|d| d.server.as_deref().unwrap_or(source) != producer)
                .map_or(items.len(), |n| start + n);
            out.extend(crate::inspections::apply(&self.profile, producer, &items[start..end]));
            start = end;
        }
        out
    }

    pub fn has_errors(&self, path: &Path) -> bool {
        self.tally.get(path).is_some_and(|t| t.0 > 0)
    }

    /// Every file with problems, in path order.
    pub fn files(&self) -> Vec<(PathBuf, Vec<ide_core::Diagnostic>)> {
        self.diagnostics.keys().map(|p| (p.clone(), self.diagnostics_for(p))).collect()
    }

    /// Errors and warnings over every file, each problem once.
    pub fn counts(&self) -> (usize, usize) {
        self.tally.values().fold((0, 0), |(e, w), t| (e + t.0, w + t.1))
    }

    /// One line per language server: its name and state.
    pub fn server_lines(&self) -> Vec<String> {
        if self.servers.is_empty() {
            return vec!["No language server is running".to_owned()];
        }
        self.servers.values().map(|s| server_text(&s.name, s.status, s.message.as_deref())).collect()
    }

    pub fn status_text(&self) -> String {
        let (errors, warnings) = self.counts();
        let servers: Vec<String> =
            self.servers.values().map(|s| server_text(&s.name, s.status, s.message.as_deref())).collect();
        let servers = if servers.is_empty() { "LSP: none".to_owned() } else { servers.join(", ") };
        let warned = self.warnings.last().map(|w| format!(" ({w})")).unwrap_or_default();
        format!("{errors} errors, {warnings} warnings | {servers}{warned}")
    }

    pub fn open(&mut self, path: PathBuf, pos: Option<Pos>, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::Open(path, pos));
    }

    pub fn reveal(&mut self, path: PathBuf, pos: Pos, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::Reveal(path, pos));
    }

    pub fn open_read_only(&mut self, path: PathBuf, pos: Option<Pos>, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::OpenReadOnly(path, pos));
    }

    pub fn quick_fixes(&mut self, path: PathBuf, at: Pos, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::QuickFixes(path, at));
    }

    pub fn rerun_usages(&mut self, path: PathBuf, at: Pos, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::Usages(path, at));
    }

    pub fn show(&mut self, tool: ToolId, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::Show(tool));
    }

    pub fn references(&mut self, title: String, locations: Vec<(PathBuf, ide_core::Range)>, cx: &mut Context<Self>) {
        self.references_from(title, locations, None, cx)
    }

    /// As `references`, from the caret at `origin`, which the result can be asked for again.
    pub fn references_from(
        &mut self,
        title: String,
        locations: Vec<(PathBuf, ide_core::Range)>,
        origin: Option<(PathBuf, Pos)>,
        cx: &mut Context<Self>,
    ) {
        self.references_classified(title, locations, origin, Vec::new(), cx)
    }

    /// As `references_from`, with the read or write access of each place (empty when there is none).
    pub fn references_classified(
        &mut self,
        title: String,
        locations: Vec<(PathBuf, ide_core::Range)>,
        origin: Option<(PathBuf, Pos)>,
        access: Vec<Option<ide_lsp::types::ReferenceAccess>>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(IntelEvent::References(title, locations, origin, access));
        cx.emit(IntelEvent::Show(ToolId::Search));
    }

    pub fn pick_items(&mut self, title: &str, items: Vec<crate::quick::Item>, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::PickItems(title.to_owned(), items));
    }

    pub fn pick(&mut self, title: &str, items: Vec<(String, PathBuf, Pos)>, cx: &mut Context<Self>) {
        cx.emit(IntelEvent::Pick(title.to_owned(), items));
    }
}

/// A row of a fixed list: the text of the target line, then file and line; the label is kept when the file is unreadable.
pub fn pick_item(label: &str, path: &Path, pos: Pos) -> crate::quick::Item {
    let line = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| t.lines().nth(pos.line as usize).map(|l| l.trim().to_owned()))
        .filter(|l| !l.is_empty());
    let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    crate::quick::Item {
        label: line.clone().unwrap_or_else(|| label.to_owned()),
        detail: if line.is_some() { format!("{name}:{}", pos.line + 1) } else { String::new() },
        path: path.to_path_buf(),
        pos: Some(pos),
        find: None,
        run: None,
        pinned: false,
    }
}

pub fn server_text(name: &str, status: ServerStatus, message: Option<&str>) -> String {
    let state = match status {
        ServerStatus::Starting => "starting",
        ServerStatus::Ready => "ready",
        ServerStatus::Busy => "busy",
        ServerStatus::Crashed => "crashed",
        ServerStatus::Stopped => "stopped",
        ServerStatus::Missing => "missing",
        ServerStatus::Misconfigured => "misconfigured",
    };
    match message.filter(|m| !m.is_empty() && !matches!(status, ServerStatus::Ready | ServerStatus::Busy)) {
        Some(message) => format!("{name}: {state} ({message})"),
        None => format!("{name}: {state}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Path, PathBuf, Pos, Rope, ServerStatus, Severity, diags_in, include_span, is_c_family, offset_of, path_of,
        pick_item, pos_at, server_text, shift, uri_of,
    };

    #[test]
    fn the_path_of_an_include_line_is_its_link() {
        let line = "#include \"geo/lib.h\" // the shapes";
        assert_eq!(include_span(line).map(|r| &line[r]), Some("\"geo/lib.h\""));
        let line = "  #  include_next <vector>";
        assert_eq!(include_span(line).map(|r| &line[r]), Some("<vector>"));
        assert_eq!(include_span("#import <Foundation/Foundation.h>").map(|r| r.len()), Some(25));
        assert_eq!(include_span("#define INCLUDE \"x\""), None);
        assert_eq!(include_span("#include MACRO_HEADER"), None);
        assert!(is_c_family(Path::new("a/lib.hpp")) && !is_c_family(Path::new("a/lib.rs")));
    }

    #[test]
    fn a_picked_row_shows_the_line_and_the_file_not_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shapes.rs");
        std::fs::write(&file, "mod a;\n    impl Shape for Circle {\n").unwrap();
        let item = pick_item("/full/path:2", &file, Pos::new(1, 4));
        assert_eq!((item.label.as_str(), item.detail.as_str()), ("impl Shape for Circle {", "shapes.rs:2"));
        assert_eq!(pick_item("kept", &dir.path().join("none.rs"), Pos::new(0, 0)).label, "kept");
    }

    #[test]
    fn positions_count_utf16_units() {
        let text = Rope::from("a\u{1F600}b\n\u{1F600}x");
        let b = "a\u{1F600}".len();
        assert_eq!(pos_at(&text, b), Pos::new(0, 3));
        assert_eq!(offset_of(&text, Pos::new(0, 3)), b);
        let x = "a\u{1F600}b\n\u{1F600}".len();
        assert_eq!(pos_at(&text, x), Pos::new(1, 2));
        assert_eq!(offset_of(&text, Pos::new(1, 2)), x);
        assert_eq!(offset_of(&text, Pos::new(1, 99)), text.len());
        assert_eq!(offset_of(&text, Pos::new(9, 0)), "a\u{1F600}b\n".len());
        // The middle of a surrogate pair rounds up to the end of the character.
        assert_eq!(offset_of(&text, Pos::new(0, 2)), b);
    }

    #[test]
    fn parentheses_follow_the_setting() {
        let item = ide_lsp::types::CompletionItem {
            label: "len".into(),
            label_detail: None,
            label_description: None,
            detail: Some("fn(&self) -> usize".into()),
            kind: Some(ide_lsp::types::CompletionKind::Method),
            documentation: None,
            sort_text: None,
            filter_text: None,
            preselect: false,
            deprecated: false,
            insert_text: "len".into(),
            is_snippet: false,
            replace_range: None,
            replace_range_tab: None,
            additional_edits: Vec::new(),
            commit_characters: Vec::new(),
            command: None,
            data: None,
            server: ide_core::ServerId(0),
            distance: None,
        };
        let text = Rope::from("x.le");
        assert_eq!(super::insertion(&item, &text, 4, true).1.text, "len()");
        assert_eq!(super::insertion(&item, &text, 4, false).1.text, "len");
    }

    #[test]
    fn hover_carries_the_diagnostics() {
        let md = lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value: "fn f()".into(),
            }),
            range: None,
        };
        let text = |h: Option<lsp_types::Hover>| match h.unwrap().contents {
            lsp_types::HoverContents::Markup(m) => m.value,
            _ => unreachable!(),
        };
        assert_eq!(text(super::with_diagnostics(Some(md.clone()), &["bad".into()])), "bad\n\n---\n\nfn f()");
        assert_eq!(text(super::with_diagnostics(None, &["bad".into(), "worse".into()])), "bad\n\nworse");
        assert!(super::with_diagnostics(None, &[]).is_none());
    }

    fn bare(label: &str) -> ide_lsp::types::CompletionItem {
        ide_lsp::types::CompletionItem {
            label: label.into(),
            label_detail: None,
            label_description: None,
            detail: None,
            kind: None,
            documentation: None,
            sort_text: None,
            filter_text: None,
            preselect: false,
            deprecated: false,
            insert_text: label.into(),
            is_snippet: false,
            replace_range: None,
            replace_range_tab: None,
            additional_edits: Vec::new(),
            commit_characters: Vec::new(),
            command: None,
            data: None,
            server: ide_core::ServerId(0),
            distance: None,
        }
    }

    #[test]
    fn equal_matches_go_by_the_servers_rank_then_the_nearest_declaration() {
        use ide_lsp::types::CompletionKind::{Function, Variable};
        let item = |label: &str, sort: Option<&str>, distance, kind| ide_lsp::types::CompletionItem {
            sort_text: sort.map(Into::into),
            distance,
            kind: Some(kind),
            ..bare(label)
        };
        let ranked = |items: Vec<ide_lsp::types::CompletionItem>| {
            let items = items.into_iter().map(|i| (0, "va".to_owned(), i)).collect();
            super::rank(items).into_iter().map(|i| i.label).collect::<Vec<_>>()
        };
        // basedpyright: one bucket for all names, a later one for the library's.
        let python = vec![
            item("value_far", Some("12.9999.value_far"), Some(90), Variable),
            item("vars", Some("15.9999.vars"), Some(0), Function),
            item("value_unknown", Some("12.9999.value_unknown"), None, Variable),
            item("value_near", Some("12.9999.value_near"), Some(2), Variable),
        ];
        assert_eq!(ranked(python), ["value_near", "value_far", "value_unknown", "vars"]);
        // rust-analyzer's own ranking stays; without one, values go before callables.
        let rust =
            vec![item("vac", Some("7fffffff"), Some(1), Variable), item("vab", Some("7ffffff2"), None, Function)];
        assert_eq!(ranked(rust), ["vab", "vac"]);
        assert_eq!(ranked(vec![item("vaa", None, None, Function), item("vab", None, None, Variable)]), ["vab", "vaa"]);
    }

    #[test]
    fn matched_letters_are_found_behind_the_trigger_dot() {
        let item = |label: &str| lsp_types::CompletionItem { label: label.into(), ..Default::default() };
        assert_eq!(super::highlight(".ti", &item("time")), vec![0..2]);
        assert_eq!(super::highlight("date.ti", &item("time")), vec![0..2]);
        assert_eq!(super::highlight(".ti", &item("timezoneOffset")), vec![0..2]);
        assert_eq!(super::highlight(".gY", &item("getYear")), vec![0..1, 3..4]);
        assert!(super::highlight(".", &item("time")).is_empty());
    }

    #[test]
    fn every_completion_kind_but_the_keyword_has_an_icon() {
        use lsp_types::CompletionItemKind as K;
        for n in 1..=25 {
            let kind: K = serde_json::from_value(n.into()).unwrap();
            let name = super::kind_icon_name(kind);
            assert_eq!(name.is_empty(), kind == K::KEYWORD, "{kind:?}");
            assert!(name.is_empty() || crate::icons::known(name), "{kind:?} -> {name}");
        }
    }

    #[test]
    fn a_row_without_a_kind_gets_a_function_or_variable_icon() {
        let mut call = bare("rangeTo");
        call.label_detail = Some("(that: Date)".into());
        let mut plain = bare("x");
        plain.detail = Some("ClosedRange<Date>".into());
        assert_eq!(
            super::lsp_item(&call, &Rope::from("a."), 2, 0, true).kind,
            Some(lsp_types::CompletionItemKind::FUNCTION)
        );
        assert_eq!(
            super::lsp_item(&plain, &Rope::from("a."), 2, 0, true).kind,
            Some(lsp_types::CompletionItemKind::VARIABLE)
        );
        let mut kinded = bare("k");
        kinded.kind = Some(ide_lsp::types::CompletionKind::Class);
        assert_eq!(
            super::lsp_item(&kinded, &Rope::from("a."), 2, 0, true).kind,
            Some(lsp_types::CompletionItemKind::CLASS)
        );
    }

    #[test]
    fn identical_items_are_listed_once() {
        let mut one = bare("takeIf");
        one.detail = Some("(predicate: (T) -> Boolean): T?".into());
        let mut other = one.clone();
        other.detail = None;
        let mut items = vec![one.clone(), one.clone(), other];
        super::without_duplicates(&mut items);
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn namesakes_with_distinct_resolve_data_keep_their_order() {
        let mut first = bare("Button");
        first.data = Some(serde_json::json!({"module": "mod_one"}));
        let mut second = first.clone();
        second.data = Some(serde_json::json!({"module": "mod_two"}));
        let mut items = vec![first.clone(), first.clone(), second.clone()];
        super::without_duplicates(&mut items);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].data, first.data);
        assert_eq!(items[1].data, second.data);
    }

    #[test]
    fn completion_items_keep_kind_documentation_and_commit_characters() {
        let item = ide_lsp::types::CompletionItem {
            label: "len".into(),
            label_detail: None,
            label_description: None,
            detail: Some("fn() -> usize".into()),
            kind: Some(ide_lsp::types::CompletionKind::Method),
            documentation: Some(ide_lsp::types::Markup { kind: "markdown".into(), value: "Length.".into() }),
            sort_text: None,
            filter_text: None,
            preselect: false,
            deprecated: true,
            insert_text: "len".into(),
            is_snippet: false,
            replace_range: None,
            replace_range_tab: None,
            additional_edits: Vec::new(),
            commit_characters: vec![".".into()],
            command: None,
            data: None,
            server: ide_core::ServerId(0),
            distance: None,
        };
        let got = super::lsp_item(&item, &Rope::from("x.le"), 4, 0, true);
        assert_eq!(got.kind, Some(lsp_types::CompletionItemKind::METHOD));
        assert_eq!(got.deprecated, Some(true));
        assert_eq!(got.commit_characters, Some(vec![".".to_owned()]));
        let Some(lsp_types::Documentation::MarkupContent(doc)) = got.documentation else { panic!("no documentation") };
        assert_eq!(doc.value, "```\nfn() -> usize\n```\n\nLength.");
    }

    #[test]
    fn uris_round_trip() {
        let path = PathBuf::from("/tmp/my dir/\u{43F}\u{440}#1.rs");
        let uri = uri_of(&path).unwrap();
        assert_eq!(uri.as_str(), "file:///tmp/my%20dir/%D0%BF%D1%80%231.rs");
        assert_eq!(path_of(&uri), path);
    }

    /// The files of a Windows host, seen from another system: Go to Definition opens them.
    #[cfg(not(windows))]
    #[test]
    fn paths_of_a_windows_host_round_trip() {
        let path = Path::new("C:/src/my app/a.rs");
        let uri = uri_of(path).unwrap();
        assert_eq!(uri.as_str(), "file:///C:/src/my%20app/a.rs");
        assert_eq!(path_of(&uri), path);
    }

    /// A drive or a share survives the round trip: Go to Definition with one target opens it.
    #[cfg(windows)]
    #[test]
    fn windows_paths_round_trip() {
        for (path, uri) in
            [(r"C:\p\a b.rs", "file:///C:/p/a%20b.rs"), (r"\\server\share\p\a.rs", "file://server/share/p/a.rs")]
        {
            let got = uri_of(Path::new(path)).unwrap();
            assert_eq!(got.as_str(), uri);
            assert_eq!(path_of(&got), Path::new(path));
        }
    }

    #[test]
    fn ranges_follow_edits() {
        // "abc" -> "aXbc": an insert at 1
        assert_eq!(shift(3..5, 1, 1, 2), 4..6);
        assert_eq!(shift(0..1, 1, 1, 2), 0..1);
        assert_eq!(shift(0..5, 1, 1, 2), 0..6);
        // a deletion over the end of the range
        assert_eq!(shift(2..6, 4, 8, 4), 2..4);
        assert_eq!(shift(10..12, 4, 8, 4), 6..8);
    }

    #[test]
    fn diagnostics_become_byte_ranges() {
        let text = Rope::from("\u{1F600}x\ny");
        let d = |l, c, l2, c2| ide_core::Diagnostic {
            range: ide_core::Range::new(Pos::new(l, c), Pos::new(l2, c2)),
            severity: Severity::Error,
            message: "m".into(),
            source: None,
            code: None,
            unnecessary: false,
            deprecated: false,
            server: None,
        };
        let got = diags_in(&text, &[d(1, 0, 1, 0), d(0, 2, 0, 3)]);
        assert_eq!(got.iter().map(|d| d.range.clone()).collect::<Vec<_>>(), [4..5, 6..7]);
    }

    #[test]
    fn server_state_is_spelled_out() {
        assert_eq!(server_text("rust-analyzer", ServerStatus::Ready, Some("x")), "rust-analyzer: ready");
        assert_eq!(
            server_text("gopls", ServerStatus::Missing, Some("not installed")),
            "gopls: missing (not installed)"
        );
        assert_eq!(server_text("a", ServerStatus::Starting, None), "a: starting");
    }
}
