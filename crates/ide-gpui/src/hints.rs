//! Language-service extras around the editor that only need the kit's public API: semantic tokens,
//! quick fixes with their lightbulb, and parameter info. `lsp.rs` stays the request layer.
//!
//! Every request waits for its debounce, then for DocSync (`Provider::ask`), and its answer is
//! dropped when the text or the caret moved on meanwhile. Edits never wait for an answer.

use crate::editor::DocView;
use crate::lsp::{Provider, Slot, offset_of, pos_at, utf16_to_byte};
use gpui_kit::component::input::{
    CodeActionProvider, DocumentRangeSemanticTokensProvider, EditorState, InlayHint, Rope, RopeExt as _,
};
use gpui_kit::*;
use ide_core::Pos;
use ide_lsp::types::{GotoKind, SignatureHelp};
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

/// Colours of the popups and the lightbulb, from the shared palette.
pub struct Look {
    pub bulb: Hsla,
    pub popup: Hsla,
    pub popup_text: Hsla,
    pub border: Hsla,
}

impl Look {
    pub fn of(cx: &App) -> Self {
        let p = crate::theme::palette(cx);
        Self { bulb: p.warning, popup: p.popup, popup_text: p.fg, border: p.border_popup }
    }
}

const BULB_SIZE: f32 = 16.;
const BULB_INSET: f32 = 4.;
/// The bulb of a line whose text starts at the left edge sits in the gutter, this far before the text.
const BULB_GUTTER: f32 = 20.;
/// Leading columns a line needs to leave room for the bulb in front of its text.
const BULB_COLUMNS: usize = 3;

/// The line the bulb is drawn on and whether it hangs in the gutter: the caret line, the one below or the one above, whichever
/// starts its text far enough in (or is blank); the gutter when none does (`bulbLine`, editor/lsp/intentions.ts).
pub fn bulb_line(text: &Rope, row: usize) -> (usize, bool) {
    let free = |n: usize| {
        if n >= text.lines_len() {
            return false;
        }
        let line = text.slice(text.line_start_offset(n)..text.line_end_offset(n)).to_string();
        line.trim().is_empty() || line.chars().count() - line.trim_start().chars().count() >= BULB_COLUMNS
    };
    [Some(row), Some(row + 1), row.checked_sub(1)]
        .into_iter()
        .flatten()
        .find(|&n| free(n))
        .map_or((row, true), |n| (n, false))
}

/// Debounce of the semantic overlay on top of the kit's own 100 ms (web: 600 ms).
const SEMANTIC_DELAY: Duration = Duration::from_millis(500);
pub const INLAY_DELAY: Duration = Duration::from_millis(400);
const INLAY_RETRY: Duration = Duration::from_secs(2);
pub const INLAY_RETRIES: u32 = 5;
const INLAY_LINES: u32 = 3000;
/// The longest hint shown in full; longer ones end in an ellipsis (web: 50).
const INLAY_MAX: usize = 50;
/// Quick documentation delay (web: `hoverTime`, default 500 ms).
const HOVER_DELAY: Duration = Duration::from_millis(500);
const BULB_DELAY: Duration = Duration::from_millis(500);
const SIGNATURE_DELAY: Duration = Duration::from_millis(120);

pub(crate) const TOKEN_TYPES: [&str; 12] = [
    "keyword",
    "comment",
    "string",
    "number",
    "operator",
    "type",
    "function",
    "property",
    "variable",
    "constant",
    "function.call",
    // clangd's inactive preprocessor branches (`comment` tokens in C-family files), greyed out as CLion does.
    "comment.inactive",
];

pub(crate) fn token_name(lsp_type: &str, declaration: bool, c_family: bool) -> Option<usize> {
    let name = match lsp_type {
        "keyword" | "modifier" => "keyword",
        "comment" if c_family => "comment.inactive",
        "comment" => "comment",
        "string" | "regexp" => "string",
        "number" => "number",
        "operator" => "operator",
        "class" | "struct" | "enum" | "interface" | "type" | "typeParameter" | "namespace" | "builtinType"
        | "decorator" => "type",
        "function" | "method" if declaration => "function",
        "function" | "method" | "macro" => "function.call",
        "property" | "field" => "property",
        "variable" | "parameter" | "selfKeyword" => "variable",
        "enumMember" => "constant",
        _ => return None,
    };
    TOKEN_TYPES.iter().position(|t| *t == name)
}

/// The modifier bits of the legend that mark a declaration.
pub(crate) fn declaration_mask(modifiers: &[String]) -> u32 {
    modifiers
        .iter()
        .enumerate()
        .filter(|(_, m)| matches!(m.as_str(), "declaration" | "definition"))
        .fold(0, |mask, (i, _)| mask | 1 << i)
}

/// Host tokens (absolute `[line, utf16 col, utf16 len, type, modifiers]`) as the kit's delta encoding in
/// character columns. `line` yields the text of a line; in a C-family file `comment` tokens are inactive code.
pub fn delta_tokens(
    data: &[u32],
    types: &[String],
    modifiers: &[String],
    c_family: bool,
    line: impl Fn(u32) -> String,
) -> Vec<lsp_types::SemanticToken> {
    let declares = declaration_mask(modifiers);
    let (mut out, mut prev) = (Vec::with_capacity(data.len() / 5), (0u32, 0u32));
    let mut cached: Option<(u32, String)> = None;
    for t in data.as_chunks::<5>().0 {
        let Some(kind) = types.get(t[3] as usize).and_then(|n| token_name(n, t[4] & declares != 0, c_family)) else {
            continue;
        };
        if cached.as_ref().is_none_or(|(l, _)| *l != t[0]) {
            cached = Some((t[0], line(t[0])));
        }
        let text = &cached.as_ref().expect("set above").1;
        let chars = |units: u32| text[..utf16_to_byte(text, units)].chars().count() as u32;
        let (start, end) = (chars(t[1]), chars(t[1] + t[2]));
        if end <= start {
            continue;
        }
        let (dl, ds) = if t[0] == prev.0 { (0, start.saturating_sub(prev.1)) } else { (t[0] - prev.0, start) };
        out.push(lsp_types::SemanticToken {
            delta_line: dl,
            delta_start: ds,
            length: end - start,
            token_type: kind as u32,
            token_modifiers_bitset: 0,
        });
        prev = (t[0], start);
    }
    out
}

pub struct Semantic {
    provider: Rc<Provider>,
    slot: Slot,
    answer: crate::tokeninfo::Answer,
}

impl DocumentRangeSemanticTokensProvider for Semantic {
    fn legend(&self) -> lsp_types::SemanticTokensLegend {
        lsp_types::SemanticTokensLegend {
            token_types: TOKEN_TYPES.iter().map(|t| lsp_types::SemanticTokenType::new(t)).collect(),
            token_modifiers: Vec::new(),
        }
    }

    fn semantic_tokens(
        &self,
        text: &Rope,
        _: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<lsp_types::SemanticTokens>> {
        let (provider, slot, text) = (self.provider.clone(), self.slot.clone(), text.clone());
        let answer = self.answer.clone();
        let c_family = provider.is_c_family(cx);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(SEMANTIC_DELAY).await;
            let len = text.len();
            let ask = cx.update(|cx| {
                provider.ask(&slot, len, cx, |host, w, _, doc| async move {
                    ide_host::ops::lsp::lsp_semantic_tokens(&host, &w, doc).await
                })
            });
            let tokens = match ask.await {
                Ok(tokens) => tokens,
                Err(e) => {
                    let failure = match e.downcast_ref::<ide_core::IdeError>() {
                        Some(f) => f.clone(),
                        None => ide_core::IdeError::internal(e.to_string()),
                    };
                    cx.update(|cx| {
                        let view = provider.view().upgrade();
                        // A request cancelled for the same text was not superseded by an edit: nothing newer will answer.
                        let current = view.as_ref().is_some_and(|v| *v.read(cx).state.read(cx).text() == text);
                        if failure.kind != ide_core::error::ErrorKind::Cancelled || current {
                            let last = crate::tokeninfo::Last { text, answer: Err(failure), servers: Vec::new() };
                            crate::tokeninfo::publish(&answer, view, last, cx);
                        }
                    });
                    return Err(e);
                }
            };
            let (data, tokens, text) = cx
                .background_spawn(async move {
                    let line = |l: u32| {
                        let row = (l as usize).min(text.lines_len().saturating_sub(1));
                        text.slice(text.line_start_offset(row)..text.line_end_offset(row)).to_string()
                    };
                    let data = tokens.as_ref().map_or_else(Vec::new, |t| {
                        delta_tokens(&t.data, &t.token_types, &t.token_modifiers, c_family, line)
                    });
                    (data, tokens, text)
                })
                .await;
            let last = crate::tokeninfo::Last { text, answer: Ok(tokens), servers: Vec::new() };
            cx.update(|cx| crate::tokeninfo::publish(&answer, provider.view().upgrade(), last, cx));
            Ok(lsp_types::SemanticTokens { result_id: None, data })
        })
    }
}

/// What the Generate and Refactor items of the text menu keep of the server's actions (`generate.ts`, `catalog.ts`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Only {
    Generate,
    Refactor,
    Move,
    Variable,
    Constant,
    Method,
    Inline,
    Signature,
    Interface,
    TypeAlias,
    Parameter,
    Field,
}

static GENERATE_TITLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)^(generate|implement|override|declare missing methods\b|declare implicit (copy|move)\b|add (test for\b|methods to .+ implement\b|missing|derive|impl|getter|setter|constructor)|create (constructor|getter|setter)|define constructor\b|(add|remove) struct tags$)",
    )
    .expect("a valid pattern")
});

impl Only {
    /// The kinds to ask for: the servers answer `refactor` itself with all refactorings; generate actions are found by title.
    fn kinds(self) -> Vec<String> {
        if self == Only::Generate { Vec::new() } else { vec!["refactor".into()] }
    }

    fn keeps(self, a: &ide_lsp::types::CodeAction) -> bool {
        let kind = a.kind.as_deref().unwrap_or("");
        let under = |k: &str| kind == k || kind.strip_prefix(k).is_some_and(|r| r.starts_with('.'));
        let generic = kind == "refactor" || under("refactor.rewrite");
        let title = a.title.to_lowercase();
        let named = |re: &str| regex::Regex::new(re).is_ok_and(|re| re.is_match(&title));
        match self {
            Only::Generate => {
                kind == "source.addTest"
                    || under("source.generate")
                    || under("refactor.rewrite.fillStruct")
                    || GENERATE_TITLE.is_match(&a.title)
            }
            Only::Refactor => under("refactor"),
            Only::Move => under("refactor.move") || (generic && title.starts_with("move")),
            Only::Signature => {
                under("refactor")
                    && (kind.contains("signature") || named(r"\bchange signature\b|\breorder (parameters|arguments)\b"))
            }
            Only::Interface => under("refactor") && named(r"^extract to interface$"),
            Only::Parameter => {
                under("refactor") && (kind.contains("parameter") || named(r"^(introduce|extract)( to)? parameter\b"))
            }
            Only::Field => {
                under("refactor")
                    && (kind.ends_with(".field") || named(r"^(introduce|extract)( to)? (field|property)\b"))
            }
            Only::TypeAlias => under("refactor") && named(r"^extract to (type alias|typedef)$"),
            Only::Inline => under("refactor.inline") || (generic && title.starts_with("inline")),
            Only::Variable | Only::Constant | Only::Method => {
                let extract = under("refactor.extract") || (generic && named(r"^(extract|introduce)\b"));
                let what = format!("{} {title}", kind.strip_prefix("refactor.extract").unwrap_or(""));
                let method = what.contains("function") || what.contains("method");
                let constant = !method && (what.contains("constant") || what.contains("static"));
                extract
                    && match self {
                        Only::Method => method,
                        Only::Constant => constant,
                        _ => {
                            !method
                                && !constant
                                && (what.contains("variable") || what.contains("local") || what.contains("let"))
                        }
                    }
            }
        }
    }
}

/// Quick fixes and refactorings for the caret, shown by the kit's action menu (alt-enter).
pub struct Fixes {
    provider: Rc<Provider>,
    slot: Slot,
    cache: Rc<RefCell<Vec<ide_lsp::types::CodeAction>>>,
    /// The `Cargo.toml` version updates of the last list.
    updates: Rc<RefCell<Vec<crate::manifest::Outdated>>>,
    /// The Rust derives of the last list.
    derives: Rc<RefCell<Vec<crate::derive::Derive>>>,
}

impl Fixes {
    /// Quick fixes first, preferred ones before the rest, disabled ones left out.
    pub fn order(mut actions: Vec<ide_lsp::types::CodeAction>) -> Vec<ide_lsp::types::CodeAction> {
        actions.retain(|a| a.disabled_reason.is_none());
        let rank = |a: &ide_lsp::types::CodeAction| {
            (!a.kind.as_deref().is_some_and(|k| k.starts_with("quickfix")), !a.is_preferred)
        };
        actions.sort_by_key(rank);
        actions
    }
}

fn action_icon(action: &lsp_types::CodeAction, cx: &App) -> gpui::AnyElement {
    let fix = action.kind.as_ref().is_some_and(|k| k.as_str().starts_with("quickfix"));
    crate::icons::icon(if fix { "bulb-fix" } else { "bulb" }, crate::theme::metrics::ICON, cx)
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        "host".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().clone();
        let only = self.provider.only.take();
        let updates = match only {
            None if !self.provider.outdated.borrow().items.is_empty() => {
                crate::manifest::fixes_at(&self.provider, &text.to_string(), range.clone())
            }
            _ => Vec::new(),
        };
        // Generate lists every derive the item lacks, Alt+Enter only `Debug`.
        let derives = match only {
            Some(Only::Generate) | None if self.provider.rust.get() => {
                let mut found = crate::derive::derives_at(&text.to_string(), range.start);
                found.retain(|d| only.is_some() || d.name == "Debug");
                found
            }
            _ => Vec::new(),
        };
        // The IDE's own C / C++ rows come first: the generators of Generate, the fixes of its own problems.
        let cpp =
            self.provider.cpp.borrow_mut().rows(&text, range.clone(), only == Some(Only::Generate), only.is_none());
        let range = ide_core::Range::new(pos_at(&text, range.start), pos_at(&text, range.end));
        let kinds = only.map(Only::kinds).unwrap_or_default();
        // Java's Generate entries open the member chooser instead of jdtls' generate-everything actions.
        let native = only == Some(Only::Generate)
            && self.provider.view().upgrade().is_some_and(|v| v.read(cx).language == "java");
        let ask = self.provider.ask(&self.slot, text.len(), cx, move |host, w, _, doc| async move {
            let found = ide_host::ops::lsp::lsp_code_actions(&host, &w, doc, range, kinds).await;
            let suppress = match ide_host::ops::doc::doc_snapshot(&host, &w, doc).await {
                Ok(snap) => crate::golint::suppress_actions(&snap.path, &snap.text, range, Some(snap.version as i32)),
                Err(_) => Vec::new(),
            };
            match found {
                Ok(actions) => Ok(actions.into_iter().chain(suppress).collect()),
                // golangci-lint's issues need no language server.
                Err(_) if !suppress.is_empty() => Ok(suppress),
                Err(e) => Err(e),
            }
        });
        let (cache, updates_cache, derives_cache) = (self.cache.clone(), self.updates.clone(), self.derives.clone());
        cx.spawn(async move |_| {
            let cpp: Vec<lsp_types::CodeAction> = cpp
                .into_iter()
                .enumerate()
                .map(|(i, (title, fix))| lsp_types::CodeAction {
                    title,
                    kind: Some(if fix { lsp_types::CodeActionKind::QUICKFIX } else { "source.generate".into() }),
                    is_preferred: Some(fix && i == 0),
                    ..Default::default()
                })
                .collect();
            let mut actions = match ask.await {
                Ok(actions) => Self::order(actions),
                Err(_) if !updates.is_empty() || !derives.is_empty() || !cpp.is_empty() => Vec::new(),
                Err(e) => return Err(e),
            };
            if let Some(only) = only {
                actions.retain(|a| only.keeps(a) && !(native && crate::memberchooser::replaced(&a.title)));
            }
            *cache.borrow_mut() = actions.clone();
            let local = updates.iter().map(|u| lsp_types::CodeAction {
                title: crate::manifest::title(u),
                kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                is_preferred: Some(true),
                ..Default::default()
            });
            let local: Vec<_> = local.collect();
            *updates_cache.borrow_mut() = updates;
            let derived: Vec<_> = derives
                .iter()
                .map(|d| lsp_types::CodeAction {
                    title: crate::derive::title(d.name),
                    kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
                    ..Default::default()
                })
                .collect();
            *derives_cache.borrow_mut() = derives;
            let listed = actions.iter().map(|a| lsp_types::CodeAction {
                title: a.title.clone(),
                kind: a.kind.clone().map(lsp_types::CodeActionKind::from),
                is_preferred: Some(a.is_preferred),
                ..Default::default()
            });
            let first = if native { crate::memberchooser::generate_entries() } else { Vec::new() };
            Ok(first.into_iter().chain(cpp).chain(local).chain(listed).chain(derived).collect())
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        if let Some(local) = self.provider.cpp.borrow().listed(&action.title) {
            let view = self.provider.view();
            // The kit calls this inside `state.update`; the tab acts once it is free.
            window.defer(cx, move |window, cx| {
                view.update(cx, |v, cx| crate::cppcode::run(v, local, window, cx)).ok();
            });
            return Task::ready(Ok(()));
        }
        if let Some(what) = crate::memberchooser::entry(&action) {
            // The kit calls this inside `state.update`: the chooser opens once that is over.
            let view = self.provider.view();
            window.defer(cx, move |window, cx| {
                view.update(cx, |v, cx| v.start_generate(what, window, cx)).ok();
            });
            return Task::ready(Ok(()));
        }
        let update = self.updates.borrow().iter().find(|u| crate::manifest::title(u) == action.title).cloned();
        if let Some(update) = update {
            // The kit calls this inside `state.update`: the edit waits until that is over.
            return window.spawn(cx, async move |cx| {
                cx.update(|window, cx| crate::manifest::apply(&update, &state, window, cx))?;
                Ok(())
            });
        }
        let derive = self.derives.borrow().iter().find(|d| crate::derive::title(d.name) == action.title).cloned();
        if let Some(derive) = derive {
            return window.spawn(cx, async move |cx| {
                cx.update(|window, cx| crate::derive::apply(&derive, &state, window, cx))?;
                Ok(())
            });
        }
        let wanted = self.cache.borrow().iter().find(|a| a.title == action.title).cloned();
        let Some(wanted) = wanted else { return Task::ready(Ok(())) };
        let (provider, slot) = (self.provider.clone(), self.slot.clone());
        if let Some(command) = crate::tsmove::needs_target(wanted.command.as_ref()) {
            // The kit calls this inside `state.update`: the chooser opens once that is over.
            window.defer(cx, move |window, cx| {
                let len = state.read(cx).text().len();
                crate::tsmove::choose(provider, slot, len, command, window, cx);
            });
            return Task::ready(Ok(()));
        }
        // An extraction's new name is renamed in place once the server's edit is in, as IDEA does.
        let naming = [Only::Variable, Only::Constant, Only::Method].into_iter().any(|o| o.keeps(&wanted));
        let view = self.provider.view();
        let suppressed = crate::golint::suppressing(&wanted);
        // The kit calls this inside `state.update`, so the state is read only once the task runs.
        cx.spawn(async move |cx| {
            let (ask, before) = cx.update(|cx| {
                let text = state.read(cx).text();
                let (len, before) = (text.len(), naming.then(|| text.to_string()));
                let ask = provider.ask(&slot, len, cx, move |host, w, _, doc| async move {
                    ide_host::ops::lsp::lsp_apply_code_action(&host, &w, doc, wanted).await
                });
                (ask, before)
            });
            ask.await?;
            // The `//nolint` comment silences the issue: it leaves Problems and the editor until the next run.
            if let Some((path, items)) = suppressed.map(|(path, d)| crate::golint::forget(&path, &d)) {
                cx.update(|cx| provider.publish(path, crate::golint::SOURCE, items, cx));
            }
            let Some(before) = before else { return Ok(()) };
            // The edit reaches the editor through the host's sync, possibly in more than one step.
            for _ in 0..75 {
                if cx.update(|cx| *state.read(cx).text() != before) {
                    break;
                }
                cx.background_executor().timer(std::time::Duration::from_millis(20)).await;
            }
            cx.background_executor().timer(std::time::Duration::from_millis(30)).await;
            view.update(cx, |v, cx| crate::introduce::rename_introduced(v, &before, cx)).ok();
            Ok(())
        })
    }
}

/// The signature popup that is open: the answer and the text it was asked on.
struct Shown {
    help: SignatureHelp,
}

/// Per-tab state of the extras; ticked from the tab's render, which runs after every caret or text change.
pub struct Hints {
    seen: (usize, usize),
    bulb: Rc<Cell<Option<usize>>>,
    /// Where the bulb was painted last, for the click.
    bulb_at: Rc<Cell<Option<Bounds<Pixels>>>>,
    bulb_slot: Slot,
    bulb_task: Option<Task<()>>,
    sig_slot: Slot,
    sig_task: Option<Task<()>>,
    inlay_slot: Slot,
    inlay_task: Option<Task<()>>,
    answer: crate::tokeninfo::Answer,
    /// The last answer of the language server and the values of a stopped debug session; both share the kit's one slot.
    lsp: Vec<InlayHint>,
    values: Vec<InlayHint>,
    shown: Option<Shown>,
}

/// Whether Settings › Editor › Inlay Hints shows hints of `kind` (`editor.inlayHints` and the kinds under it).
pub fn shown(editor: &ide_core::settings::EditorSettings, kind: ide_lsp::types::InlayKind) -> bool {
    use ide_lsp::types::InlayKind;
    editor.inlay_hints
        && match kind {
            InlayKind::Type => editor.inlay.types,
            InlayKind::Parameter => editor.inlay.parameters,
            InlayKind::Other => editor.inlay.other,
            InlayKind::ClosingLabel => editor.inlay.closing_labels,
        }
}

/// The lines around `row`; the end never passes the document, rust-analyzer rejects such a range.
fn inlay_range(text: &Rope, row: u32) -> ide_core::Range {
    let end = if row.saturating_add(INLAY_LINES) >= text.lines_len().saturating_sub(1) as u32 {
        crate::lsp::pos_at(text, text.len())
    } else {
        Pos::new(row + INLAY_LINES, 0)
    };
    ide_core::Range::new(Pos::new(row.saturating_sub(INLAY_LINES), 0), end)
}

fn shorten(label: &str) -> String {
    if label.chars().count() <= INLAY_MAX {
        return label.to_owned();
    }
    label.chars().take(INLAY_MAX - 1).chain(std::iter::once('\u{2026}')).collect()
}

impl Default for Hints {
    fn default() -> Self {
        Self::new()
    }
}

impl Hints {
    pub fn new() -> Self {
        Self {
            seen: (usize::MAX, usize::MAX),
            bulb: Rc::default(),
            bulb_at: Rc::default(),
            bulb_slot: Slot::default(),
            bulb_task: None,
            sig_slot: Slot::default(),
            sig_task: None,
            inlay_slot: Slot::default(),
            inlay_task: None,
            answer: Rc::default(),
            lsp: Vec::new(),
            values: Vec::new(),
            shown: None,
        }
    }

    /// The server's last semantic tokens, as the inspector reads them.
    pub fn answer(&self) -> crate::tokeninfo::Answer {
        self.answer.clone()
    }

    pub fn bulb_row(&self) -> Rc<Cell<Option<usize>>> {
        self.bulb.clone()
    }

    pub fn bulb_bounds(&self) -> Option<Bounds<Pixels>> {
        self.bulb_at.get()
    }

    /// Whether `position` is on the painted bulb.
    pub fn on_bulb(&self, position: Point<Pixels>) -> bool {
        self.bulb_at.get().is_some_and(|b| b.contains(&position))
    }

    /// The bulb, painted over the editor: at the start of the text of the caret line, as the web does.
    pub fn paint_bulb(&self, state: &Entity<EditorState>, cx: &App) -> impl IntoElement {
        let (state, row, at) = (state.clone(), self.bulb.clone(), self.bulb_at.clone());
        let color = Look::of(cx).bulb;
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                at.set(None);
                let Some(row) = row.get() else { return };
                let s = state.read(cx);
                let text = s.text();
                let (line, in_gutter) = bulb_line(text, row);
                let start = text.line_start_offset(line);
                let Some(b) = s.range_to_bounds(&(start..start)) else { return };
                let side = px(BULB_SIZE);
                let x = b.origin.x + if in_gutter { -px(BULB_GUTTER) } else { px(BULB_INSET) };
                let bounds = Bounds::new(point(x, b.origin.y + (b.size.height - side) / 2.), size(side, side));
                if window
                    .paint_svg(
                        bounds,
                        crate::icons::GUTTER_BULB.into(),
                        None,
                        TransformationMatrix::default(),
                        color,
                        cx,
                    )
                    .is_ok()
                {
                    at.set(Some(bounds));
                }
            },
        )
        .absolute()
        .size_full()
    }

    /// The sizes the menus read once; called again when compact mode changes.
    pub fn set_density(state: &mut EditorState) {
        state.lsp_mut().code_action_menu.row_height = crate::theme::metrics::row();
    }

    pub fn install(provider: &Rc<Provider>, answer: crate::tokeninfo::Answer, state: &mut EditorState) {
        Self::set_density(state);
        let lsp = state.lsp_mut();
        lsp.semantic_tokens_provider =
            Some(Rc::new(Semantic { provider: provider.clone(), slot: Slot::default(), answer }));
        lsp.code_action_providers.push(Rc::new(Fixes {
            provider: provider.clone(),
            slot: Slot::default(),
            cache: Rc::default(),
            updates: Rc::default(),
            derives: Rc::default(),
        }));
        lsp.hover_delay = HOVER_DELAY;
        lsp.completion_menu.max_width = px(720.);
        // web: max(--h-list-row 24 px, 1.7 x the 13 px editor font)
        lsp.completion_menu.row_height = px(24.);
        lsp.set_completion_highlighter(Rc::new(crate::lsp::highlight));
        lsp.completion_menu.kind_icon = Some(crate::lsp::kind_icon);
        lsp.completion_menu.match_color = Some(|cx| crate::theme::palette(cx).completion_match);
        lsp.code_action_menu.font_family = Some(crate::theme::UI_FONT);
        lsp.code_action_menu.text_size = crate::theme::metrics::fs_ui();
        lsp.code_action_menu.icon = Some(action_icon);
    }

    /// Called from the render of the tab: starts the debounced lookups when the text or the caret moved.
    pub fn tick(&mut self, provider: &Rc<Provider>, state: &Entity<EditorState>, cx: &mut Context<DocView>) {
        let (len, cursor, typed) = {
            let s = state.read(cx);
            let (cursor, text) = (s.cursor(), s.text());
            let before = text.chars_at(cursor).reversed().next();
            (text.len(), cursor, matches!(before, Some('(' | ',')))
        };
        if self.seen == (len, cursor) {
            return;
        }
        let edited = self.seen.0 != len;
        self.seen = (len, cursor);
        self.bulb.set(None);
        if edited {
            self.lookup_inlay(provider, state, INLAY_DELAY, INLAY_RETRIES, cx);
        }
        self.lookup_bulb(provider, state, len, cursor, cx);
        if self.shown.is_some() {
            self.lookup_signature(provider, state, len, cursor, SIGNATURE_DELAY, cx);
        } else if typed
            && edited
            && let Some(delay) = provider.parameter_info_delay()
        {
            self.lookup_signature(provider, state, len, cursor, delay, cx);
        }
    }

    /// Asks for the hints of the lines around the caret after `delay`; a failed answer (the server is
    /// still starting) is asked again a few times.
    pub fn lookup_inlay(
        &mut self,
        provider: &Rc<Provider>,
        state: &Entity<EditorState>,
        delay: Duration,
        tries: u32,
        cx: &mut Context<DocView>,
    ) {
        let (provider, slot, state) = (provider.clone(), self.inlay_slot.clone(), state.clone());
        let (text, cursor) = {
            let s = state.read(cx);
            (s.text().clone(), s.cursor())
        };
        self.inlay_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let row = text.offset_to_point(cursor).row as u32;
            let range = inlay_range(&text, row);
            let ask = cx.update(|cx| {
                provider.ask(&slot, text.len(), cx, move |host, w, _, doc| async move {
                    let hints = ide_host::ops::lsp::lsp_inlay_hints(&host, &w, doc, range).await?;
                    let editor = ide_host::ops::project::settings_get(&host, &w).editor;
                    Ok(hints.into_iter().filter(|h| shown(&editor, h.kind)).collect::<Vec<_>>())
                })
            });
            let Ok(found) = ask.await else {
                if tries > 0 {
                    this.update(cx, |this, cx| {
                        let state = this.state.clone();
                        this.hints_mut().lookup_inlay(&provider, &state, INLAY_RETRY, tries - 1, cx);
                    })
                    .ok();
                }
                return;
            };
            let hints: Vec<InlayHint> = found
                .iter()
                .map(|h| InlayHint { offset: offset_of(&text, h.position), label: shorten(&h.label).into() })
                .collect();
            this.update(cx, |this, cx| {
                if *state.read(cx).text() == text {
                    let h = this.hints_mut();
                    h.lsp = hints;
                    h.push(&state, cx);
                }
            })
            .ok();
        }));
    }

    /// The inlay options changed: hints turned off leave at once, and the server is asked again for the
    /// kinds now shown.
    pub fn refilter_inlays(
        &mut self,
        editor: &ide_core::settings::EditorSettings,
        provider: &Rc<Provider>,
        state: &Entity<EditorState>,
        cx: &mut Context<DocView>,
    ) {
        if !editor.inlay_hints && !self.lsp.is_empty() {
            self.lsp.clear();
            self.push(state, cx);
        }
        self.lookup_inlay(provider, state, Duration::ZERO, 0, cx);
    }

    /// Shows the debug session's values after line ends (empty: none); they stay among the server's hints.
    pub fn has_values(&self) -> bool {
        !self.values.is_empty()
    }

    pub fn set_values(&mut self, values: Vec<InlayHint>, state: &Entity<EditorState>, cx: &mut App) {
        if self.values.is_empty() && values.is_empty() {
            return;
        }
        self.values = values;
        self.push(state, cx);
    }

    fn push(&self, state: &Entity<EditorState>, cx: &mut App) {
        let mut all = self.lsp.clone();
        all.extend(self.values.iter().cloned());
        all.sort_by_key(|h| h.offset);
        state.update(cx, |s, cx| s.set_inlay_hints(all, cx));
    }

    fn lookup_bulb(
        &mut self,
        provider: &Rc<Provider>,
        state: &Entity<EditorState>,
        len: usize,
        cursor: usize,
        cx: &mut Context<DocView>,
    ) {
        let (provider, slot, state, bulb) =
            (provider.clone(), self.bulb_slot.clone(), state.clone(), self.bulb.clone());
        let at = pos_at(state.read(cx).text(), cursor);
        let update = !provider.outdated.borrow().items.is_empty()
            && !crate::manifest::fixes_at(&provider, &state.read(cx).text().to_string(), cursor..cursor).is_empty();
        self.bulb_task = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(BULB_DELAY).await;
            let ask = cx.update(|cx| {
                provider.ask(&slot, len, cx, move |host, w, _, doc| async move {
                    ide_host::ops::lsp::lsp_code_actions(&host, &w, doc, ide_core::Range::new(at, at), Vec::new()).await
                })
            });
            let found = update || ask.await.map(|a| !Fixes::order(a).is_empty()).unwrap_or(false);
            cx.update(|cx| {
                state.update(cx, |s, cx| {
                    let same = s.text().len() == len && s.cursor() == cursor;
                    bulb.set((found && same).then(|| s.text().offset_to_point(cursor).row));
                    cx.notify();
                })
            });
        }));
    }

    pub fn lookup_signature(
        &mut self,
        provider: &Rc<Provider>,
        state: &Entity<EditorState>,
        len: usize,
        cursor: usize,
        delay: Duration,
        cx: &mut Context<DocView>,
    ) {
        let (provider, slot, state) = (provider.clone(), self.sig_slot.clone(), state.clone());
        let at = pos_at(state.read(cx).text(), cursor);
        self.sig_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let ask = cx.update(|cx| {
                provider.ask(&slot, len, cx, move |host, w, _, doc| async move {
                    ide_host::ops::lsp::lsp_signature_help(&host, &w, doc, at).await
                })
            });
            let help = ask.await.ok().flatten().filter(|h| !h.signatures.is_empty());
            this.update(cx, |this, cx| {
                let s = state.read(cx);
                if s.text().len() == len && s.cursor() == cursor {
                    this.hints_mut().shown = help.map(|help| Shown { help });
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Parameter info at the caret (cmd-P): asks at once.
    pub fn show_signature(&mut self, provider: &Rc<Provider>, state: &Entity<EditorState>, cx: &mut Context<DocView>) {
        let (len, cursor) = {
            let s = state.read(cx);
            (s.text().len(), s.cursor())
        };
        self.lookup_signature(provider, state, len, cursor, Duration::ZERO, cx);
    }

    pub fn close_signature(&mut self) -> bool {
        self.sig_task = None;
        self.shown.take().is_some()
    }

    /// The popup above the caret, the active parameter bold.
    pub fn signature_popup(&self, state: &EditorState, cx: &App) -> Option<impl IntoElement + use<>> {
        let help = &self.shown.as_ref()?.help;
        let cursor = state.cursor();
        let caret = state.range_to_bounds(&(cursor..cursor))?;
        let look = Look::of(cx);
        let sig = help.signatures.get(help.active_signature as usize).or(help.signatures.first())?;
        let active = sig
            .parameters
            .get(parameter_at(&sig.label, &sig.parameters, help.active_parameter as usize))
            .map(|&(from, to)| utf16_to_byte(&sig.label, from)..utf16_to_byte(&sig.label, to));
        let mut text = StyledText::new(sig.label.clone());
        if let Some(range) = active.filter(|r| r.start < r.end) {
            text = text.with_highlights([(
                range,
                HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() },
            )]);
        }
        Some(deferred(
            anchored()
                .position(point(caret.origin.x, caret.origin.y - px(4.)))
                .anchor(Anchor::BottomLeft)
                .snap_to_window_with_margin(px(8.))
                .child(
                    div()
                        .occlude()
                        .max_w(px(720.))
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(look.border)
                        .bg(look.popup)
                        .text_color(look.popup_text)
                        .child(text),
                ),
        ))
    }
}

pub fn goto_items(found: &[ide_core::Location]) -> Vec<(String, std::path::PathBuf, Pos)> {
    found
        .iter()
        .map(|l| (format!("{}:{}", l.path.display(), l.range.start.line + 1), l.path.to_path_buf(), l.range.start))
        .collect()
}

/// The usages as chooser rows: the text of the line, then file and line; the files are read once each.
pub fn usage_items(found: &[ide_core::Location]) -> Vec<crate::quick::Item> {
    let mut files: std::collections::HashMap<std::path::PathBuf, Vec<String>> = Default::default();
    found
        .iter()
        .take(500)
        .map(|l| {
            let path = l.path.to_path_buf();
            let lines = files.entry(path.clone()).or_insert_with(|| {
                std::fs::read_to_string(&path).map(|t| t.lines().map(str::to_owned).collect()).unwrap_or_default()
            });
            let label = lines.get(l.range.start.line as usize).map_or(String::new(), |t| t.trim().to_owned());
            let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            crate::quick::Item {
                label,
                detail: format!("{name}:{}", l.range.start.line + 1),
                path,
                pos: Some(l.range.start),
                find: None,
                run: None,
                pinned: false,
            }
        })
        .collect()
}

/// Where the supertype `s` declares `method`: a line of its range with `method(` in it.
pub fn method_in(s: &ide_lsp::types::HierarchyItem, method: &str) -> Option<(String, std::path::PathBuf, Pos)> {
    // jdtls names a method with its parameter types (`charge(String, Money)`).
    let method = method.split('(').next().unwrap_or(method).trim();
    let text = std::fs::read_to_string(&s.path).ok()?;
    let (from, to) = (s.range.start.line as usize, s.range.end.line as usize);
    text.lines().enumerate().skip(from).take(to + 1 - from).find_map(|(row, line)| {
        let col = line.match_indices(method).find_map(|(i, _)| {
            let before = line[..i].chars().next_back().is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
            (before && line[i + method.len()..].trim_start().starts_with('(')).then_some(i)
        })?;
        let pos = Pos::new(row as u32, line[..col].encode_utf16().count() as u32);
        Some((format!("{}:{}", s.path.display(), row + 1), s.path.to_path_buf(), pos))
    })
}

/// The usages the editor lists (alt-F7, cmd-alt-F7): project-wide like the web's, so a Java class used from Kotlin finds them.
pub async fn references(
    host: &ide_host::Host,
    window: &str,
    id: ide_core::RequestId,
    doc: ide_core::DocId,
    pos: Pos,
    include_declaration: bool,
) -> ide_core::IdeResult<ide_lsp::types::References> {
    let sink = ide_host::ops::Channel::new(|_| {});
    ide_host::ops::lsp::lsp_references(host, window, id, doc, pos, include_declaration, true, false, sink).await
}

/// The declarations of method `name` in the supertypes of the type declared at `owner` (cmd-U).
pub async fn super_methods(
    host: &ide_host::Host,
    window: &str,
    doc: ide_core::DocId,
    owner: Pos,
    name: &str,
) -> ide_core::IdeResult<Vec<(String, std::path::PathBuf, Pos)>> {
    let supers = ide_host::ops::lsp::lsp_type_hierarchy(
        host,
        window,
        ide_core::RequestId::next(),
        doc,
        owner,
        ide_lsp::types::HierarchyDirection::Incoming,
    )
    .await?;
    Ok(supers.iter().filter(|s| s.uri.is_none()).filter_map(|s| method_in(s, name)).collect())
}

pub const GOTO_IMPLEMENTATION: GotoKind = GotoKind::Implementation;
pub const GOTO_TYPE: GotoKind = GotoKind::TypeDefinition;

/// The parameter that takes argument `index`: a variadic last one (`...`, `*args`, C# `params`) takes all the rest,
/// which Roslyn counts past it.
fn parameter_at(label: &str, parameters: &[(u32, u32)], index: usize) -> usize {
    let Some(&(from, to)) = parameters.last().filter(|_| index >= parameters.len()) else { return index };
    static PARAMS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"[(\[,]\s*params\s").unwrap());
    let last = label.get(utf16_to_byte(label, from)..utf16_to_byte(label, to)).unwrap_or_default();
    let variadic = last.contains("...") || last.trim_start().starts_with('*') || PARAMS.is_match(label);
    if variadic { parameters.len() - 1 } else { index }
}

#[cfg(test)]
mod tests {
    fn action(title: &str, kind: &str) -> ide_lsp::types::CodeAction {
        serde_json::from_value(serde_json::json!({
            "title": title, "kind": kind, "isPreferred": false, "disabledReason": null, "edit": null, "command": null, "data": null, "server": 0
        }))
        .expect("a code action")
    }

    #[test]
    fn the_refactor_entries_keep_the_server_actions_of_their_kind() {
        use super::Only::*;
        let sig = action("Change signature", "refactor.rewrite");
        assert!(Signature.keeps(&sig) && Refactor.keeps(&sig) && !Move.keeps(&sig));
        assert!(Signature.keeps(&action("Reorder parameters", "refactor")));
        assert!(Interface.keeps(&action("Extract to interface", "refactor.extract.interface")));
        assert!(!Interface.keeps(&action("Extract to type alias", "refactor.extract.type")));
        assert!(TypeAlias.keeps(&action("Extract to typedef", "refactor.extract.type")));
        assert!(!Signature.keeps(&action("Extract to function", "quickfix")));
        assert!(Parameter.keeps(&action("Introduce Parameter", "refactor.introduce.parameter")));
        assert!(Field.keeps(&action("Extract to field", "refactor.extract.field")));
        assert!(Field.keeps(&action("Introduce property", "refactor")));
        assert!(!Field.keeps(&action("Extract to local variable", "refactor.extract.variable")));
        assert!(!Parameter.keeps(&action("Change signature", "refactor.rewrite")));
    }

    #[test]
    fn generate_keeps_the_gopls_fill_struct_action() {
        assert!(super::Only::Generate.keeps(&action("Fill Square", "refactor.rewrite.fillStruct")));
        assert!(!super::Only::Generate.keeps(&action("Invert if condition", "refactor.rewrite.invertIf")));
    }

    use super::*;
    use core::prelude::v1::test;

    fn lines(t: &'static str) -> impl Fn(u32) -> String {
        move |l| t.lines().nth(l as usize).unwrap_or("").to_owned()
    }

    #[test]
    fn a_java_method_name_with_parameter_types_finds_the_kotlin_declaration() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("PaymentGateway.kt");
        std::fs::write(&file, "interface PaymentGateway {\n    fun charge(orderId: String, amount: Money): Int\n}\n")
            .unwrap();
        let item = ide_lsp::types::HierarchyItem {
            name: "PaymentGateway".into(),
            kind: ide_core::SymbolKind::Interface,
            detail: None,
            path: file.clone().into(),
            uri: None,
            range: ide_core::Range::new(Pos::new(0, 0), Pos::new(3, 0)),
            selection_range: ide_core::Range::new(Pos::new(0, 10), Pos::new(0, 24)),
            from_ranges: Vec::new(),
            from_path: None,
        };
        let found = method_in(&item, "charge(String, Money)").unwrap();
        assert_eq!((found.1, found.2), (file, Pos::new(1, 8)));
    }

    #[test]
    fn host_tokens_become_delta_in_characters() {
        let types = vec!["keyword".to_owned(), "function".to_owned(), "weird".to_owned()];
        // line 1 starts with an emoji: utf16 column 4 is character column 3
        let data = [0, 0, 2, 0, 0, 1, 4, 3, 1, 0, 1, 7, 1, 2, 0, 1, 8, 3, 0, 0];
        let got = delta_tokens(&data, &types, &[], false, lines("fn a\n\u{1F600}x foo bar"));
        let flat: Vec<_> = got.iter().map(|t| (t.delta_line, t.delta_start, t.length, t.token_type)).collect();
        assert_eq!(flat, [(0, 0, 2, 0), (1, 3, 3, 10), (0, 4, 3, 0)]);
    }

    #[test]
    fn calls_and_macros_are_not_declarations() {
        let types = vec!["function".to_owned(), "macro".to_owned()];
        let mods = vec!["documentation".to_owned(), "declaration".to_owned()];
        // a declaration, a plain call, a macro marked declaration-free
        let data = [0, 0, 1, 0, 2, 0, 2, 1, 0, 0, 0, 4, 1, 1, 0];
        let got = delta_tokens(&data, &types, &mods, false, lines("a b c"));
        let kinds: Vec<_> = got.iter().map(|t| TOKEN_TYPES[t.token_type as usize]).collect();
        assert_eq!(kinds, ["function", "function.call", "function.call"]);
    }

    #[test]
    fn comments_of_clangd_are_inactive_code_in_c_family_files() {
        let types = vec!["comment".to_owned()];
        let kind = |c_family| {
            TOKEN_TYPES[delta_tokens(&[0, 0, 1, 0, 0], &types, &[], c_family, lines("x"))[0].token_type as usize]
        };
        assert_eq!((kind(true), kind(false)), ("comment.inactive", "comment"));
    }

    #[test]
    fn the_bulb_goes_where_the_text_leaves_room_or_into_the_gutter() {
        let text = Rope::from("fn a() {\n    let x = 1;\n}");
        assert_eq!(bulb_line(&text, 1), (1, false));
        assert_eq!(bulb_line(&text, 0), (1, false), "the line below has room");
        assert_eq!(bulb_line(&text, 2), (1, false), "or the line above");
        assert_eq!(bulb_line(&Rope::from("a\nb\nc\n"), 1), (1, true), "text at the left edge: the gutter");
        assert_eq!(bulb_line(&Rope::from("a\n\nc\n"), 0), (1, false), "a blank line is free");
        assert_eq!(bulb_line(&Rope::from("a\n  b\nc\n"), 1), (1, true), "two columns are not enough");
    }

    #[test]
    fn inlay_range_ends_inside_the_document() {
        let text = Rope::from("fn a() {}\nfn b() {}\n");
        assert_eq!(inlay_range(&text, 0).end, Pos::new(2, 0));
        assert_eq!(inlay_range(&Rope::from("x"), 0).end, Pos::new(0, 1));
    }

    #[test]
    fn quick_fixes_come_first() {
        let act = |title: &str, kind: &str, pref: bool, off: bool| ide_lsp::types::CodeAction {
            title: title.into(),
            diagnostics: Vec::new(),
            original_diagnostics: None,
            kind: Some(kind.into()),
            is_preferred: pref,
            disabled_reason: off.then(|| "no".into()),
            edit: None,
            command: None,
            data: None,
            server: ide_core::ServerId(0),
        };
        let got = Fixes::order(vec![
            act("extract", "refactor.extract", false, false),
            act("fix2", "quickfix", false, false),
            act("fix1", "quickfix", true, false),
            act("off", "quickfix", true, true),
        ]);
        assert_eq!(got.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["fix1", "fix2", "extract"]);
    }

    #[test]
    fn a_variadic_last_parameter_takes_the_arguments_past_it() {
        let at = |label: &str, last: &str, index| {
            let from = label.find(last).unwrap() as u32;
            super::parameter_at(label, &[(0, 1), (from, from + last.len() as u32)], index)
        };
        assert_eq!(at("Format(string f, params object[] args)", "object[] args", 4), 1);
        assert_eq!(at("f(a, ...rest)", "...rest", 3), 1);
        assert_eq!(at("f(a, *args)", "*args", 2), 1);
        assert_eq!(at("f(a, b)", "b", 2), 2, "one argument too many");
        assert_eq!(at("f(a, ...rest)", "...rest", 0), 0);
    }
}
