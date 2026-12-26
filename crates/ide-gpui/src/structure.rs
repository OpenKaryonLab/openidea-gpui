//! The Structure tool window: the outline of the active file as a tree that follows the caret.

use crate::ctxpop::{self, Row};
use crate::deco_ui::symbol_icon;
use crate::editor::{DocView, EditorArea};
use crate::icons;
use crate::outline::Outline;
use crate::theme::{self, metrics};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{DocId, OutlineItem, Pos, SymbolKind, Visibility};
use ide_lsp::types::HierarchyDirection;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

const MAX_ROWS: usize = 3000;

/// A node told by the names from the root, each with its place among same-named siblings, so it
/// stays the same node when rows are added above it.
type NodePath = Vec<(String, usize)>;

fn node_paths(outline: &Outline) -> Vec<NodePath> {
    let mut seen: HashMap<(Option<usize>, &str), usize> = HashMap::new();
    let mut paths: Vec<NodePath> = Vec::with_capacity(outline.len());
    for i in 0..outline.len() {
        let (parent, name) = (outline.parent(i), outline.node(i).name.as_str());
        let count = seen.entry((parent, name)).or_default();
        let mut path = parent.map(|p| paths[p].clone()).unwrap_or_default();
        path.push((name.to_owned(), *count));
        *count += 1;
        paths.push(path);
    }
    paths
}

fn folded(outline: &Outline, collapsed: &HashSet<NodePath>) -> HashSet<usize> {
    if collapsed.is_empty() {
        return HashSet::new();
    }
    let paths = node_paths(outline);
    (0..paths.len()).filter(|&i| collapsed.contains(&paths[i])).collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    pub alphabetical: bool,
    pub by_visibility: bool,
    pub show_fields: bool,
    pub show_non_public: bool,
    pub show_inherited: bool,
    /// The inherited members under a row for the type that defines them.
    pub by_defining_type: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            alphabetical: false,
            by_visibility: false,
            show_fields: true,
            show_non_public: true,
            show_inherited: false,
            by_defining_type: false,
        }
    }
}

fn is_field(kind: SymbolKind) -> bool {
    matches!(
        kind,
        SymbolKind::Field | SymbolKind::Property | SymbolKind::Variable | SymbolKind::Constant | SymbolKind::EnumMember
    )
}

fn visibility_rank(v: Option<Visibility>) -> u8 {
    match v {
        Some(Visibility::Public) => 0,
        Some(Visibility::Protected) => 1,
        Some(Visibility::Package) => 2,
        Some(Visibility::Private) => 3,
        None => 0,
    }
}

/// A member a type gets from a supertype, shown after its own members.
#[derive(Clone, Debug, PartialEq)]
pub struct Inherited {
    pub name: String,
    pub kind: SymbolKind,
    pub detail: Option<String>,
    pub path: PathBuf,
    pub at: Pos,
    pub owner: String,
    pub owner_kind: SymbolKind,
    pub owner_at: Pos,
}

#[derive(Clone, Copy)]
enum Shown {
    Node(usize),
    Inherited(usize, usize),
    /// The type that defines the inherited member `(type, member)` and those after it.
    Owner(usize, usize),
}

pub struct StructurePanel {
    editors: Entity<EditorArea>,
    filter: Entity<InputState>,
    collapsed: HashSet<NodePath>,
    options: Options,
    menu: Option<Point<Pixels>>,
    path: Option<PathBuf>,
    followed: Option<usize>,
    inherited: HashMap<usize, Vec<Inherited>>,
    loaded: Option<(PathBuf, usize)>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

/// Fuzzy name match: the query's letters appear in order, case ignored.
fn matches(name: &str, query: &str) -> bool {
    let mut letters = name.chars().flat_map(char::to_lowercase);
    query.chars().flat_map(char::to_lowercase).all(|q| letters.any(|c| c == q))
}

/// The rows to show, as node indices: with a query the matches and their ancestors, else every node
/// whose ancestors are all expanded.
pub fn visible(outline: &Outline, query: &str, collapsed: &HashSet<usize>, opts: &Options) -> Vec<usize> {
    let query = query.trim();
    let hidden: Vec<bool> = {
        let mut hidden = vec![false; outline.len()];
        for i in 0..outline.len() {
            let node = outline.node(i);
            let own = (!opts.show_fields && is_field(node.kind))
                || (!opts.show_non_public && node.visibility.is_some_and(|v| v != Visibility::Public));
            hidden[i] = own || outline.parent(i).is_some_and(|p| hidden[p]);
        }
        hidden
    };
    let order = ordered(outline, opts);
    let mut keep = vec![query.is_empty(); outline.len()];
    if !query.is_empty() {
        for i in 0..outline.len() {
            if matches(&outline.node(i).name, query) {
                let mut at = Some(i);
                while let Some(n) = at.filter(|&n| !keep[n]) {
                    keep[n] = true;
                    at = outline.parent(n);
                }
            }
        }
    }
    order
        .into_iter()
        .filter(|&i| {
            keep[i] && !hidden[i] && {
                let mut at = outline.parent(i);
                let mut open = true;
                while let Some(p) = at {
                    open &= !query.is_empty() || !collapsed.contains(&p);
                    at = outline.parent(p);
                }
                open
            }
        })
        .collect()
}

/// Node indices in tree order; siblings sorted when an option asks for it.
fn ordered(outline: &Outline, opts: &Options) -> Vec<usize> {
    if !opts.alphabetical && !opts.by_visibility {
        return (0..outline.len()).collect();
    }
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); outline.len() + 1];
    for i in 0..outline.len() {
        children[outline.parent(i).unwrap_or(outline.len())].push(i);
    }
    for list in &mut children {
        list.sort_by_cached_key(|&i| {
            let n = outline.node(i);
            (
                if opts.by_visibility { visibility_rank(n.visibility) } else { 0 },
                if opts.alphabetical { n.name.to_lowercase() } else { String::new() },
            )
        });
    }
    let mut out = Vec::with_capacity(outline.len());
    let mut stack: Vec<usize> = children[outline.len()].iter().rev().copied().collect();
    while let Some(i) = stack.pop() {
        out.push(i);
        stack.extend(children[i].iter().rev());
    }
    out
}

/// `visible` with each type's inherited members after its own subtree (filtered like the own ones).
fn shown(
    outline: &Outline,
    query: &str,
    collapsed: &HashSet<usize>,
    opts: &Options,
    inherited: &HashMap<usize, Vec<Inherited>>,
) -> Vec<Shown> {
    let rows = visible(outline, query, collapsed, opts);
    if !opts.show_inherited || inherited.is_empty() {
        return rows.into_iter().map(Shown::Node).collect();
    }
    let query = query.trim();
    let mut out = Vec::with_capacity(rows.len());
    let mut open: Vec<(usize, usize)> = Vec::new();
    let flush = |out: &mut Vec<Shown>, t: usize| {
        let mut members: Vec<usize> = (0..inherited[&t].len())
            .filter(|&k| {
                let m = &inherited[&t][k];
                (opts.show_fields || !is_field(m.kind)) && (query.is_empty() || matches(&m.name, query))
            })
            .collect();
        if opts.alphabetical {
            members.sort_by_cached_key(|&k| inherited[&t][k].name.to_lowercase());
        }
        if !opts.by_defining_type {
            out.extend(members.into_iter().map(|k| Shown::Inherited(t, k)));
            return;
        }
        let owner = |k: usize| (&inherited[&t][k].path, inherited[&t][k].owner_at);
        // The types in the order they are found, nearest first, whatever the order of the members.
        for first in (0..inherited[&t].len()).filter(|&k| (0..k).all(|j| owner(j) != owner(k))) {
            let mut own = members.iter().filter(|&&k| owner(k) == owner(first)).peekable();
            if own.peek().is_some() {
                out.push(Shown::Owner(t, first));
                out.extend(own.map(|&k| Shown::Inherited(t, k)));
            }
        }
    };
    for i in rows {
        let d = depth(outline, i);
        while let Some(&(od, t)) = open.last() {
            if d > od {
                break;
            }
            flush(&mut out, t);
            open.pop();
        }
        out.push(Shown::Node(i));
        if inherited.contains_key(&i) {
            open.push((d, i));
        }
    }
    while let Some((_, t)) = open.pop() {
        flush(&mut out, t);
    }
    out
}

fn base_name(name: &str) -> &str {
    name.find(['(', '<']).map_or(name, |i| name[..i].trim_end())
}

fn type_at(items: &[OutlineItem], line: u32) -> Option<&OutlineItem> {
    items.iter().find_map(|i| {
        if i.kind.is_type_like() && i.selection_range.start.line == line {
            return Some(i);
        }
        (i.range.start.line <= line && line <= i.range.end.line).then(|| type_at(&i.children, line)).flatten()
    })
}

const INHERITED_DEPTH: usize = 6;

/// The members each type in `types` (outline node, name position, own member names) gets from its supertypes,
/// nearest first; a server without type hierarchy gives none.
async fn inherited_members(
    host: &ide_host::Host,
    window: &str,
    doc: DocId,
    path: PathBuf,
    types: Vec<(usize, Pos, HashSet<String>)>,
) -> Vec<(usize, Vec<Inherited>)> {
    use ide_host::ops::{doc as docs, lsp};
    let mut outlines: HashMap<PathBuf, Vec<OutlineItem>> = HashMap::new();
    let mut found = Vec::new();
    for (node, pos, mut taken) in types {
        let mut level = vec![(path.clone(), pos)];
        let mut seen = HashSet::new();
        let mut members = Vec::new();
        for _ in 0..INHERITED_DEPTH {
            let mut next = Vec::new();
            for (from, at) in std::mem::take(&mut level) {
                let opened = if from == path { None } else { docs::doc_open(host, window, from.clone()).await.ok() };
                let id = opened.as_ref().map_or(doc, |o| o.id);
                let supers = lsp::lsp_type_hierarchy(
                    host,
                    window,
                    ide_core::RequestId::next(),
                    id,
                    at,
                    HierarchyDirection::Incoming,
                )
                .await;
                if let Some(o) = opened {
                    docs::doc_close(host, window, o.id).await.ok();
                }
                for s in supers.unwrap_or_default().into_iter().filter(|s| s.uri.is_none()) {
                    let (sp, line) = (s.path.to_path_buf(), s.selection_range.start.line);
                    if !seen.insert((sp.clone(), line)) {
                        continue;
                    }
                    next.push((sp.clone(), s.selection_range.start));
                    if !outlines.contains_key(&sp) {
                        let items = if sp == path {
                            docs::commands::doc_outline(host, window, doc).await.ok()
                        } else if let Ok(o) = docs::doc_open(host, window, sp.clone()).await {
                            let items = docs::commands::doc_outline(host, window, o.id).await.ok();
                            docs::doc_close(host, window, o.id).await.ok();
                            items
                        } else {
                            None
                        };
                        outlines.insert(sp.clone(), items.unwrap_or_default());
                    }
                    let declaration = type_at(&outlines[&sp], line);
                    let owner_kind = declaration.map_or(SymbolKind::Class, |t| t.kind);
                    let declared: Vec<_> = declaration
                        .map(|t| t.children.as_slice())
                        .unwrap_or_default()
                        .iter()
                        .filter(|m| m.kind != SymbolKind::Constructor && !m.kind.is_type_like())
                        .filter(|m| !taken.contains(base_name(&m.name)))
                        .collect();
                    let names: Vec<String> = declared.iter().map(|m| base_name(&m.name).to_owned()).collect();
                    members.extend(declared.into_iter().map(|m| Inherited {
                        name: m.name.clone(),
                        kind: m.kind,
                        detail: m.detail.clone(),
                        path: sp.clone(),
                        at: m.selection_range.start,
                        owner: base_name(&s.name).to_owned(),
                        owner_kind,
                        owner_at: s.selection_range.start,
                    }));
                    taken.extend(names);
                }
            }
            if next.is_empty() {
                break;
            }
            level = next;
        }
        if !members.is_empty() {
            found.push((node, members));
        }
    }
    found
}

fn depth(outline: &Outline, mut i: usize) -> usize {
    let mut d = 0;
    while let Some(p) = outline.parent(i) {
        d += 1;
        i = p;
    }
    d
}

impl StructurePanel {
    pub fn new(editors: Entity<EditorArea>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter"));
        let subscriptions = vec![
            cx.observe(&editors, |_, _, cx| cx.notify()),
            cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        Self {
            editors,
            filter,
            collapsed: HashSet::new(),
            options: Options::default(),
            menu: None,
            path: None,
            followed: None,
            inherited: HashMap::new(),
            loaded: None,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    pub fn options(&self) -> Options {
        self.options
    }

    pub fn set_options(&mut self, options: Options, cx: &mut Context<Self>) {
        self.options = options;
        cx.notify();
    }

    pub fn filter(&self) -> &Entity<InputState> {
        &self.filter
    }

    /// The names of the rows shown for the active file.
    pub fn rows(&self, cx: &App) -> Vec<String> {
        let Some(view) = self.editors.read(cx).active().cloned() else { return Vec::new() };
        let view = view.read(cx);
        let outline = &view.decor.outline;
        let query = self.filter.read(cx).value().to_string();
        shown(outline, &query, &folded(outline, &self.collapsed), &self.options, &self.inherited)
            .into_iter()
            .map(|r| match r {
                Shown::Node(i) => outline.node(i).name.clone(),
                Shown::Inherited(t, k) => self.inherited[&t][k].name.clone(),
                Shown::Owner(t, k) => self.inherited[&t][k].owner.clone(),
            })
            .collect()
    }

    /// The name of the row the caret is in.
    pub fn followed(&self, cx: &App) -> Option<String> {
        let view = self.editors.read(cx).active().cloned()?;
        let view = view.read(cx);
        let i = self.followed?;
        (i < view.decor.outline.len()).then(|| view.decor.outline.node(i).name.clone())
    }
}

impl StructurePanel {
    /// Asks the server for the supertypes' members of the types in `view`, once per file and outline.
    fn load_inherited(&mut self, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let (path, types, key) = {
            let v = view.read(cx);
            let outline = &v.decor.outline;
            let types: Vec<_> = (0..outline.len())
                .filter(|&i| outline.node(i).kind.is_type_like())
                .map(|i| {
                    let own = (i + 1..outline.len()).filter(|&j| outline.parent(j) == Some(i));
                    let own = own.map(|j| base_name(&outline.node(j).name).to_owned()).collect();
                    let at = outline.node(i).at;
                    (i, Pos::new(at.0, at.1), own)
                })
                .collect();
            (v.path.clone(), types, (v.path.clone(), outline.len()))
        };
        if self.loaded.as_ref() == Some(&key) {
            return;
        }
        self.loaded = Some(key.clone());
        self.inherited.clear();
        if types.is_empty() {
            return;
        }
        let panel = cx.entity();
        view.update(cx, |v, cx| {
            v.ask(
                move |host, w, _, doc, _| async move { Ok(inherited_members(&host, &w, doc, path, types).await) },
                move |_, found, _, cx| {
                    panel.update(cx, |p, cx| {
                        if p.loaded.as_ref() == Some(&key) {
                            p.inherited = found.into_iter().collect();
                            cx.notify();
                        }
                    })
                },
                window,
                cx,
            )
        });
    }

    /// An inherited member, or (`owner`) the type that defines it.
    fn inherited_row(&self, t: usize, k: usize, owner: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let Some(m) = self.inherited.get(&t).and_then(|l| l.get(k)).cloned() else { return div().into_any_element() };
        let editors = self.editors.clone();
        let (kind, name, at) = if owner { (m.owner_kind, m.owner.clone(), m.owner_at) } else { (m.kind, m.name, m.at) };
        let path = m.path;
        let under_owner = self.options.by_defining_type && !owner;
        let depth = self.editors.read(cx).active().map_or(0, |v| depth(&v.read(cx).decor.outline, t) + 1);
        let depth = depth + usize::from(under_owner);
        div()
            .id((if owner { "structure-owner-row" } else { "structure-inherited-row" }, t * 10_000 + k))
            .debug_selector({
                let name = name.clone();
                move || format!("structure-{}-{name}", if owner { "owner" } else { "inherited" })
            })
            .w_full()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * depth as f32 + 18.))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .text_color(p.fg_muted)
            .hover(|d| d.bg(p.hover))
            .child(icons::icon(symbol_icon(kind), metrics::ICON, cx))
            .child(div().truncate().child(name))
            .when(!owner && !under_owner, |d| {
                d.child(div().truncate().text_size(metrics::fs_small()).child(format!("\u{2191}{}", m.owner)))
            })
            .on_click(move |_, window, cx| {
                editors.update(cx, |e, cx| e.open(path.clone(), Some(at), window, cx));
            })
            .into_any_element()
    }

    fn row(
        &self,
        view: &Entity<DocView>,
        i: usize,
        current: Option<usize>,
        collapsed: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let v = view.read(cx);
        let changed = self.editors.read(cx).mark(view, cx).0.map(|kind| crate::tree::status_colour(kind, &p));
        let outline = &v.decor.outline;
        let node = outline.node(i).clone();
        let has_children = i + 1 < outline.len() && outline.parent(i + 1) == Some(i);
        let selected = current == Some(i);
        let at = Pos::new(node.at.0, node.at.1);
        let target = view.clone();
        let outline_of = view.clone();
        // A test title can be long: its name gives way, the modifiers after it stay whole.
        let test = matches!(node.kind, SymbolKind::Test | SymbolKind::TestSuite);
        let label = node.name.clone();
        div()
            .id(("structure-row", i))
            .w_full()
            .debug_selector(move || format!("structure-row-{label}"))
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * depth(outline, i) as f32))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .overflow_hidden()
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().id(("structure-fold", i)).size(px(14.)).flex_none().when(has_children, |d| {
                d.child(icons::icon_tinted(
                    if collapsed { "chevron-right" } else { "chevron-down" },
                    px(12.),
                    Some(p.fg_muted),
                    cx,
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let Some(path) = node_paths(&outline_of.read(cx).decor.outline).into_iter().nth(i) else { return };
                    if !this.collapsed.remove(&path) {
                        this.collapsed.insert(path);
                    }
                    cx.notify();
                    cx.stop_propagation();
                }))
            }))
            .child(icons::icon(symbol_icon(node.kind), metrics::ICON, cx))
            .child(
                div()
                    .when(!test, |d| d.flex_none())
                    .when(test, |d| d.min_w_0().truncate())
                    .when_some(changed, |d, colour| d.text_color(colour))
                    .debug_selector({
                        let name = node.name.clone();
                        move || format!("structure-name-{name}")
                    })
                    .child(node.name.clone()),
            )
            .children(node.detail.map(|d| {
                div()
                    .when(test, |d| d.flex_none())
                    .when(!test, |d| d.flex_1().min_w_0().truncate())
                    .text_color(p.fg_muted)
                    .text_size(metrics::fs_small())
                    .child(d)
            }))
            .on_click(move |_, window, cx| target.update(cx, |v, cx| v.goto(at, window, cx)))
            .into_any_element()
    }
}

impl Render for StructurePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let active = self.editors.read(cx).active().cloned();
        let path = active.as_ref().map(|v| v.read(cx).path.clone());
        if path != self.path {
            self.path = path;
            self.collapsed.clear();
            self.followed = None;
        }
        let Some(view) = active else {
            return div().p(px(12.)).text_color(p.fg_muted).child("No structure to show").into_any_element();
        };
        if self.options.show_inherited {
            self.load_inherited(&view, window, cx);
        }
        let (rows, folded, current, header) = {
            let v = view.read(cx);
            let outline = &v.decor.outline;
            let query = self.filter.read(cx).value().to_string();
            let line = v.cursor(cx).line;
            let current = outline.chain(line).last().copied();
            let folded = folded(outline, &self.collapsed);
            let rows: Vec<Shown> =
                shown(outline, &query, &folded, &self.options, &self.inherited).into_iter().take(MAX_ROWS).collect();
            (rows, folded, current, v.path.file_name().map(|n| n.to_string_lossy().to_string()))
        };
        if self.followed != current {
            if let Some(at) = current.and_then(|c| rows.iter().position(|r| matches!(r, Shown::Node(n) if *n == c))) {
                self.scroll.scroll_to_item(at, ScrollStrategy::Nearest);
            }
            self.followed = current;
        }
        let o = self.options;
        let narrowed = o != Options::default();
        let button = div()
            .id("structure-filter")
            .debug_selector(|| "structure-filter".to_owned())
            .size(px(22.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(narrowed, |d| d.bg(p.selected))
            .hover(|d| d.bg(p.hover))
            .child(icons::icon("filter", metrics::ICON, cx))
            .tooltip(theme::tooltip("View Options".to_owned()))
            .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                this.menu = Some(e.position());
                cx.notify();
            }));
        let menu = self.menu.map(|at| {
            let rows = [
                Row::item(0, "Sort Alphabetically").active(o.alphabetical),
                Row::item(1, "Sort by Visibility").active(o.by_visibility),
                Row::Sep,
                Row::item(2, "Show Fields").active(o.show_fields),
                Row::item(3, "Show Non-Public").active(o.show_non_public),
                Row::item(4, "Show Inherited").active(o.show_inherited),
                Row::item(5, "Methods by Defining Type").active(o.by_defining_type),
            ];
            let (pick, close) = (cx.entity(), cx.entity());
            ctxpop::menu(
                "structure-menu",
                at,
                &rows,
                move |which| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |this, cx| {
                            let mut o = this.options;
                            match which {
                                0 => o.alphabetical = !o.alphabetical,
                                1 => o.by_visibility = !o.by_visibility,
                                2 => o.show_fields = !o.show_fields,
                                3 => o.show_non_public = !o.show_non_public,
                                4 => o.show_inherited = !o.show_inherited,
                                _ => o.by_defining_type = !o.by_defining_type,
                            }
                            this.menu = None;
                            this.set_options(o, cx);
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let count = rows.len();
        let list = uniform_list(
            "structure-list",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                range
                    .map(|n| match rows[n] {
                        Shown::Node(i) => this.row(&view, i, current, folded.contains(&i), cx),
                        Shown::Inherited(t, k) => this.inherited_row(t, k, false, cx),
                        Shown::Owner(t, k) => this.inherited_row(t, k, true, cx),
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0()
        .px(px(4.));
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .p(px(6.))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .debug_selector(|| "structure-toolbar".to_owned())
                    .child(div().flex_1().min_w(px(100.)).child(Input::new(&self.filter)))
                    .child(button),
            )
            .children(header.map(|h| div().px(px(10.)).h(metrics::row()).flex_none().text_color(p.fg_muted).child(h)))
            .child(list)
            .children(menu)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_core::{OutlineItem, Range, SymbolKind, Visibility};

    fn item(name: &str, children: Vec<OutlineItem>) -> OutlineItem {
        let at = Pos::new(0, 0);
        OutlineItem {
            name: name.into(),
            kind: SymbolKind::Function,
            detail: None,
            range: Range { start: at, end: at },
            selection_range: Range { start: at, end: at },
            children,
            visibility: None,
            implements: None,
            self_type: None,
        }
    }

    #[test]
    fn collapsing_hides_children_and_a_query_keeps_ancestors() {
        let outline =
            Outline::new(&[item("Outer", vec![item("inner_fn", vec![]), item("other", vec![])]), item("Last", vec![])]);
        assert_eq!(visible(&outline, "", &HashSet::new(), &Options::default()), vec![0, 1, 2, 3]);
        assert_eq!(visible(&outline, "", &HashSet::from([0]), &Options::default()), vec![0, 3]);
        assert_eq!(visible(&outline, "inf", &HashSet::from([0]), &Options::default()), vec![0, 1]);
        assert!(matches("inner_fn", "IF"));
    }

    #[test]
    fn a_collapsed_suite_stays_collapsed_when_a_test_is_added_above() {
        let tree = |first: &[&str]| {
            let suite = |name: &str| item(name, vec![item("adds", vec![])]);
            let mut roots: Vec<OutlineItem> = first.iter().map(|n| item(n, vec![])).collect();
            roots.extend([suite("Cart"), suite("Cart"), suite("Wishlist")]);
            Outline::new(&roots)
        };
        let before = tree(&[]);
        let collapsed = HashSet::from([node_paths(&before)[2].clone()]);
        assert_eq!(folded(&before, &collapsed), HashSet::from([2]));
        let after = tree(&["it_new"]);
        assert_eq!(folded(&after, &collapsed), HashSet::from([3]));
        assert_eq!(visible(&after, "", &folded(&after, &collapsed), &Options::default()), vec![0, 1, 2, 3, 5, 6]);
    }

    #[test]
    fn inherited_members_are_grouped_by_the_type_that_defines_them() {
        let member = |name: &str, owner: &str, line| Inherited {
            name: name.into(),
            kind: SymbolKind::Method,
            detail: None,
            path: "/p/a.java".into(),
            at: Pos::new(line + 1, 0),
            owner: owner.into(),
            owner_kind: SymbolKind::Class,
            owner_at: Pos::new(line, 0),
        };
        let mut class = item("Derived", vec![item("own", vec![])]);
        class.kind = SymbolKind::Class;
        let outline = Outline::new(&[class, item("last", vec![])]);
        let inherited =
            HashMap::from([(0, vec![member("zoom", "Near", 10), member("run", "Far", 20), member("add", "Near", 10)])]);
        let rows = |query: &str, opts: Options| -> Vec<String> {
            shown(&outline, query, &HashSet::new(), &opts, &inherited)
                .into_iter()
                .map(|r| match r {
                    Shown::Node(i) => outline.node(i).name.clone(),
                    Shown::Inherited(t, k) => inherited[&t][k].name.clone(),
                    Shown::Owner(t, k) => format!("<{}>", inherited[&t][k].owner),
                })
                .collect()
        };
        let all = Options { show_inherited: true, ..Options::default() };
        assert_eq!(rows("", all), ["Derived", "own", "zoom", "run", "add", "last"]);
        let grouped = Options { by_defining_type: true, ..all };
        assert_eq!(rows("", grouped), ["Derived", "own", "<Near>", "zoom", "add", "<Far>", "run", "last"]);
        let sorted = Options { alphabetical: true, ..grouped };
        assert_eq!(rows("", sorted), ["Derived", "own", "<Near>", "add", "zoom", "<Far>", "run", "last"]);
    }

    #[test]
    fn options_sort_the_siblings_and_hide_fields_and_non_public() {
        let mut field = item("zeta", vec![]);
        field.kind = SymbolKind::Field;
        let mut private = item("beta", vec![]);
        private.visibility = Some(Visibility::Private);
        let outline = Outline::new(&[item("Class", vec![field, private, item("alpha", vec![])])]);
        let all = Options::default();
        assert_eq!(visible(&outline, "", &HashSet::new(), &all), vec![0, 1, 2, 3]);
        let sorted = Options { alphabetical: true, ..all };
        let names = |o: &Options| {
            visible(&outline, "", &HashSet::new(), o)
                .into_iter()
                .map(|i| outline.node(i).name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&sorted), ["Class", "alpha", "beta", "zeta"]);
        assert_eq!(names(&Options { by_visibility: true, ..all }), ["Class", "zeta", "alpha", "beta"]);
        assert_eq!(names(&Options { show_fields: false, show_non_public: false, ..all }), ["Class", "alpha"]);
    }
}
