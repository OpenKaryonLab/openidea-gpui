//! The Hierarchy tool window, as `code-insight/hierarchy.ts`: the call hierarchy (Ctrl+Alt+H) or the type hierarchy
//! (Ctrl+H) of the symbol at the caret, with the levels below a node asked for when it is opened.

use crate::backend::Backend;
use crate::deco_ui::symbol_icon;
use crate::editor::{DocView, EditorArea};
use crate::icons;
use crate::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{DocId, IdeResult, Pos, RequestId};
use ide_host::Host;
use ide_host::ops::{doc as docs, lsp};
use ide_lsp::types::{HierarchyDirection, HierarchyItem};
use std::path::{Path, PathBuf};
use std::sync::Arc;

actions!(hierarchy, [TypeHierarchy, CallHierarchy]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Call,
    Type,
}

#[derive(Clone, Copy, PartialEq)]
enum Load {
    Idle,
    Loading,
    Done(usize),
    Failed,
}

struct Node {
    id: usize,
    item: HierarchyItem,
    depth: usize,
    load: Load,
    open: bool,
    recursion: bool,
}

pub struct HierarchyPanel {
    editors: Entity<EditorArea>,
    backend: Backend,
    mode: Mode,
    direction: HierarchyDirection,
    nodes: Vec<Node>,
    selected: Option<usize>,
    generation: u64,
    next_id: usize,
    loading: bool,
    view: Option<WeakEntity<DocView>>,
}

fn key(item: &HierarchyItem) -> (PathBuf, u32, u32, String) {
    let p = item.selection_range.start;
    (item.path.to_path_buf(), p.line, p.col, item.name.clone())
}

pub fn title(mode: Mode, direction: HierarchyDirection, name: &str) -> String {
    let what = match (mode, direction) {
        (Mode::Call, HierarchyDirection::Incoming) => "Callers",
        (Mode::Call, HierarchyDirection::Outgoing) => "Callees",
        (Mode::Type, HierarchyDirection::Incoming) => "Supertypes",
        (Mode::Type, HierarchyDirection::Outgoing) => "Subtypes",
    };
    format!("{what} of {name}")
}

fn none_found(mode: Mode, direction: HierarchyDirection) -> &'static str {
    match (mode, direction) {
        (Mode::Call, HierarchyDirection::Incoming) => "\u{2014} no callers found",
        (Mode::Call, HierarchyDirection::Outgoing) => "\u{2014} no callees found",
        (Mode::Type, HierarchyDirection::Incoming) => "\u{2014} no supertypes found",
        (Mode::Type, HierarchyDirection::Outgoing) => "\u{2014} no subtypes found",
    }
}

/// Where a node leads: a caller's call site, else the symbol itself.
fn target(mode: Mode, direction: HierarchyDirection, item: &HierarchyItem) -> Pos {
    match (mode, direction, item.from_ranges.first()) {
        (Mode::Call, HierarchyDirection::Incoming, Some(r)) => r.start,
        _ => item.selection_range.start,
    }
}

async fn query(
    host: &Host,
    w: &str,
    doc: DocId,
    path: &Path,
    at: Pos,
    mode: Mode,
    direction: HierarchyDirection,
) -> IdeResult<(Option<HierarchyItem>, Vec<HierarchyItem>)> {
    match mode {
        Mode::Call => {
            let found = lsp::lsp_call_hierarchy(host, w, RequestId::next(), doc, at, direction).await?;
            Ok((found.root, found.items))
        }
        Mode::Type if python::is_python(path) => python::query(host, w, doc, path, at, direction).await,
        Mode::Type => {
            let root = lsp::lsp_prepare_type_hierarchy(host, w, doc, at).await?;
            Ok((root, lsp::lsp_type_hierarchy(host, w, ide_core::RequestId::next(), doc, at, direction).await?))
        }
    }
}

/// The Python type hierarchy, as `pythonHierarchy.ts`: basedpyright and pyrefly have no type-hierarchy
/// provider, so it comes from the project's inheritance graph (every `class X(Base)`, attached roots
/// included), merged with whatever a server does answer.
mod python {
    use super::*;
    use ide_core::{OutlineItem, Range, SymbolKind};
    use ide_host::ops::nav::{self, ClassInheritance};
    use std::collections::{HashMap, HashSet};

    pub(super) fn is_python(path: &Path) -> bool {
        matches!(path.extension().and_then(|e| e.to_str()), Some("py" | "pyi"))
    }

    /// The innermost class whose extent holds `at`.
    pub(super) fn enclosing_class(items: &[OutlineItem], at: Pos) -> Option<&OutlineItem> {
        let holds = |r: &Range| {
            (r.start.line, r.start.col) <= (at.line, at.col) && (at.line, at.col) <= (r.end.line, r.end.col)
        };
        items
            .iter()
            .filter(|i| holds(&i.range))
            .find_map(|i| enclosing_class(&i.children, at).or((i.kind == SymbolKind::Class).then_some(i)))
    }

    pub(super) fn item(class: &ClassInheritance) -> HierarchyItem {
        let start = Pos { line: class.line, col: class.col };
        let end = Pos { line: class.line, col: class.col + class.name.encode_utf16().count() as u32 };
        HierarchyItem {
            name: class.name.clone(),
            kind: SymbolKind::Class,
            detail: None,
            path: class.path.clone(),
            uri: None,
            range: Range { start, end },
            selection_range: Range { start, end },
            from_ranges: Vec::new(),
            from_path: None,
        }
    }

    /// The declarations a base name written in `class` stands for: the one in its own file, else every one.
    fn resolve<'a>(
        by_name: &HashMap<&str, Vec<&'a ClassInheritance>>,
        class: &ClassInheritance,
        base: &str,
    ) -> Vec<&'a ClassInheritance> {
        let named = by_name.get(base).map_or(&[][..], Vec::as_slice);
        match named.iter().find(|c| c.path == class.path) {
            Some(local) => vec![*local],
            None => named.to_vec(),
        }
    }

    /// Supertypes are the whole chain, nearest first; subtypes only the direct ones, each node expanding lazily.
    pub(super) fn related(
        classes: &[ClassInheritance],
        class: &ClassInheritance,
        direction: HierarchyDirection,
    ) -> Vec<HierarchyItem> {
        let key = |c: &ClassInheritance| (c.path.to_path_buf(), c.line, c.col);
        let mut by_name: HashMap<&str, Vec<&ClassInheritance>> = HashMap::new();
        for c in classes {
            by_name.entry(c.name.as_str()).or_default().push(c);
        }
        match direction {
            HierarchyDirection::Incoming => {
                let mut seen = HashSet::from([key(class)]);
                let (mut out, mut level) = (Vec::new(), vec![class]);
                while !level.is_empty() {
                    let mut next = Vec::new();
                    for c in level {
                        for base in &c.bases {
                            for found in resolve(&by_name, c, base) {
                                if seen.insert(key(found)) {
                                    out.push(item(found));
                                    next.push(found);
                                }
                            }
                        }
                    }
                    level = next;
                }
                out
            }
            HierarchyDirection::Outgoing => classes
                .iter()
                .filter(|c| key(c) != key(class))
                .filter(|c| {
                    c.bases
                        .iter()
                        .any(|b| *b == class.name && resolve(&by_name, c, b).iter().any(|r| key(r) == key(class)))
                })
                .map(item)
                .collect(),
        }
    }

    pub(super) async fn query(
        host: &Host,
        w: &str,
        doc: DocId,
        path: &Path,
        at: Pos,
        direction: HierarchyDirection,
    ) -> IdeResult<(Option<HierarchyItem>, Vec<HierarchyItem>)> {
        let outline = docs::doc_outline(host, w, doc).await?;
        let Some(decl) = enclosing_class(&outline, at) else { return Ok((None, Vec::new())) };
        let at = decl.selection_range.start;
        let classes = nav::nav_inheritance(host, w).await?;
        let class = classes.iter().find(|c| &*c.path == path && c.line == at.line && c.name == decl.name);
        let Some(class) = class else { return Ok((None, Vec::new())) };
        let mut items =
            lsp::lsp_type_hierarchy(host, w, ide_core::RequestId::next(), doc, at, direction).await.unwrap_or_default();
        let served: HashSet<_> = items.iter().map(key).collect();
        items.extend(related(&classes, class, direction).into_iter().filter(|i| !served.contains(&key(i))));
        Ok((Some(item(class)), items))
    }
}

/// The level below `item`, asked through a document of its own file.
async fn level(
    host: Arc<Host>,
    w: Arc<str>,
    item: HierarchyItem,
    mode: Mode,
    direction: HierarchyDirection,
) -> IdeResult<Vec<HierarchyItem>> {
    if item.uri.is_some() {
        return Ok(Vec::new());
    }
    let opened = docs::doc_open(&host, &w, item.path.to_path_buf()).await?;
    let found = query(&host, &w, opened.id, &item.path, item.selection_range.start, mode, direction).await;
    docs::doc_close(&host, &w, opened.id).await.ok();
    Ok(found?.1)
}

impl HierarchyPanel {
    pub fn new(editors: Entity<EditorArea>, backend: Backend) -> Self {
        Self {
            editors,
            backend,
            mode: Mode::Call,
            direction: HierarchyDirection::Incoming,
            nodes: Vec::new(),
            selected: None,
            generation: 0,
            next_id: 0,
            loading: false,
            view: None,
        }
    }

    pub fn mode(&self) -> Mode {
        self.mode
    }

    /// The visible rows: name, then the note after it.
    pub fn rows(&self) -> Vec<String> {
        self.visible().into_iter().map(|i| self.nodes[i].item.name.clone()).collect()
    }

    fn visible(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let mut hidden: Option<usize> = None;
        for (i, n) in self.nodes.iter().enumerate() {
            if let Some(d) = hidden {
                if n.depth > d {
                    continue;
                }
                hidden = None;
            }
            out.push(i);
            if !n.open {
                hidden = Some(n.depth);
            }
        }
        out
    }

    fn node(&mut self, item: HierarchyItem, depth: usize, recursion: bool) -> Node {
        self.next_id += 1;
        Node { id: self.next_id, item, depth, load: Load::Idle, open: false, recursion }
    }

    /// Ctrl+H / Ctrl+Alt+H: the hierarchy of the symbol at the caret of `view` replaces the one shown.
    pub fn show(&mut self, mode: Mode, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        self.direction = if self.mode == mode && !self.nodes.is_empty() {
            self.direction
        } else if mode == Mode::Call {
            HierarchyDirection::Incoming
        } else {
            HierarchyDirection::Outgoing
        };
        self.mode = mode;
        self.view = Some(view.downgrade());
        self.reload(view, window, cx);
    }

    fn reload(&mut self, view: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.nodes.clear();
        self.selected = None;
        self.loading = true;
        let (mode, direction) = (self.mode, self.direction);
        let panel = cx.entity();
        let path = view.read(cx).path.clone();
        cx.notify();
        view.update(cx, |v, cx| {
            v.ask(
                move |host, w, _, doc, at| async move {
                    let (root, items) = query(&host, &w, doc, &path, at, mode, direction).await?;
                    Ok((root, items))
                },
                move |_, (root, items), _, cx| panel.update(cx, |p, cx| p.loaded(generation, root, items, cx)),
                window,
                cx,
            )
        });
    }

    fn loaded(
        &mut self,
        generation: u64,
        root: Option<HierarchyItem>,
        items: Vec<HierarchyItem>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.loading = false;
        let Some(root) = root else {
            self.nodes.clear();
            cx.notify();
            return;
        };
        let mut root = self.node(root, 0, false);
        root.open = true;
        root.load = Load::Done(items.len());
        self.nodes.push(root);
        self.insert_children(0, items);
        cx.notify();
    }

    fn insert_children(&mut self, parent: usize, items: Vec<HierarchyItem>) {
        let depth = self.nodes[parent].depth + 1;
        let mut ancestors = vec![key(&self.nodes[parent].item)];
        let mut d = self.nodes[parent].depth;
        for n in self.nodes[..parent].iter().rev() {
            if n.depth < d {
                ancestors.push(key(&n.item));
                d = n.depth;
            }
        }
        let children: Vec<Node> = items
            .into_iter()
            .map(|item| {
                let recursion = ancestors.contains(&key(&item));
                self.node(item, depth, recursion)
            })
            .collect();
        self.nodes[parent].load = Load::Done(children.len());
        self.nodes.splice(parent + 1..parent + 1, children);
    }

    fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(n) = self.nodes.get_mut(i) else { return };
        if n.recursion {
            return;
        }
        n.open = !n.open;
        if n.open && n.load == Load::Idle {
            n.load = Load::Loading;
            let (id, item, generation) = (n.id, n.item.clone(), self.generation);
            let (mode, direction) = (self.mode, self.direction);
            let task = self.backend_call(item, mode, direction, cx);
            cx.spawn(async move |this, cx| {
                let found = task.await;
                this.update(cx, |this, cx| {
                    if this.generation != generation {
                        return;
                    }
                    if let Some(i) = this.nodes.iter().position(|n| n.id == id) {
                        match found {
                            Ok(items) => this.insert_children(i, items),
                            Err(_) => this.nodes[i].load = Load::Failed,
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    fn backend_call(
        &self,
        item: HierarchyItem,
        mode: Mode,
        direction: HierarchyDirection,
        cx: &App,
    ) -> Task<IdeResult<Vec<HierarchyItem>>> {
        self.backend.call_trusted(cx, move |host, w| level(host, w, item, mode, direction))
    }

    fn set_direction(&mut self, direction: HierarchyDirection, window: &mut Window, cx: &mut Context<Self>) {
        if self.direction == direction {
            return;
        }
        self.direction = direction;
        self.refresh(window, cx);
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.view.as_ref().and_then(|v| v.upgrade()) {
            self.reload(&view, window, cx);
        }
    }

    fn open_node(&self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(n) = self.nodes.get(i) else { return };
        let (path, at) = (n.item.path.to_path_buf(), target(self.mode, self.direction, &n.item));
        self.editors.update(cx, |e, cx| e.open(path, Some(at), window, cx));
    }

    fn row(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let n = &self.nodes[i];
        let id = n.id;
        let selected = self.selected == Some(id);
        let calls = n.item.from_ranges.len();
        let file = n
            .item
            .path
            .to_path_buf()
            .file_name()
            .map(|f| format!("{}:{}", f.to_string_lossy(), n.item.selection_range.start.line + 1))
            .unwrap_or_default();
        let expandable = !matches!(n.load, Load::Done(0)) && !n.recursion;
        let name = n.item.name.clone();
        let note = match n.load {
            Load::Done(0) if i == 0 => Some(none_found(self.mode, self.direction).to_owned()),
            Load::Failed => Some("failed to load".to_owned()),
            _ if n.recursion => Some("recursive".to_owned()),
            _ if calls > 1 => Some(format!("({calls} calls)")),
            _ => None,
        };
        div()
            .id(("hierarchy-row", i))
            .debug_selector(move || format!("hierarchy-row-{name}"))
            .w_full()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * n.depth as f32))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .child(
                div()
                    .id(("hierarchy-fold", i))
                    .debug_selector({
                        let name = n.item.name.clone();
                        move || format!("hierarchy-fold-{name}")
                    })
                    .size(px(14.))
                    .flex_none()
                    .when(expandable, |d| {
                        d.child(icons::icon_tinted(
                            if n.open { "chevron-down" } else { "chevron-right" },
                            px(12.),
                            Some(p.fg_muted),
                            cx,
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle(i, cx);
                            cx.stop_propagation();
                        }))
                    }),
            )
            .child(icons::icon(symbol_icon(n.item.kind), metrics::ICON, cx))
            .child(div().flex_none().child(n.item.name.clone()))
            .children(note.map(|t| div().flex_none().text_color(p.fg_muted).child(t)))
            .children(n.item.detail.clone().map(|d| div().truncate().text_color(p.fg_muted).child(d)))
            .child(div().flex_none().text_color(p.fg_muted).text_size(metrics::fs_small()).child(file))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.selected = Some(id);
                this.open_node(i, window, cx);
            }))
            .into_any_element()
    }
}

impl Render for HierarchyPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        if self.nodes.is_empty() {
            let text = if self.loading {
                "Loading\u{2026}"
            } else {
                "Use Call Hierarchy (\u{2303}\u{2325}H) or Type Hierarchy (\u{2303}H) on a symbol to see its hierarchy here"
            };
            return div().id("hierarchy-empty").p(px(12.)).text_color(p.fg_muted).child(text).into_any_element();
        }
        let button = |id: &'static str, icon: &'static str, tip: &'static str, on: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(on, |d| d.bg(p.selected))
                .hover(|d| d.bg(p.hover))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip.to_owned()))
        };
        let (mode, direction) = (self.mode, self.direction);
        let (up, down) = match mode {
            Mode::Call => ("Callers Hierarchy", "Callees Hierarchy"),
            Mode::Type => ("Supertypes Hierarchy", "Subtypes Hierarchy"),
        };
        let toolbar = div()
            .h(px(28.))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .px(px(8.))
            .child(button("hierarchy-up", "arrow-up", up, direction == HierarchyDirection::Incoming).on_click(
                cx.listener(|this, _, window, cx| this.set_direction(HierarchyDirection::Incoming, window, cx)),
            ))
            .child(button("hierarchy-down", "arrow-down", down, direction == HierarchyDirection::Outgoing).on_click(
                cx.listener(|this, _, window, cx| this.set_direction(HierarchyDirection::Outgoing, window, cx)),
            ))
            .child(
                button("hierarchy-refresh", "refresh", "Refresh", false)
                    .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
            )
            .child(div().flex_1().min_w_0().truncate().pl(px(8.)).text_color(p.fg_muted).child(title(
                mode,
                direction,
                &self.nodes[0].item.name,
            )));
        let rows: Vec<AnyElement> = self.visible().into_iter().map(|i| self.row(i, cx)).collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(toolbar)
            .child(div().id("hierarchy-list").flex_1().min_h_0().overflow_y_scroll().px(px(4.)).children(rows))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn titles_follow_mode_and_direction() {
        assert_eq!(title(Mode::Call, HierarchyDirection::Incoming, "main"), "Callers of main");
        assert_eq!(title(Mode::Type, HierarchyDirection::Outgoing, "Base"), "Subtypes of Base");
    }

    #[test]
    fn a_python_base_name_prefers_the_class_of_its_own_file() {
        use ide_host::ops::nav::ClassInheritance;
        let class = |path: &str, line, name: &str, bases: &[&str]| ClassInheritance {
            path: PathBuf::from(path).into(),
            line,
            col: 6,
            name: name.to_owned(),
            bases: bases.iter().map(|b| (*b).to_owned()).collect(),
        };
        let classes = [
            class("a.py", 0, "Base", &[]),
            class("b.py", 0, "Base", &[]),
            class("b.py", 3, "Child", &["Base"]),
            class("c.py", 0, "Other", &["Base"]),
        ];
        let names = |items: Vec<HierarchyItem>| {
            items.into_iter().map(|i| format!("{}:{}", i.path.display(), i.name)).collect::<Vec<_>>()
        };
        let up = |c: &ClassInheritance| names(python::related(&classes, c, HierarchyDirection::Incoming));
        assert_eq!(up(&classes[2]), ["b.py:Base"], "the own file's");
        assert_eq!(up(&classes[3]), ["a.py:Base", "b.py:Base"], "every one, unresolved");
        let down = |c: &ClassInheritance| names(python::related(&classes, c, HierarchyDirection::Outgoing));
        assert_eq!(down(&classes[0]), ["c.py:Other"]);
        assert_eq!(down(&classes[1]), ["b.py:Child", "c.py:Other"]);
    }
}
