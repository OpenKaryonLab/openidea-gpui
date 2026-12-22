//! A .NET assembly opened as an editor tab (dotPeek's Assembly Explorer): its namespaces, types and members, listed by
//! ILSpy's `ilspycmd`. Enter or a double click on a type or member opens it decompiled to read-only C#, Show IL opens
//! its IL. A forwarded type opens the assembly it lives in when that one sits in the same folder.

use crate::backend::Backend;
use crate::ctxpop::{self, Row};
use crate::icons;
use crate::theme::{self, metrics};
use crate::toolprompt::ToolPrompts;
use crate::workspace::Workspace;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::error::{ErrorData, ErrorKind};
use ide_core::{IdeError, Pos, RequestId};
use ide_host::ops::assembly::{self as ops, AssemblyMember, AssemblyType, MemberKind, TypeKind};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

actions!(assembly, [Decompile, ShowIl]);

pub const CONTEXT: &str = "AssemblyView";
const TOOL: &str = "ilspycmd";

pub fn tab_key(path: &Path) -> String {
    format!("assembly:{}", path.display())
}

/// Whether `path` opens as an assembly: the extension of one, and a CLI header (a native library has none).
pub fn opens(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    matches!(ext.as_deref(), Some("dll" | "exe" | "winmd")) && ops::is_assembly(path)
}

/// `` Box`2 `` → `Box<T1, T2>`, `` Box`1 `` → `Box<T>`: the parameters' names are not listed.
fn type_label(segment: &str) -> String {
    let Some((name, arity)) = segment.split_once('`') else { return segment.to_owned() };
    match arity.parse::<usize>() {
        Ok(1) => format!("{name}<T>"),
        Ok(n) if n > 1 => format!("{name}<{}>", (1..=n).map(|i| format!("T{i}")).collect::<Vec<_>>().join(", ")),
        _ => name.to_owned(),
    }
}

/// The last part of a metadata name: `` Ns.Box`1+Inner `` → `Inner`, `Ns.Box` → `Box`.
fn own_name(name: &str) -> &str {
    let own = name.rsplit('+').next().unwrap_or(name);
    if own.len() < name.len() { own } else { own.rsplit('.').next().unwrap_or(own) }
}

fn namespace_of(name: &str) -> &str {
    name.split('+').next().and_then(|top| top.rsplit_once('.')).map_or("", |(ns, _)| ns)
}

/// A constructor reads as C# declares it.
fn member_label(type_name: &str, member: &AssemblyMember) -> String {
    let own = type_label(own_name(type_name));
    let own = own.split('<').next().unwrap_or_default();
    match (member.kind, member.name.as_str()) {
        (MemberKind::Constructor, ".cctor") => format!("static {own}"),
        (MemberKind::Constructor, _) => own.to_owned(),
        _ => member.name.clone(),
    }
}

/// Orders runs of digits by value, so `` Action`2 `` comes before `` Action`10 ``.
fn natural(name: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut rest = name;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        let (text, tail) = rest.split_at(digits);
        let end = tail.find(|c: char| !c.is_ascii_digit()).unwrap_or(tail.len());
        out.push((text.to_lowercase(), tail[..end].parse().unwrap_or(0)));
        rest = &tail[end..];
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Namespace(String),
    Type(AssemblyType),
    Member(String, AssemblyMember),
    /// A type's members are being listed.
    Loading,
}

impl Node {
    fn key(&self) -> String {
        match self {
            Node::Namespace(name) => format!("n:{name}"),
            Node::Type(t) => format!("t:{}", t.name),
            Node::Member(ty, m) => format!("m:{ty}:{:?}:{}", m.kind, m.name),
            Node::Loading => String::new(),
        }
    }

    pub fn label(&self) -> String {
        match self {
            // As ILSpy shows the global namespace.
            Node::Namespace(name) if name.is_empty() => "-".to_owned(),
            Node::Namespace(name) => name.clone(),
            Node::Type(t) => type_label(own_name(&t.name)),
            Node::Member(ty, m) => member_label(ty, m),
            Node::Loading => crate::locale::text("Loading\u{2026}").to_string(),
        }
    }

    fn icon(&self) -> Option<&'static str> {
        Some(match self {
            Node::Namespace(_) => "symbol-namespace",
            Node::Type(t) => match t.kind {
                Some(TypeKind::Interface) => "symbol-interface",
                Some(TypeKind::Struct) => "symbol-struct",
                Some(TypeKind::Enum) => "symbol-enum",
                Some(TypeKind::Class) => "symbol-class",
                // Only its own assembly knows what a forwarded type is.
                Some(TypeKind::Delegate) | None => "symbol-type",
            },
            Node::Member(_, m) => match m.kind {
                MemberKind::Field | MemberKind::Event => "symbol-field",
                MemberKind::Constructor => "symbol-constructor",
                MemberKind::Method => "symbol-method",
                MemberKind::Property => "symbol-property",
            },
            Node::Loading => return None,
        })
    }

    fn expandable(&self) -> bool {
        matches!(self, Node::Namespace(_)) || matches!(self, Node::Type(t) if t.forwarded_to.is_none())
    }

    fn forwarded(&self) -> Option<&str> {
        match self {
            Node::Type(t) => t.forwarded_to.as_deref(),
            _ => None,
        }
    }

    fn has_code(&self) -> bool {
        matches!(self, Node::Type(_) | Node::Member(..))
    }
}

/// Types by where they stand: a namespace's own, or nested in another listed type.
#[derive(Default)]
struct Types {
    namespaces: BTreeMap<String, Vec<AssemblyType>>,
    nested: HashMap<String, Vec<AssemblyType>>,
}

fn arrange(mut types: Vec<AssemblyType>) -> Types {
    types.sort_by_cached_key(|t| natural(&t.name));
    let names: HashSet<String> = types.iter().map(|t| t.name.clone()).collect();
    let mut out = Types::default();
    for t in types {
        match t.name.rsplit_once('+').filter(|(parent, _)| names.contains(*parent)) {
            Some((parent, _)) => out.nested.entry(parent.to_owned()).or_default().push(t),
            None => out.namespaces.entry(namespace_of(&t.name).to_owned()).or_default().push(t),
        }
    }
    out
}

enum State {
    Loading,
    Ready(Types),
    Missing,
    Cancelled,
    Failed(String),
}

pub struct AssemblyView {
    workspace: WeakEntity<Workspace>,
    prompts: Entity<ToolPrompts>,
    backend: Backend,
    pub path: PathBuf,
    state: State,
    members: HashMap<String, Option<Vec<AssemblyMember>>>,
    open: HashSet<String>,
    selected: Option<String>,
    rows: Arc<Vec<(usize, Node)>>,
    loading: Option<RequestId>,
    /// The decompile under way and what it is of.
    working: Option<(RequestId, String)>,
    menu: Option<Point<Pixels>>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _prompts: Subscription,
}

impl Focusable for AssemblyView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Drop for AssemblyView {
    fn drop(&mut self) {
        for request in self.loading.take().into_iter().chain(self.working.take().map(|w| w.0)) {
            self.backend.host.cancel_request(request);
        }
    }
}

fn is_missing(e: &IdeError) -> bool {
    matches!(&e.data, Some(ErrorData::Tool { tool, missing: true }) if tool == TOOL)
}

impl AssemblyView {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        prompts: Entity<ToolPrompts>,
        backend: Backend,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        // ILSpy arrived through the prompt's Install button: list the types without another click.
        let mut installing = false;
        let _prompts = cx.observe(&prompts, move |this: &mut Self, prompts, cx| {
            let now = prompts.read(cx).is_running(TOOL);
            if std::mem::replace(&mut installing, now) && !now && matches!(this.state, State::Missing) {
                this.load(cx);
            }
            cx.notify();
        });
        let mut this = Self {
            workspace,
            prompts,
            backend,
            path,
            state: State::Loading,
            members: HashMap::new(),
            open: HashSet::new(),
            selected: None,
            rows: Arc::default(),
            loading: None,
            working: None,
            menu: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _prompts,
        };
        this.load(cx);
        this
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        let (request, path) = (RequestId::next(), self.path.clone());
        self.state = State::Loading;
        self.loading = Some(request);
        let task = self.backend.call(cx, move |host, _| async move { ops::assembly_types(&host, request, path).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.loading != Some(request) {
                    return;
                }
                this.loading = None;
                this.state = match result {
                    Ok(types) => State::Ready(arrange(types)),
                    Err(e) if e.kind == ErrorKind::Cancelled => State::Cancelled,
                    Err(e) if is_missing(&e) => State::Missing,
                    Err(e) => State::Failed(e.message),
                };
                this.changed(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The rows shown: depth and node.
    pub fn rows(&self) -> &[(usize, Node)] {
        &self.rows
    }

    pub fn missing(&self) -> bool {
        matches!(self.state, State::Missing)
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        let mut rows = Vec::new();
        if let State::Ready(types) = &self.state {
            for (name, own) in &types.namespaces {
                let node = Node::Namespace(name.clone());
                let open = self.open.contains(&node.key());
                rows.push((0, node));
                if open {
                    own.iter().for_each(|t| self.push_type(types, t, 1, &mut rows));
                }
            }
        }
        if self.selected.is_none() {
            self.selected = rows.first().map(|(_, n)| n.key());
        }
        self.rows = Arc::new(rows);
        cx.notify();
    }

    fn push_type(&self, types: &Types, t: &AssemblyType, depth: usize, rows: &mut Vec<(usize, Node)>) {
        let node = Node::Type(t.clone());
        let open = self.open.contains(&node.key());
        rows.push((depth, node));
        if !open {
            return;
        }
        for inner in types.nested.get(&t.name).into_iter().flatten() {
            self.push_type(types, inner, depth + 1, rows);
        }
        match self.members.get(&t.name) {
            Some(Some(members)) => {
                rows.extend(members.iter().map(|m| (depth + 1, Node::Member(t.name.clone(), m.clone()))))
            }
            _ => rows.push((depth + 1, Node::Loading)),
        }
    }

    fn at(&self) -> Option<usize> {
        let key = self.selected.as_ref()?;
        self.rows.iter().position(|(_, n)| n.key() == *key)
    }

    pub fn selected(&self) -> Option<Node> {
        self.at().map(|i| self.rows[i].1.clone())
    }

    pub fn select(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some((_, node)) = self.rows.get(i).filter(|(_, n)| *n != Node::Loading) {
            self.selected = Some(node.key());
            self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    pub fn set_open(&mut self, i: usize, open: bool, cx: &mut Context<Self>) {
        let Some((_, node)) = self.rows.get(i).filter(|(_, n)| n.expandable()).cloned() else { return };
        if !open {
            self.open.remove(&node.key());
            return self.changed(cx);
        }
        self.open.insert(node.key());
        if let Node::Type(t) = &node
            && !self.members.contains_key(&t.name)
        {
            self.load_members(t.name.clone(), cx);
        }
        self.changed(cx);
    }

    fn load_members(&mut self, name: String, cx: &mut Context<Self>) {
        self.members.insert(name.clone(), None);
        let (path, of) = (self.path.clone(), name.clone());
        let task = self
            .backend
            .call(cx, move |host, _| async move { ops::assembly_members(&host, RequestId::next(), path, of).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(e) = &result {
                    if is_missing(e) {
                        this.state = State::Missing;
                    } else {
                        this.report(
                            crate::locale::message("Cannot list the members of {name}", "name", &name),
                            &e.message,
                            cx,
                        );
                    }
                }
                // The type still lists its nested types.
                this.members.insert(name, Some(result.unwrap_or_default()));
                this.changed(cx);
            })
            .ok();
        })
        .detach();
    }

    fn report(&self, title: String, detail: &str, cx: &mut Context<Self>) {
        let text = if detail.is_empty() { title } else { format!("{title}: {detail}") };
        self.workspace.update(cx, |w, cx| w.notify(crate::prompt::Level::Error, text, cx)).ok();
    }

    /// Opens `node` decompiled, or its IL.
    pub fn activate(&mut self, node: Node, il: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = node.forwarded() {
            if il {
                return;
            }
            let beside = self.path.with_file_name(format!("{target}.dll"));
            let file = self.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let text =
                crate::locale::messages("{target} is not next to {file}", &[("target", target), ("file", &file)]);
            self.workspace
                .update(cx, |w, cx| match ops::is_assembly(&beside) {
                    true => w.open_file(beside, None, window, cx),
                    false => w.notify(crate::prompt::Level::Info, text, cx),
                })
                .ok();
            return;
        }
        let (type_name, member) = match &node {
            Node::Type(t) => (t.name.clone(), None),
            Node::Member(ty, m) => (ty.clone(), Some(m.name.clone())),
            _ => return,
        };
        let (request, path, label) = (RequestId::next(), self.path.clone(), node.label());
        if let Some((old, _)) = self.working.replace((request, label.clone())) {
            self.backend.host.cancel_request(old);
        }
        let task = self.backend.call(cx, move |host, _| async move {
            ops::assembly_decompile(&host, request, path, type_name, member, il).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.working.as_ref().is_none_or(|(id, _)| *id != request) {
                    return;
                }
                this.working = None;
                match result {
                    Ok(target) => {
                        let (path, at) = (target.path.into_path_buf(), Pos { line: target.line, col: 0 });
                        this.workspace.update(cx, |w, cx| w.open_file(path, Some(at), window, cx)).ok();
                    }
                    Err(e) if e.kind == ErrorKind::Cancelled => {}
                    Err(e) if is_missing(&e) => this.state = State::Missing,
                    Err(e) => {
                        let title = if il { "Cannot show the IL of {name}" } else { "Cannot decompile {name}" };
                        this.report(crate::locale::message(title, "name", &label), &e.message, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.loading.take() {
            self.backend.host.cancel_request(request);
            self.state = State::Cancelled;
        }
        if let Some((request, _)) = self.working.take() {
            self.backend.host.cancel_request(request);
        }
        cx.notify();
    }

    fn install(&mut self, cx: &mut Context<Self>) {
        self.prompts.update(cx, |p, cx| {
            p.install(TOOL.to_owned(), "ILSpy".to_owned(), cx);
            cx.notify();
        });
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.modifiers.modified() && !(e.keystroke.modifiers.shift && e.keystroke.key == "f10") {
            return;
        }
        let Some(at) = self.at() else { return };
        let last = self.rows.len().saturating_sub(1);
        let (depth, node) = self.rows[at].clone();
        let open = self.open.contains(&node.key());
        match e.keystroke.key.as_str() {
            "up" => self.select(at.saturating_sub(1), cx),
            "down" => self.select((at + 1).min(last), cx),
            "home" => self.select(0, cx),
            "end" => self.select(last, cx),
            "right" if node.expandable() && !open => self.set_open(at, true, cx),
            "right" => self.select((at + 1).min(last), cx),
            "left" if open => self.set_open(at, false, cx),
            "left" => {
                if let Some(parent) = self.rows[..at].iter().rposition(|(d, _)| *d < depth) {
                    self.select(parent, cx)
                }
            }
            "enter" if node.has_code() => self.activate(node, false, window, cx),
            "enter" => self.set_open(at, !open, cx),
            "f10" | "menu" if node.has_code() => {
                let bounds = self.scroll.0.borrow().base_handle.bounds();
                self.menu = Some(bounds.origin + point(px(24.), metrics::row()));
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn run_selected(&mut self, il: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(node) = self.selected().filter(Node::has_code) {
            self.activate(node, il, window, cx);
        }
    }

    fn row(&self, i: usize, depth: usize, node: &Node, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let key = node.key();
        let selected = !key.is_empty() && self.selected.as_ref() == Some(&key);
        let open = self.open.contains(&key);
        let label = node.label();
        let forwarded = node.forwarded().map(|to| crate::locale::message("forwarded to {name}", "name", to));
        let selector = label.clone();
        div()
            .id(("assembly-row", i))
            .debug_selector(move || format!("assembly-row-{selector}"))
            .w_full()
            .h(metrics::row())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * depth as f32))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .when(selected, |d| d.bg(p.selected))
            .when(!selected && *node != Node::Loading, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().id(("assembly-fold", i)).size(px(14.)).flex_none().when(node.expandable(), |d| {
                d.child(icons::icon_tinted(
                    if open { "chevron-down" } else { "chevron-right" },
                    px(12.),
                    Some(p.fg_muted),
                    cx,
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select(i, cx);
                    this.set_open(i, !open, cx);
                    cx.stop_propagation();
                }))
            }))
            .children(node.icon().map(|icon| icons::icon(icon, metrics::ICON, cx)))
            .child(div().flex_none().when(*node == Node::Loading, |d| d.text_color(p.fg_muted)).child(label))
            .children(forwarded.map(|t| div().truncate().text_color(p.fg_muted).child(t)))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.select(i, cx);
                if e.click_count() == 2
                    && let Some((_, node)) = this.rows.get(i).cloned()
                {
                    match node.has_code() {
                        true => this.activate(node, false, window, cx),
                        false => this.set_open(i, !open, cx),
                    }
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.select(i, cx);
                    this.menu = this.rows.get(i).filter(|(_, n)| n.has_code()).map(|_| e.position);
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    fn message(&self, title: SharedString, detail: Option<SharedString>, action: Option<Button>, cx: &App) -> Div {
        let p = *theme::palette(cx);
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .p(px(16.))
            .debug_selector(|| "assembly-message".to_owned())
            .child(title)
            .children(detail.map(|t| div().max_w(px(480.)).text_center().text_color(p.fg_muted).child(t)))
            .children(action)
    }
}

impl Render for AssemblyView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let text = |s: &str| crate::locale::text(s);
        let button = |id: &'static str, label: &str| Button::new(id).small().label(crate::locale::text(label));
        let body = match &self.state {
            State::Loading => {
                let cancel =
                    button("assembly-cancel", "Cancel").on_click(cx.listener(|this, _, _, cx| this.cancel(cx)));
                self.message(text("Loading types\u{2026}"), None, Some(cancel), cx)
            }
            State::Cancelled => {
                let reload = button("assembly-reload", "Reload").on_click(cx.listener(|this, _, _, cx| this.load(cx)));
                self.message(text("Loading was cancelled"), None, Some(reload), cx)
            }
            State::Failed(message) => {
                let reload = button("assembly-reload", "Reload").on_click(cx.listener(|this, _, _, cx| this.load(cx)));
                self.message(text("Cannot open the assembly"), Some(message.clone().into()), Some(reload), cx)
            }
            State::Missing => {
                let running = self.prompts.read(cx).is_running(TOOL);
                let install = button("assembly-install", "Install ILSpy")
                    .primary()
                    .loading(running)
                    .on_click(cx.listener(|this, _, _, cx| this.install(cx)));
                let why = text("Browsing assemblies uses ilspycmd, installed as a .NET tool (needs the .NET 10 SDK).");
                self.message(text("ILSpy is not installed"), Some(why), Some(install), cx)
            }
            State::Ready(types) if types.namespaces.is_empty() => {
                self.message(text("This assembly defines no types"), None, None, cx)
            }
            State::Ready(_) => {
                let rows = self.rows.clone();
                let list = uniform_list(
                    "assembly-rows",
                    rows.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range.map(|i| this.row(i, rows[i].0, &rows[i].1, cx)).collect()
                    }),
                )
                .track_scroll(&self.scroll)
                .size_full();
                div().flex_1().min_h_0().p(px(4.)).child(list)
            }
        };
        let working = self.working.as_ref().map(|(_, label)| {
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .py(px(4.))
                .border_t_1()
                .border_color(p.border)
                .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(crate::locale::message(
                    "Decompiling {name}\u{2026}",
                    "name",
                    label,
                )))
                .child(button("assembly-stop", "Cancel").on_click(cx.listener(|this, _, _, cx| this.cancel(cx))))
        });
        let menu = self.menu.zip(self.selected()).map(|(at, node)| {
            let rows = [Row::item(0, "Decompile"), Row::item(1, "Show IL").when(node.forwarded().is_none())];
            let (pick, close) = (cx.entity(), cx.entity());
            ctxpop::menu(
                "assembly-menu",
                at,
                &rows,
                move |which| {
                    let view = pick.clone();
                    Box::new(move |_, window, cx| {
                        view.update(cx, |this, cx| {
                            this.menu = None;
                            this.run_selected(which == 1, window, cx);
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
        div()
            .id("assembly-view")
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &Decompile, window, cx| this.run_selected(false, window, cx)))
            .on_action(cx.listener(|this, _: &ShowIl, window, cx| this.run_selected(true, window, cx)))
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(body)
            .children(working)
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn ty(name: &str, kind: TypeKind) -> AssemblyType {
        AssemblyType { name: name.to_owned(), kind: Some(kind), forwarded_to: None }
    }

    #[test]
    fn types_stand_in_their_namespace_or_in_the_type_they_are_nested_in() {
        let types = arrange(vec![
            ty("Shop.Action`10", TypeKind::Delegate),
            ty("Shop.Action`2", TypeKind::Delegate),
            ty("Shop.Box`1+Inner", TypeKind::Class),
            ty("Shop.Box`1", TypeKind::Class),
            ty("Program", TypeKind::Class),
        ]);
        assert_eq!(types.namespaces.keys().collect::<Vec<_>>(), ["", "Shop"]);
        let labels: Vec<_> = types.namespaces["Shop"].iter().map(|t| Node::Type(t.clone()).label()).collect();
        assert_eq!(labels[0], "Action<T1, T2>", "by number, not by digit");
        assert_eq!(labels[2], "Box<T>");
        assert_eq!(Node::Type(types.nested["Shop.Box`1"][0].clone()).label(), "Inner");
        assert_eq!(Node::Namespace(String::new()).label(), "-");
    }

    #[test]
    fn constructors_read_as_they_are_declared() {
        let member = |name: &str, kind| AssemblyMember { name: name.to_owned(), kind };
        assert_eq!(member_label("Shop.Box`1", &member(".ctor", MemberKind::Constructor)), "Box");
        assert_eq!(member_label("Shop.Box`1+Inner", &member(".cctor", MemberKind::Constructor)), "static Inner");
        assert_eq!(member_label("Shop.Box`1", &member("Total", MemberKind::Property)), "Total");
    }
}
