//! Code lens: a row above each declaration with its number of usages, the author of its lines and the language
//! server's lenses (rust-analyzer's Run, Debug and implementations), as the web editor draws them. The rows are
//! blank spacer rows of the editor, the text is painted over them; counts and blame are asked 900 ms after an
//! edit or a scroll, for the declarations in view only, the server's lenses once per text. `editor.inlay.codeVision`
//! turns them all off.

use crate::breakpoints::RowEdit;
use crate::decor::fetch;
use crate::editor::DocView;
use crate::outline::map_row;
use crate::theme::{self, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{EditorState, RopeExt as _, Spacer, SpacerProvider};
use gpui_kit::*;
use ide_core::{Pos, RequestId, SymbolKind};
use ide_vcs::BlameLine;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

pub const AFTER: Duration = Duration::from_millis(900);
/// A count the server could not give yet (still indexing) is asked again this often, up to `RETRIES` times.
const RETRY: Duration = Duration::from_secs(3);
const RETRIES: u8 = 3;
/// Rows above and below the view whose declarations are counted too, so that scrolling feels instant.
const MARGIN: usize = 10;
const MAX_PER_PASS: usize = 40;
const CONCURRENCY: usize = 4;
const GAP: Pixels = px(12.);
/// The lens above a component's first line: the usages of the file in other files, searched on a click.
const COMPONENT_USAGES: &str = "openidea.componentUsages";

/// A single-file component, which other files use by its file.
fn component(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|e| e == "vue" || e == "svelte")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The line the row stands above: the declaration's first line, attributes and doc comments included.
    pub anchor: u32,
    /// The declaration's name, where usages are asked.
    pub at: Pos,
    pub name: String,
    pub usages: Option<usize>,
    /// `2 implementations`, `1 inheritor`: what the implementations arrow of the gutter lists.
    pub inheritors: Option<String>,
    pub author: Option<String>,
    /// The language server's lenses on the declaration's line.
    pub server: Vec<ServerLens>,
}

/// A lens of the language server: its place (the name it stands for) and its command.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerLens {
    pub at: Pos,
    pub title: String,
    pub command: String,
    pub arguments: Vec<serde_json::Value>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Part {
    Usages,
    Inheritors,
    Author,
    /// The row's server lens at this index.
    Server(usize),
}

pub struct Hit {
    pub bounds: Bounds<Pixels>,
    pub row: usize,
    pub part: Part,
}

type TargetKey = (u32, u32, String);

#[derive(Default)]
pub struct Lens {
    /// Code vision is on (`editor.inlay.codeVision`), as last read.
    pub on: bool,
    pub rows: Rc<RefCell<Vec<Row>>>,
    pub hits: Rc<RefCell<Vec<Hit>>>,
    counts: HashMap<TargetKey, usize>,
    counts_rev: u64,
    retries: u8,
    blame: Option<(u64, Option<Rc<Vec<BlameLine>>>)>,
    /// The server's lenses of the whole text, and the revision they belong to.
    server: Option<(u64, Vec<ServerLens>)>,
    seen: Option<(Range<usize>, u64)>,
    /// The text revision and the declarations the latest pass was asked with.
    asked: RefCell<Option<(u64, Vec<TargetKey>)>>,
    pending: crate::debounce::Debounce,
    task: Option<Task<()>>,
}

struct Spacers(Rc<RefCell<Vec<Row>>>);

impl SpacerProvider for Spacers {
    fn spacers(&self, lines: Range<usize>, _: &App) -> Vec<Spacer> {
        let mut rows: Vec<usize> =
            self.0.borrow().iter().map(|r| r.anchor as usize).filter(|r| lines.contains(r)).collect();
        rows.dedup();
        rows.into_iter().map(|r| Spacer::above(r, 1)).collect()
    }
}

impl Lens {
    pub fn install(&self, state: &mut EditorState, cx: &mut Context<EditorState>) {
        state.set_spacer_provider(Some(Rc::new(Spacers(self.rows.clone()))), cx);
    }

    pub fn shift(&mut self, e: RowEdit) {
        self.rows.borrow_mut().retain_mut(|r| {
            let (anchor, kept) = map_row(r.anchor, e);
            r.anchor = anchor;
            r.at.line = map_row(r.at.line, e).0;
            kept
        });
    }
}

const KINDS: [SymbolKind; 10] = [
    SymbolKind::Class,
    SymbolKind::Interface,
    SymbolKind::Struct,
    SymbolKind::Enum,
    SymbolKind::Trait,
    SymbolKind::Function,
    SymbolKind::Method,
    SymbolKind::Constructor,
    SymbolKind::TypeAlias,
    SymbolKind::Macro,
];

/// Attribute, annotation, decorator and doc comment lines belong to the declaration below them.
fn prefix_line(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("#[")
        || t.starts_with("#![")
        || (t.starts_with('@') && t[1..].starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '.'))
        || t.starts_with("///")
        || t.starts_with("//!")
        || t.starts_with("/**")
        || t.starts_with("*/")
        || (t.starts_with('*') && !t[1..].starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

/// The first line of the declaration whose name is on `row`.
pub fn declaration_start(line: impl Fn(usize) -> String, row: usize) -> usize {
    let mut n = row;
    for _ in 0..50 {
        match n.checked_sub(1) {
            Some(prev) if prefix_line(&line(prev)) => n = prev,
            _ => break,
        }
    }
    n
}

/// A count of references or usages ("3 references", csharp-ls's "3 Reference(s)"): the usages lens shows it
/// already.
fn reference_count(title: &str) -> bool {
    let t = title.trim().to_ascii_lowercase();
    let Some((n, word)) = t.split_once(char::is_whitespace) else { return false };
    !n.is_empty()
        && n.bytes().all(|b| b.is_ascii_digit())
        && matches!(word.trim_start(), "reference" | "references" | "reference(s)" | "usage" | "usages")
}

/// The server's lenses worth a place: with a command, not a reference count, titles without their leading
/// symbols (rust-analyzer's `▶︎ Run`).
pub fn server_lenses(lenses: Vec<ide_lsp::types::CodeLens>) -> Vec<ServerLens> {
    let mut out: Vec<ServerLens> = lenses
        .into_iter()
        .filter_map(|l| {
            let c = l.command?;
            let title = c.title.trim_start_matches(|ch: char| !ch.is_alphanumeric()).trim_end().to_owned();
            (!title.is_empty() && !reference_count(&title)).then(|| ServerLens {
                at: l.range.start,
                title,
                command: c.command,
                arguments: c.arguments,
            })
        })
        .collect();
    out.sort_by_key(|l| (l.at.line, l.at.col));
    out
}

pub fn usages_label(n: usize) -> String {
    match n {
        0 => crate::locale::text("no usages").to_string(),
        1 => crate::locale::text("1 usage").to_string(),
        n => crate::locale::message("{n} usages", "n", &n.to_string()),
    }
}

/// The Inheritors hint of a declaration of `kind`, a member of `owner`, with `n` of them.
pub fn inheritors_label(kind: SymbolKind, owner: Option<SymbolKind>, n: usize) -> String {
    use SymbolKind::{Function, Interface, Method, Trait};
    let contract = |k| matches!(k, Interface | Trait);
    let word = match kind {
        k if contract(k) => "implementation",
        Method | Function if owner.is_some_and(contract) => "implementation",
        Method | Function => "override",
        _ => "inheritor",
    };
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// The last author of `from..=to` and how many others changed the lines: `Name +2 2026-11-03`, with ` *` when some of
/// the lines are not committed; `new *` when none is.
pub fn author_label(blame: &[BlameLine], from: usize, to: usize) -> Option<String> {
    let mut latest: Vec<(&str, f64)> = Vec::new();
    let (mut lines, mut uncommitted) = (0, 0);
    for l in blame.iter().take(to + 1).skip(from) {
        lines += 1;
        if l.commit.bytes().all(|b| b == b'0') {
            uncommitted += 1;
            continue;
        }
        if l.author.is_empty() {
            continue;
        }
        match latest.iter_mut().find(|(a, _)| *a == l.author) {
            Some(e) => e.1 = e.1.max(l.time_ms),
            None => latest.push((&l.author, l.time_ms)),
        }
    }
    if lines > 0 && uncommitted == lines {
        return Some(crate::locale::text("new *").to_string());
    }
    latest.sort_by(|a, b| b.1.total_cmp(&a.1));
    let Some((author, time)) = latest.first().copied() else {
        return (uncommitted > 0).then(|| crate::locale::text("Modified").to_string());
    };
    let mut label = author.to_string();
    if latest.len() > 1 {
        label.push_str(&format!(" +{}", latest.len() - 1));
    }
    if time > 0. {
        label.push(' ');
        label.push_str(&day(time as i64));
    }
    if uncommitted > 0 {
        label.push_str(" *");
    }
    Some(label)
}

/// `YYYY-MM-DD` of a time in milliseconds since the epoch (UTC).
pub(crate) fn day(ms: i64) -> String {
    let z = ms.div_euclid(86_400_000) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    format!("{:04}-{:02}-{:02}", yoe + era * 400 + i64::from(m <= 2), m, d)
}

struct Target {
    at: Pos,
    name: String,
    start: u32,
    end: u32,
    known: Option<usize>,
    kind: SymbolKind,
    owner: Option<SymbolKind>,
}

struct Ask {
    targets: Vec<Target>,
    path: PathBuf,
    usages: bool,
    blame: bool,
    server: bool,
    rev: u64,
}

struct Answer {
    targets: Vec<Target>,
    counts: Vec<Option<usize>>,
    blame: Option<Option<Vec<BlameLine>>>,
    server: Option<Vec<ide_lsp::types::CodeLens>>,
    rev: u64,
}

fn key(t: &Target) -> TargetKey {
    (t.at.line, t.at.col, t.name.clone())
}

/// The declarations worth a lens in `rows`, in order, one per line.
fn targets(view: &DocView, rows: Range<usize>) -> Vec<Target> {
    let outline = &view.decor.outline;
    let mut found: Vec<Target> = (0..outline.len())
        .map(|i| (outline.node(i), outline.parent_kind(i)))
        .filter(|(n, _)| KINDS.contains(&n.kind) && !(n.name.starts_with('<') && n.name.ends_with('>')))
        .filter(|(n, _)| rows.contains(&(n.at.0 as usize)))
        .map(|(n, owner)| Target {
            at: Pos::new(n.at.0, n.at.1),
            name: n.name.clone(),
            start: n.start,
            end: n.end,
            known: None,
            kind: n.kind,
            owner,
        })
        .collect();
    found.sort_by_key(|t| (t.at.line, t.at.col));
    found.dedup_by_key(|t| t.at.line);
    found.truncate(MAX_PER_PASS);
    found
}

/// The counts may have been asked of a server that did not know the project yet: they are asked again.
pub fn recount(view: &mut DocView, cx: &mut Context<DocView>) {
    view.lens.counts.clear();
    view.lens.retries = 0;
    view.lens.server = None;
    later(view, AFTER, cx);
}

/// The outline arrived: a pass asked before it had no declarations to count.
pub fn outlined(view: &mut DocView, cx: &mut Context<DocView>) {
    let rows = visible(view.state.read(cx));
    let now: Vec<_> = targets(view, rows).iter().map(key).collect();
    if view.lens.asked.borrow().as_ref().is_some_and(|(rev, asked)| *rev == view.decor.rev && *asked != now) {
        later(view, Duration::ZERO, cx);
    }
}

/// The gutter learned the implementations of the text: their numbers show.
pub fn inherited(view: &mut DocView, cx: &mut Context<DocView>) {
    let shown = view.lens.rows.borrow().iter().any(|r| r.inheritors.is_some());
    if shown || !view.decor.marks.implemented_rows().is_empty() {
        later(view, Duration::ZERO, cx);
    }
}

/// Settings changed: code vision on or off, or one of its parts, shows at once.
pub fn reconfigured(view: &mut DocView, cx: &mut Context<DocView>) {
    view.lens.blame = None;
    recount(view, cx);
    view.lens.on = vision(view).code_vision;
    if !view.lens.on {
        clear(view, cx);
    }
}

fn vision(view: &DocView) -> ide_core::editor_settings::InlayHintsSettings {
    view.backend.read_effective(|s| s.editor.inlay.clone())
}

fn clear(view: &mut DocView, cx: &mut Context<DocView>) {
    view.lens.pending = Default::default();
    view.lens.task = None;
    if !view.lens.rows.borrow().is_empty() {
        view.lens.rows.borrow_mut().clear();
        view.state.update(cx, |s, cx| s.refresh_spacers(cx));
    }
}

/// Schedules a pass after `delay`: the declarations in view get a usages count and an author.
pub fn later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let settings = vision(view);
    view.lens.on = settings.code_vision;
    if !view.has_provider() {
        return;
    }
    if !settings.code_vision {
        return clear(view, cx);
    }
    // Cancel an obsolete pass immediately, but do not submit a new platform
    // timer for every visible row change. Read settings and targets at delivery.
    if !delay.is_zero() {
        view.lens.task = None;
        view.lens.pending.schedule(delay, cx, |this, cx| {
            this.update(cx, |v, cx| later(v, Duration::ZERO, cx)).ok();
        });
        return;
    }
    view.lens.pending = Default::default();
    let (usages, author) = (settings.code_vision_usages, settings.code_vision_author);
    let inheritors = settings.code_vision_inheritors;
    let task = fetch(
        cx,
        Duration::ZERO,
        false,
        move |v, cx| {
            let rev = v.decor.rev;
            let rows = visible(v.state.read(cx));
            let mut targets = targets(v, rows);
            *v.lens.asked.borrow_mut() = Some((rev, targets.iter().map(key).collect()));
            if v.lens.counts_rev == rev {
                for t in &mut targets {
                    t.known = v.lens.counts.get(&key(t)).copied();
                }
            }
            let blame = author && v.lens.blame.as_ref().is_none_or(|(r, _)| *r != rev);
            let server = v.lens.server.as_ref().is_none_or(|(r, _)| *r != rev);
            Ask { targets, path: v.path.clone(), usages, blame, server, rev }
        },
        |host, w, doc, ask: Ask| async move {
            let Ask { targets, path, usages, blame, server, rev } = ask;
            let counts = async {
                let mut out = Vec::new();
                if !usages {
                    return vec![None; targets.len()];
                }
                for chunk in targets.chunks(CONCURRENCY) {
                    out.extend(
                        futures::future::join_all(chunk.iter().map(|t| async {
                            if t.known.is_some() {
                                return t.known;
                            }
                            let sink = ide_host::ops::Channel::new(|_| {});
                            let found = ide_host::ops::lsp::lsp_references(
                                &host,
                                &w,
                                RequestId::next(),
                                doc,
                                t.at,
                                false,
                                false,
                                false,
                                sink,
                            )
                            .await
                            .ok()?;
                            found.incomplete.is_none().then_some(found.locations.len())
                        }))
                        .await,
                    );
                }
                out
            };
            let blamed = async {
                if blame {
                    Some(ide_host::ops::vcs::commands::vcs_blame(&host, &w, path, None, None).await.ok())
                } else {
                    None
                }
            };
            let lenses = async {
                if server { ide_host::ops::lsp::lsp_code_lens(&host, &w, doc, true).await.ok() } else { None }
            };
            let (counts, blame, server) = futures::future::join3(counts, blamed, lenses).await;
            Ok(Answer { targets, counts, blame, server, rev })
        },
        move |v, answer, cx| {
            let Some(answer) = answer else { return };
            let lens = &mut v.lens;
            if lens.counts_rev != answer.rev {
                lens.counts.clear();
                lens.counts_rev = answer.rev;
                lens.retries = 0;
            }
            if let Some(found) = answer.server {
                let found = server_lenses(found);
                if !found.is_empty() || lens.server.as_ref().is_none_or(|(r, _)| *r != answer.rev) {
                    lens.server = Some((answer.rev, found));
                }
            }
            let missing = answer.counts.iter().any(Option::is_none) && usages;
            if missing && lens.retries < RETRIES {
                lens.retries += 1;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(RETRY).await;
                    this.update(cx, |v, cx| later(v, Duration::ZERO, cx)).ok();
                })
                .detach();
            }
            for (t, n) in answer.targets.iter().zip(&answer.counts) {
                if let Some(n) = n {
                    lens.counts.insert(key(t), *n);
                }
            }
            if let Some(blame) = answer.blame {
                lens.blame = Some((answer.rev, blame.map(Rc::new)));
            }
            let blame = lens.blame.as_ref().and_then(|(_, b)| b.clone());
            let text = v.state.read(cx).text().clone();
            let line = |n: usize| text.slice(text.line_start_offset(n)..text.line_end_offset(n)).to_string();
            let last = text.lines_len().saturating_sub(1);
            let before = v.lens.rows.borrow().clone();
            let mut rows = Vec::new();
            let implemented = if inheritors { v.decor.marks.implemented_rows() } else { HashMap::new() };
            for t in &answer.targets {
                // Counts read before usages were turned off are not shown either.
                let count = usages.then(|| v.lens.counts.get(&key(t)).copied()).flatten();
                let usages = count.or_else(|| {
                    before.iter().find(|r| r.at == t.at && r.name == t.name).and_then(|r| r.usages.filter(|_| usages))
                });
                let author = blame.as_ref().and_then(|b| author_label(b, t.start as usize, t.end as usize));
                let inheritors = implemented.get(&t.at.line).map(|n| inheritors_label(t.kind, t.owner, *n));
                if usages.is_none() && author.is_none() && inheritors.is_none() {
                    continue;
                }
                let anchor = declaration_start(line, (t.at.line as usize).min(last)) as u32;
                rows.push(Row {
                    anchor,
                    at: t.at,
                    name: t.name.clone(),
                    usages,
                    inheritors,
                    author,
                    server: Vec::new(),
                });
            }
            let lenses = v.lens.server.as_ref().map(|(_, l)| l.clone()).unwrap_or_default();
            for l in lenses.into_iter().filter(|l| (l.at.line as usize) <= last) {
                match rows.iter_mut().find(|r| r.at.line == l.at.line) {
                    Some(row) => {
                        // The server counts them itself.
                        if l.title.contains("implementation") {
                            row.inheritors = None;
                        }
                        row.server.push(l)
                    }
                    None => {
                        let anchor = declaration_start(line, l.at.line as usize) as u32;
                        rows.push(Row {
                            anchor,
                            at: l.at,
                            name: String::new(),
                            usages: None,
                            inheritors: None,
                            author: None,
                            server: vec![l],
                        });
                    }
                }
            }
            if usages && component(&v.path) {
                let lens = ServerLens {
                    at: Pos::new(0, 0),
                    title: crate::locale::text("Show component usages").to_string(),
                    command: COMPONENT_USAGES.into(),
                    arguments: Vec::new(),
                };
                rows.push(Row {
                    anchor: 0,
                    at: lens.at,
                    name: String::new(),
                    usages: None,
                    inheritors: None,
                    author: None,
                    server: vec![lens],
                });
            }
            rows.sort_by_key(|r| (r.anchor, r.at.line));
            if *v.lens.rows.borrow() != rows {
                *v.lens.rows.borrow_mut() = rows;
                v.state.update(cx, |s, cx| s.refresh_spacers(cx));
            }
        },
    );
    view.lens.task = Some(task);
}

fn visible(state: &EditorState) -> Range<usize> {
    state.visible_row_range().map_or(0..0, |r| r.start.saturating_sub(MARGIN)..r.end + MARGIN)
}

/// Called from render: a scroll starts a pass of its own.
pub fn tick(view: &mut DocView, cx: &mut Context<DocView>) {
    let key = (visible(view.state.read(cx)), view.decor.rev);
    if view.lens.seen.as_ref() == Some(&key) {
        return;
    }
    let scrolled = view.lens.seen.as_ref().is_some_and(|(rows, rev)| *rev == key.1 && *rows != key.0);
    view.lens.seen = Some(key);
    if scrolled {
        later(view, AFTER, cx);
    }
}

/// The lens text, painted over the spacer rows above the declarations in view.
pub fn paint(view: &DocView, cx: &App) -> impl IntoElement {
    let (state, rows, hits) = (view.state.clone(), view.lens.rows.clone(), view.lens.hits.clone());
    let p = *theme::palette(cx);
    let family = cx.theme().font_family.clone();
    canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            hits.borrow_mut().clear();
            let s = state.read(cx);
            let area = s.input_bounds();
            let Some(view_rows) = s.visible_row_range() else { return };
            let (text, lh) = (s.text().clone(), s.line_height().unwrap_or(metrics::LH_CODE));
            let spots: Vec<(usize, Row, Point<Pixels>)> = rows
                .borrow()
                .iter()
                .enumerate()
                .filter(|(_, r)| view_rows.contains(&(r.anchor as usize)))
                .filter_map(|(i, r)| {
                    let anchor = r.anchor as usize;
                    let start = text.line_start_offset(anchor);
                    let line = text.slice(start..text.line_end_offset(anchor)).to_string();
                    let at = start + line.len() - line.trim_start().len();
                    let b = s.range_to_bounds(&(at..at))?;
                    Some((i, r.clone(), point(b.origin.x, b.origin.y - lh)))
                })
                .collect();
            window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
                for (i, row, origin) in spots {
                    let mut x = origin.x;
                    let own = [
                        (row.usages.map(usages_label), Part::Usages),
                        (row.inheritors.clone(), Part::Inheritors),
                        (row.author.clone(), Part::Author),
                    ];
                    let parts = own
                        .into_iter()
                        .chain(row.server.iter().enumerate().map(|(n, l)| (Some(l.title.clone()), Part::Server(n))));
                    for (label, part) in parts {
                        let Some(label) = label else { continue };
                        let run = TextRun {
                            len: label.len(),
                            font: Font { family: family.clone(), ..Font::default() },
                            color: p.inlay_fg,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = window.text_system().shape_line(label.into(), metrics::fs_small(), &[run], None);
                        let width = line.width;
                        line.paint(point(x, origin.y), lh, TextAlign::Left, None, window, cx).ok();
                        let bounds = Bounds::new(point(x, origin.y), size(width, lh)).intersect(&area);
                        if bounds.size.height > px(0.) {
                            hits.borrow_mut().push(Hit { bounds, row: i, part });
                        }
                        x += width + GAP;
                    }
                }
            });
        },
    )
    .absolute()
    .size_full()
}

/// A click on a lens: the usages or the implementations open, a server lens runs, the author does nothing yet. Returns whether it landed
/// on one.
pub fn click(view: &mut DocView, position: Point<Pixels>, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    let hit = view.lens.hits.borrow().iter().find(|h| h.bounds.contains(&position)).map(|h| (h.row, h.part));
    let Some((row, part)) = hit else { return false };
    let row = view.lens.rows.borrow().get(row).cloned();
    view.state.update(cx, |s, cx| s.clear_hover_state(cx));
    match (part, row) {
        (Part::Usages, Some(row)) => view.show_usages(row.at, window, cx),
        (Part::Inheritors, Some(row)) => view.show_implementations(row.at, window, cx),
        (Part::Server(n), Some(row)) => {
            if let Some(lens) = row.server.get(n).cloned() {
                run_server_lens(view, lens, window, cx);
            }
        }
        _ => {}
    }
    true
}

/// rust-analyzer's client commands run here: Run and Debug start the gutter's target of the line, the
/// implementations lens lists them; any other command goes back to the server.
pub fn run_server_lens(view: &mut DocView, lens: ServerLens, window: &mut Window, cx: &mut Context<DocView>) {
    match lens.command.as_str() {
        "rust-analyzer.runSingle" | "rust-analyzer.debugSingle" => {
            let Some(config) = line_config(view, lens.at.line, runs_doctest(&lens.arguments), cx) else {
                return view.say(
                    crate::prompt::Level::Info,
                    format!("Nothing to run at line {}", lens.at.line + 1),
                    cx,
                );
            };
            let config = Box::new(config);
            cx.emit(if lens.command.ends_with("debugSingle") {
                crate::editor::DocEvent::Debug(config)
            } else {
                crate::editor::DocEvent::Run(config)
            });
        }
        "rust-analyzer.showReferences" if lens.title.contains("implementation") => {
            view.show_implementations(lens.at, window, cx)
        }
        "rust-analyzer.showReferences" => view.show_usages(lens.at, window, cx),
        COMPONENT_USAGES => cx.emit(crate::editor::DocEvent::FileUsages),
        _ => {
            let command =
                ide_lsp::types::Command { title: lens.title, command: lens.command, arguments: lens.arguments };
            let doc = view.doc;
            view.backend
                .call(cx, move |host, w| async move {
                    ide_host::ops::lsp::lsp_execute_command(&host, &w, doc, command).await
                })
                .detach();
        }
    }
}

/// The run configuration of the gutter's play icon on the declaration at `line`.
fn line_config(view: &DocView, line: u32, doctest: bool, cx: &App) -> Option<ide_run::RunConfig> {
    let rel = view.root.as_ref().and_then(|r| view.path.strip_prefix(r).ok()).unwrap_or(&view.path);
    let rel = rel.to_string_lossy();
    let text = view.state.read(cx).text().clone();
    let start = declaration_start(
        |n| text.slice(text.line_start_offset(n)..text.line_end_offset(n)).to_string(),
        line as usize,
    );
    let found = crate::targets::find_at(&view.path, &rel, &text.to_string());
    let target = lens_target(&found, start as u32, line, doctest)?;
    crate::targets::config(target, &view.path, &rel)
}

/// The target a Run lens on the declaration at `line` (its attributes and docs from `start`) means: a doctest only
/// when the lens runs one (`doctest`, from rust-analyzer's runnable), else the declaration's own target.
fn lens_target(
    found: &[crate::targets::Target],
    start: u32,
    line: u32,
    doctest: bool,
) -> Option<&crate::targets::Target> {
    let mut near = found.iter().filter(|t| (start..=line).contains(&t.row));
    let wanted = |t: &&crate::targets::Target| (t.kind == crate::targets::Kind::Doctest) == doctest;
    near.clone().find(|t| t.row == line && wanted(t)).or_else(|| near.find(wanted))
}

/// Whether a rust-analyzer runnable (a `runSingle` / `debugSingle` argument) runs a doctest.
fn runs_doctest(arguments: &[serde_json::Value]) -> bool {
    let cargo_args = arguments.first().and_then(|r| r.get("args")?.get("cargoArgs")?.as_array());
    cargo_args.is_some_and(|args| args.iter().any(|a| a == "--doc"))
}

#[cfg(test)]
mod tests {
    use super::{author_label, day, declaration_start, lens_target, runs_doctest, server_lenses, usages_label};
    use ide_core::{Pos, Range};
    use ide_lsp::types::{CodeLens, Command};
    use ide_vcs::BlameLine;

    #[test]
    fn inheritors_are_worded_by_the_kind_of_declaration() {
        use ide_core::SymbolKind::{Class, Interface, Method};
        assert_eq!(super::inheritors_label(Interface, None, 1), "1 implementation");
        assert_eq!(super::inheritors_label(Class, None, 2), "2 inheritors");
        assert_eq!(super::inheritors_label(Method, Some(Interface), 3), "3 implementations");
        assert_eq!(super::inheritors_label(Method, Some(Class), 1), "1 override");
    }

    #[test]
    fn lens_goes_above_attributes_and_docs() {
        let lines = ["fn a() {}", "", "/// docs", "#[test]", "@Override", "fn b() {}"];
        let line = |n: usize| lines[n].to_string();
        assert_eq!(declaration_start(line, 5), 2);
        assert_eq!(declaration_start(line, 0), 0);
    }

    #[test]
    fn a_run_lens_runs_the_declaration_s_target_unless_it_runs_a_doctest() {
        let text = "/// ```\n/// assert!(true);\n/// ```\n#[test]\nfn checks() {}\n";
        let found = crate::targets::find("src/lib.rs", text);
        assert_eq!(found.len(), 2, "{found:?}");
        let kind = |doctest| lens_target(&found, 0, 4, doctest).map(|t| t.kind);
        assert_eq!(kind(false), Some(crate::targets::Kind::Test));
        assert_eq!(kind(true), Some(crate::targets::Kind::Doctest));
        let runnable = |args: serde_json::Value| vec![serde_json::json!({ "kind": "cargo", "args": args })];
        assert!(runs_doctest(&runnable(serde_json::json!({ "cargoArgs": ["test", "--doc", "--package", "app"] }))));
        assert!(!runs_doctest(&runnable(serde_json::json!({ "cargoArgs": ["test", "--package", "app", "--lib"] }))));
        assert!(!runs_doctest(&[]));
    }

    #[test]
    fn labels() {
        assert_eq!(usages_label(0), "no usages");
        assert_eq!(usages_label(1), "1 usage");
        assert_eq!(usages_label(3), "3 usages");
        let line = |commit: &str, author: &str, time_ms: f64| BlameLine {
            commit: commit.into(),
            author: author.into(),
            time_ms,
            summary: String::new(),
            origin_path: None,
            origin_line: None,
        };
        let blame = [line("a1", "Ann", 1_000.), line("b2", "Bob", 1_794_000_000_000.), line("000", "x", 0.)];
        assert_eq!(author_label(&blame, 0, 1).as_deref(), Some("Bob +1 2026-11-06"));
        assert_eq!(author_label(&blame, 0, 2).as_deref(), Some("Bob +1 2026-11-06 *"));
        assert_eq!(author_label(&blame, 2, 2).as_deref(), Some("new *"));
        assert_eq!(author_label(&blame, 3, 5), None);
        assert_eq!(day(0), "1970-01-01");
    }

    #[test]
    fn server_lenses_keep_commands_and_drop_reference_counts() {
        let lens = |line: u32, title: &str, command: Option<&str>| CodeLens {
            range: Range::new(Pos::new(line, 3), Pos::new(line, 7)),
            command: command.map(|c| Command { title: title.into(), command: c.into(), arguments: vec![] }),
        };
        let found = server_lenses(vec![
            lens(4, "\u{25b6}\u{fe0e} Run", Some("rust-analyzer.runSingle")),
            lens(1, "2 implementations", Some("rust-analyzer.showReferences")),
            lens(4, "3 references", Some("rust-analyzer.showReferences")),
            lens(4, "1 Reference(s)", Some("csharp.showReferences")),
            lens(4, "2 usages", Some("fake.usages")),
            lens(6, "unresolved", None),
            lens(4, "\u{2699}\u{fe0e} Debug", Some("rust-analyzer.debugSingle")),
        ]);
        let titles: Vec<(u32, &str)> = found.iter().map(|l| (l.at.line, l.title.as_str())).collect();
        assert_eq!(titles, [(1, "2 implementations"), (4, "Run"), (4, "Debug")]);
    }
}
