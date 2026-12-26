//! The Endpoints tool window: the HTTP endpoints the project declares (Spring, Micronaut, JAX-RS, Flask, FastAPI, Django,
//! Laravel, Symfony, ASP.NET Core, Express, Gin, …) by module or by file, the request each one takes, and its callers. The
//! same actions are offered in the editor by the gutter icon of a Spring mapping and by Actions for URL.

use crate::backend::{Backend, BackendEvent};
use crate::ctxpop::{self, Row as MenuRow};
use crate::locale::{messages, text as tr};
use crate::prompt::Level;
use crate::theme::{self, metrics};
use crate::workspace::{ToolId, Workspace};
use crate::{httpclient, icons};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeError, IdeEvent, IdeResult, Pos};
use ide_host::ops::routes::{self, Endpoint};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

actions!(endpoints, [ViewEndpoints, UrlActions]);

/// Files changed on disk are read again after this quiet time.
const RELOAD_AFTER: Duration = Duration::from_millis(600);
/// The scratch file generated requests are written to.
pub const REQUESTS_FILE: &str = "generated-requests.http";

/// What survives a reload: the declaration, not its place in the list.
type Key = (PathBuf, String, String, String);

fn key_of(e: &Endpoint) -> Key {
    (e.path.to_path_buf(), e.method.clone(), e.url.clone(), e.target())
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Row {
    /// A module or a file: its folder or path.
    Group(String),
    Endpoint(Key),
}

struct Line {
    row: Row,
    depth: usize,
    open: Option<bool>,
    label: String,
    note: String,
    /// The endpoint's place in the list.
    at: Option<usize>,
}

/// `path` as the list names it: relative to the project, whose own folder goes by its name.
fn shown(path: &str, root: &Path) -> String {
    let path = Path::new(path);
    match path.strip_prefix(root) {
        Ok(rel) if rel.as_os_str().is_empty() => {
            root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned())
        }
        Ok(rel) => ide_core::ipc_path::to_ipc(rel),
        Err(_) => ide_core::ipc_path::to_ipc(path),
    }
}

/// Module, then file when `by_file`, then endpoint; a group's key is its path.
fn lines(found: &[(usize, &Endpoint)], root: &Path, by_file: bool, collapsed: &HashSet<String>) -> Vec<Line> {
    let mut modules = BTreeMap::<String, BTreeMap<String, Vec<_>>>::new();
    for (at, e) in found {
        let file = if by_file { e.path.to_string_lossy().into_owned() } else { String::new() };
        modules.entry(routes::module_dir(&e.path.0)).or_default().entry(file).or_default().push((*at, *e));
    }
    let mut out = Vec::new();
    let group = |out: &mut Vec<Line>, key: &str, label: String, depth: usize, count: usize| {
        let open = !collapsed.contains(key);
        let row = Row::Group(key.to_owned());
        out.push(Line { row, depth, open: Some(open), label, note: count.to_string(), at: None });
        open
    };
    for (module, files) in &modules {
        let count = files.values().map(Vec::len).sum();
        if !group(&mut out, module, shown(module, root), 0, count) {
            continue;
        }
        for (file, list) in files {
            let name = file.rsplit(['/', '\\']).next().unwrap_or(file).to_owned();
            if by_file && !group(&mut out, file, name, 1, list.len()) {
                continue;
            }
            for (at, e) in list {
                out.push(Line {
                    row: Row::Endpoint(key_of(e)),
                    depth: if by_file { 2 } else { 1 },
                    open: None,
                    label: e.url.clone(),
                    note: e.target(),
                    at: Some(*at),
                });
            }
        }
    }
    out
}

fn method_color(method: &str, p: &theme::Palette) -> Hsla {
    match method {
        "GET" => p.success,
        "DELETE" => p.danger,
        "POST" | "PUT" | "PATCH" => p.warning,
        _ => p.fg_muted,
    }
}

/// The endpoint the caret on `row` stands on: from its mapping to the line that opens its body.
pub fn at_row(marks: &[(u32, Endpoint)], text: &str, row: u32) -> Option<Endpoint> {
    let (from, found) = marks.iter().rev().find(|(line, _)| *line <= row)?;
    let ended = |line: &str| line.trim_end().ends_with(['{', ';', '}']);
    let declaration = text.lines().skip(*from as usize).take((row - from) as usize).all(|l| !ended(l));
    declaration.then(|| found.clone())
}

pub enum EndpointsEvent {
    Open(Endpoint),
    /// Show the source without taking the keyboard.
    Reveal(Endpoint),
    /// Send the request.
    Submit(String),
    /// Add the request to the generated requests and open them.
    Generate(Endpoint),
    Clients(Endpoint),
    CopyUrl(Endpoint),
}

impl EventEmitter<EndpointsEvent> for EndpointsPanel {}

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    Module,
    Framework,
}

enum Menu {
    Filter(Filter, Point<Pixels>),
    Row(Endpoint, Point<Pixels>),
}

pub struct EndpointsPanel {
    backend: Backend,
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    search: Entity<InputState>,
    found: Vec<Endpoint>,
    error: Option<String>,
    started: bool,
    running: bool,
    module: Option<String>,
    framework: Option<String>,
    by_file: bool,
    details: bool,
    autoscroll: bool,
    collapsed: HashSet<String>,
    selected: Option<Row>,
    /// The generated request of the selected endpoint.
    request: Option<String>,
    menu: Option<Menu>,
    load: Option<Task<()>>,
    preview: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EndpointsPanel {
    pub fn new(
        backend: Backend,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Search endpoints")));
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| {
                if let BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) = event
                    && this.started
                    && created.iter().chain(modified).chain(removed).any(|p| routes::is_route_source(&p.0))
                {
                    this.reload(RELOAD_AFTER, cx);
                }
            }),
        ];
        Self {
            backend,
            workspace,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            search,
            found: Vec::new(),
            error: None,
            started: false,
            running: false,
            module: None,
            framework: None,
            by_file: false,
            details: true,
            autoscroll: false,
            collapsed: HashSet::new(),
            selected: None,
            request: None,
            menu: None,
            load: None,
            preview: None,
            _subscriptions: subscriptions,
        }
    }

    fn root(&self, cx: &App) -> PathBuf {
        self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten().unwrap_or_default()
    }

    pub fn reload(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.started = true;
        self.running = true;
        let backend = self.backend.clone();
        self.load = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let call =
                cx.update(|cx| backend.call_trusted(cx, |host, w| async move { routes::routes_list(&host, &w).await }));
            let answer = call.await;
            this.update(cx, |this, cx| {
                this.running = false;
                match answer {
                    Ok(found) => (this.found, this.error) = (found, None),
                    Err(e) => this.error = Some(e.message),
                }
                let gone = |v: &Option<String>, all: BTreeSet<String>| v.as_ref().is_some_and(|v| !all.contains(v));
                if gone(&this.module, this.values(Filter::Module)) {
                    this.module = None;
                }
                if gone(&this.framework, this.values(Filter::Framework)) {
                    this.framework = None;
                }
                this.preview(cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn values(&self, of: Filter) -> BTreeSet<String> {
        self.found
            .iter()
            .map(|e| match of {
                Filter::Module => routes::module_dir(&e.path.0),
                Filter::Framework => e.framework.clone(),
            })
            .collect()
    }

    fn visible(&self, cx: &App) -> Vec<(usize, &Endpoint)> {
        let query = self.search.read(cx).value().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        self.found
            .iter()
            .enumerate()
            .filter(|(_, e)| self.framework.as_ref().is_none_or(|f| *f == e.framework))
            .filter(|(_, e)| self.module.as_ref().is_none_or(|m| *m == routes::module_dir(&e.path.0)))
            .filter(|(_, e)| {
                let hay = format!("{} {} {}", e.method, e.url, e.target()).to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .collect()
    }

    fn lines(&self, cx: &App) -> Vec<Line> {
        lines(&self.visible(cx), &self.root(cx), self.by_file, &self.collapsed)
    }

    /// The rows as the list shows them, for the tests: a group's name, or `METHOD url`.
    pub fn shown(&self, cx: &App) -> Vec<String> {
        let label = |l: Line| match l.at {
            Some(at) => format!("{} {}", self.found[at].method, l.label),
            None => l.label,
        };
        self.lines(cx).into_iter().map(label).collect()
    }

    pub fn request(&self) -> Option<&str> {
        self.request.as_deref()
    }

    pub fn search(&self) -> &Entity<InputState> {
        &self.search
    }

    fn current(&self) -> Option<&Endpoint> {
        let Some(Row::Endpoint(key)) = &self.selected else { return None };
        self.found.iter().find(|e| key_of(e) == *key)
    }

    /// Only the endpoints of `module`, as Show All Endpoints of Module asks.
    pub fn show_module(&mut self, module: String, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        (self.module, self.framework) = (Some(module), None);
        self.reload(Duration::ZERO, cx);
    }

    /// The groups folded (`true`) or open.
    pub fn collapse_all(&mut self, collapse: bool, cx: &mut Context<Self>) {
        self.collapsed.clear();
        if collapse {
            let groups = self.lines(cx).into_iter().filter_map(|l| match l.row {
                Row::Group(key) => Some(key),
                Row::Endpoint(_) => None,
            });
            self.collapsed = groups.collect();
        }
        cx.notify();
    }

    fn fold(&mut self, key: &str, open: Option<bool>, cx: &mut Context<Self>) {
        if open.unwrap_or(self.collapsed.contains(key)) {
            self.collapsed.remove(key);
        } else {
            self.collapsed.insert(key.to_owned());
        }
        cx.notify();
    }

    pub fn select(&mut self, row: Row, cx: &mut Context<Self>) {
        self.selected = Some(row);
        if self.autoscroll
            && let Some(e) = self.current().cloned()
        {
            cx.emit(EndpointsEvent::Reveal(e));
        }
        self.preview(cx);
        cx.notify();
    }

    /// Reads the generated request of the selected endpoint.
    fn preview(&mut self, cx: &mut Context<Self>) {
        self.request = None;
        self.preview = None;
        let Some(endpoint) = self.current().cloned() else { return };
        let Ok(task) = self.workspace.update(cx, |w, cx| w.endpoint_request(endpoint, cx)) else { return };
        self.preview = Some(cx.spawn(async move |this, cx| {
            let answer = task.await;
            this.update(cx, |this, cx| {
                match answer {
                    Ok((_, block)) => this.request = Some(block),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn activate(&mut self, row: &Row, cx: &mut Context<Self>) {
        match row {
            Row::Group(key) => self.fold(key, None, cx),
            Row::Endpoint(_) => {
                if let Some(e) = self.current().cloned() {
                    cx.emit(EndpointsEvent::Open(e));
                }
            }
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let rows: Vec<Line> = self.lines(cx);
        let at = self.selected.as_ref().and_then(|s| rows.iter().position(|r| r.row == *s));
        let next = match event.keystroke.key.as_str() {
            "up" => rows.get(at.map_or(0, |i| i.saturating_sub(1))),
            "down" => rows.get(at.map_or(0, |i| (i + 1).min(rows.len().saturating_sub(1)))),
            "enter" | "f4" => {
                if let Some(row) = self.selected.clone() {
                    self.activate(&row, cx);
                }
                return cx.stop_propagation();
            }
            key @ ("left" | "right") => match at.map(|i| &rows[i]) {
                Some(Line { row: Row::Group(group), open: Some(open), .. }) if *open == (key == "left") => {
                    self.fold(group, Some(key == "right"), cx);
                    return cx.stop_propagation();
                }
                // Left on a row that has nothing to fold goes up to its group.
                Some(line) if key == "left" => {
                    rows[..at.unwrap_or(0)].iter().rev().find(|r| r.open.is_some() && r.depth < line.depth)
                }
                _ => None,
            },
            _ => return,
        };
        cx.stop_propagation();
        let Some(row) = next.map(|l| l.row.clone()) else { return };
        if let Some(i) = rows.iter().position(|r| r.row == row) {
            self.scroll.scroll_to_item(i);
        }
        self.select(row, cx);
    }

    fn row(&self, i: usize, line: Line, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let selected = self.selected.as_ref() == Some(&line.row);
        let endpoint = line.at.map(|at| self.found[at].clone());
        let (click, menu_row, fold) = (line.row.clone(), line.row.clone(), line.row.clone());
        let menu_endpoint = endpoint.clone();
        let head: AnyElement = match &endpoint {
            Some(e) => div()
                .w(px(52.))
                .flex_none()
                .text_size(metrics::fs_small())
                .text_color(method_color(&e.method, &p))
                .child(e.method.clone())
                .into_any_element(),
            None if line.depth == 0 => icons::folder_icon(icons::FolderKind::Module, metrics::ICON, cx),
            None => icons::file_icon(&line.label, metrics::ICON, cx),
        };
        div()
            .id(("endpoints-row", i))
            .debug_selector(move || format!("endpoints-row-{i}"))
            .w_full()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * line.depth as f32))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().id(("endpoints-fold", i)).size(px(14.)).flex_none().when_some(line.open, |d, open| {
                let icon = if open { "chevron-down" } else { "chevron-right" };
                d.child(icons::icon_tinted(icon, px(12.), Some(p.fg_muted), cx)).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Row::Group(key) = &fold {
                            this.fold(key, None, cx);
                        }
                        cx.stop_propagation();
                    },
                ))
            }))
            .child(head)
            .child(div().flex_none().child(line.label))
            .child(div().min_w_0().truncate().text_color(p.fg_muted).text_size(metrics::fs_small()).child(line.note))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                this.select(click.clone(), cx);
                if e.click_count() >= 2 {
                    this.activate(&click, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.select(menu_row.clone(), cx);
                    this.menu = menu_endpoint.clone().map(|endpoint| Menu::Row(endpoint, e.position));
                }),
            )
            .into_any_element()
    }

    fn open_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let me = cx.entity();
        let closer = me.clone();
        let close = move |_: &mut Window, cx: &mut App| {
            closer.update(cx, |this, cx| {
                this.menu = None;
                cx.notify()
            })
        };
        match self.menu.as_ref()? {
            Menu::Filter(of, at) => {
                let (of, root) = (*of, self.root(cx));
                let values: Vec<String> = self.values(of).into_iter().collect();
                let current = if of == Filter::Module { &self.module } else { &self.framework };
                let mut rows = vec![MenuRow::item(0, "All").active(current.is_none())];
                rows.extend(values.iter().enumerate().map(|(i, v)| {
                    let label = if of == Filter::Module { shown(v, &root) } else { v.clone() };
                    MenuRow::data(i + 1, label).active(current.as_ref() == Some(v))
                }));
                let pick = move |which: usize| -> ctxpop::Pick {
                    let (me, value) = (me.clone(), which.checked_sub(1).map(|i| values[i].clone()));
                    Box::new(move |_, _, cx| {
                        me.update(cx, |this, cx| {
                            this.menu = None;
                            *(if of == Filter::Module { &mut this.module } else { &mut this.framework }) =
                                value.clone();
                            cx.notify();
                        })
                    })
                };
                Some(ctxpop::menu("endpoints-filter", *at, &rows, pick, close, cx).into_any_element())
            }
            Menu::Row(endpoint, at) => {
                let clients = matches!(endpoint.framework.as_str(), "Spring" | "JAX-RS");
                let rows = [
                    MenuRow::item(0, "Jump to Source"),
                    MenuRow::item(1, "Generate Request in HTTP Client"),
                    MenuRow::item(2, "Find Clients").when(clients),
                    MenuRow::Sep,
                    MenuRow::item(3, "Copy Full URL"),
                ];
                let endpoint = endpoint.clone();
                let pick = move |which: usize| -> ctxpop::Pick {
                    let (me, e) = (me.clone(), endpoint.clone());
                    Box::new(move |_, _, cx| {
                        me.update(cx, |this, cx| {
                            this.menu = None;
                            cx.emit(match which {
                                0 => EndpointsEvent::Open(e.clone()),
                                1 => EndpointsEvent::Generate(e.clone()),
                                2 => EndpointsEvent::Clients(e.clone()),
                                _ => EndpointsEvent::CopyUrl(e.clone()),
                            });
                            cx.notify();
                        })
                    })
                };
                Some(ctxpop::menu("endpoints-menu", *at, &rows, pick, close, cx).into_any_element())
            }
        }
    }

    /// The selected endpoint's request, with the buttons that use it.
    fn detail(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let endpoint = self.details.then(|| self.current().cloned()).flatten()?;
        let p = *theme::palette(cx);
        let button = |id: &'static str, label: &str| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .h(px(24.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border_strong)
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .child(tr(label))
        };
        let request = self.request.clone();
        let buttons = div()
            .flex()
            .flex_row()
            .flex_none()
            .gap(px(8.))
            .child(button("endpoints-submit", "Submit Request").when_some(request, |d, text| {
                d.on_click(cx.listener(move |_, _, _, cx| cx.emit(EndpointsEvent::Submit(text.clone()))))
            }))
            .child(
                button("endpoints-open", "Open in Editor")
                    .on_click(cx.listener(move |_, _, _, cx| cx.emit(EndpointsEvent::Generate(endpoint.clone())))),
            );
        Some(
            div()
                .h(px(180.))
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(8.))
                .border_t_1()
                .border_color(p.border)
                .child(
                    div()
                        .id("endpoints-request")
                        .debug_selector(|| "endpoints-request".to_owned())
                        .flex_1()
                        .min_h_0()
                        .overflow_scroll()
                        .font_family(theme::CODE_FONT)
                        .text_size(metrics::fs_small())
                        .children(self.request.iter().flat_map(|r| r.lines()).map(|l| div().child(l.to_owned()))),
                )
                .child(buttons)
                .into_any_element(),
        )
    }
}

impl Focusable for EndpointsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for EndpointsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.started {
            self.started = true;
            self.running = true;
            let me = cx.entity();
            cx.defer(move |cx| me.update(cx, |this, cx| this.reload(Duration::ZERO, cx)));
        }
        let p = *theme::palette(cx);
        let root = self.root(cx);
        let tool = |id: &'static str, icon: &'static str, tip: &'static str, on: bool| {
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
                .tooltip(theme::tooltip(tr(tip).to_string()))
        };
        let toolbar = div()
            .h(px(28.))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .px(px(8.))
            .child(
                tool("endpoints-refresh", "refresh", "Refresh", false)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(Duration::ZERO, cx))),
            )
            .child(
                tool("endpoints-expand", "expand-all", "Expand All", false)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(false, cx))),
            )
            .child(
                tool("endpoints-collapse", "collapse-all", "Collapse All", false)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(true, cx))),
            )
            .child(tool("endpoints-by-file", "file-text", "Group by File", self.by_file).on_click(cx.listener(
                |this, _, _, cx| {
                    this.by_file = !this.by_file;
                    cx.notify();
                },
            )))
            .child(
                tool("endpoints-autoscroll", "autoscroll-to-source", "Autoscroll to Source", self.autoscroll).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.autoscroll = !this.autoscroll;
                        cx.notify();
                    }),
                ),
            )
            .child(tool("endpoints-details", "editor-preview", "Show Details", self.details).on_click(cx.listener(
                |this, _, _, cx| {
                    this.details = !this.details;
                    cx.notify();
                },
            )));
        let filter =
            |id: &'static str, of: Filter, label: &'static str, value: Option<String>, cx: &mut Context<Self>| {
                let label = tr(label);
                div()
                    .id(id)
                    .debug_selector(move || id.to_owned())
                    .h(px(24.))
                    .px(px(6.))
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(format!("{label}: {}", value.unwrap_or_else(|| tr("All").to_string()))),
                    )
                    .child(icons::icon_tinted("chevron-down", px(12.), Some(p.fg_muted), cx))
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        this.menu = Some(Menu::Filter(of, e.position()));
                        cx.notify();
                    }))
            };
        let module = self.module.as_ref().map(|m| shown(m, &root));
        let framework = self.framework.clone();
        let filters = div()
            .flex_none()
            .flex()
            .flex_row()
            .px(px(4.))
            .child(filter("endpoints-module", Filter::Module, "Module", module, cx))
            .child(filter("endpoints-framework", Filter::Framework, "Framework", framework, cx));
        let lines = self.lines(cx);
        let body: AnyElement = if lines.is_empty() {
            let text = match &self.error {
                Some(e) => e.clone(),
                None if self.running => tr("Looking for endpoints…").to_string(),
                None if self.found.is_empty() => tr("No endpoints found").to_string(),
                None => tr("Nothing found").to_string(),
            };
            div()
                .debug_selector(|| "endpoints-empty".to_owned())
                .p(px(12.))
                .text_color(p.fg_muted)
                .child(text)
                .into_any_element()
        } else {
            let rows: Vec<AnyElement> = lines.into_iter().enumerate().map(|(i, l)| self.row(i, l, cx)).collect();
            div()
                .id("endpoints-list")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .px(px(4.))
                .children(rows)
                .into_any_element()
        };
        let detail = self.detail(cx);
        let menu = self.open_menu(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(toolbar)
            .child(div().px(px(8.)).pb(px(4.)).flex_none().child(Input::new(&self.search)))
            .child(filters)
            .child(
                div()
                    .key_context("EndpointsPanel")
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key))
                    .flex_1()
                    .min_h_0()
                    .child(body),
            )
            .children(detail)
            .children(menu)
    }
}

/// Adds `block` to the generated requests on disk; returns the file and the line of the new request.
fn append_request(dir: &Path, block: &str) -> std::io::Result<(PathBuf, u32)> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(REQUESTS_FILE);
    let old = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let (gap, line) = gap_before(&old);
    use std::io::Write as _;
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
    file.write_all(format!("{gap}{block}").as_bytes())?;
    Ok((path, line))
}

/// What separates a new request from `old`, and the line the request then starts at.
fn gap_before(old: &str) -> (&'static str, u32) {
    let gap = match () {
        _ if old.trim().is_empty() => "",
        _ if old.ends_with("\n\n") => "",
        _ if old.ends_with('\n') => "\n",
        _ => "\n\n",
    };
    (gap, (old.matches('\n').count() + gap.len()) as u32)
}

/// Find Clients' answer: the endpoint and each caller with its place.
pub type Clients = (String, Vec<((PathBuf, Pos), routes::EndpointClient)>);

impl Workspace {
    pub fn endpoints(&self) -> Entity<EndpointsPanel> {
        self.panel(ToolId::Endpoints).downcast().expect("the Endpoints panel")
    }

    /// The scratch folder and the endpoint's request, written for the environment chosen for the generated requests.
    fn endpoint_request(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) -> Task<IdeResult<(PathBuf, String)>> {
        let env = self.http_env().map(str::to_owned);
        self.backend().call_trusted(cx, move |host, w| async move {
            let dir = ide_host::ops::fs::fs_scratches_dir(&host).await?.into_path_buf();
            let file = dir.join(REQUESTS_FILE);
            let block = routes::routes_request(&host, &w, endpoint, file.into(), env).await?;
            Ok((dir, block))
        })
    }

    pub(crate) fn endpoints_event(&mut self, event: &EndpointsEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            EndpointsEvent::Open(e) => self.open_file(e.path.to_path_buf(), Some(Pos::new(e.line, e.col)), window, cx),
            EndpointsEvent::Reveal(e) => {
                let (path, at) = (e.path.to_path_buf(), Pos::new(e.line, e.col));
                self.editors().clone().update(cx, |a, cx| a.reveal_source(path, at, window, cx));
            }
            EndpointsEvent::Submit(text) => {
                let text = text.clone();
                let dir = self
                    .backend()
                    .call(cx, move |host, _| async move { ide_host::ops::fs::fs_scratches_dir(&host).await });
                cx.spawn_in(window, async move |this, cx| {
                    let dir = dir.await;
                    this.update_in(cx, |this, window, cx| match dir {
                        Ok(dir) => {
                            let path = dir.into_path_buf().join(REQUESTS_FILE);
                            this.http_send(httpclient::Source { path, text, index: 0 }, window, cx)
                        }
                        Err(e) => this.notify(Level::Error, e.message, cx),
                    })
                    .ok();
                })
                .detach();
            }
            EndpointsEvent::Generate(e) => self.generate_request(e.clone(), window, cx),
            EndpointsEvent::Clients(e) => self.find_clients(e.clone(), cx),
            EndpointsEvent::CopyUrl(e) => self.copy_endpoint_url(e.clone(), cx),
        }
    }

    /// Adds the endpoint's request to the generated requests and opens them there.
    pub fn generate_request(&mut self, endpoint: Endpoint, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.endpoint_request(endpoint, cx);
        self.add_request(task, window, cx);
    }

    /// Adds a GET request to `url` to the generated requests and opens it there.
    pub fn generate_url_request(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let block = format!("### GET {url}\nGET {url}\n");
        let task = self.backend().call(cx, move |host, _| async move {
            Ok((ide_host::ops::fs::fs_scratches_dir(&host).await?.into_path_buf(), block))
        });
        self.add_request(task, window, cx);
    }

    fn add_request(&mut self, task: Task<IdeResult<(PathBuf, String)>>, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let (dir, block) = match task.await {
                Ok(found) => found,
                Err(e) => return this.update(cx, |this, cx| this.notify(Level::Error, e.message, cx)).unwrap_or(()),
            };
            let path = dir.join(REQUESTS_FILE);
            // An open file is edited in its editor, where unsaved text and Undo stay right.
            let added = this
                .update_in(cx, |this, window, cx| {
                    let view = this.editors().read(cx).tabs().iter().find(|t| t.read(cx).path == path).cloned()?;
                    let line = view.update(cx, |v, cx| {
                        let (gap, line) = gap_before(&v.text(cx));
                        v.append_text(format!("{gap}{block}"), window, cx);
                        line
                    });
                    Some((path.clone(), line))
                })
                .ok()
                .flatten();
            let added = match added {
                Some(added) => Ok(added),
                None => cx.background_spawn(async move { append_request(&dir, &block) }).await,
            };
            this.update_in(cx, |this, window, cx| match added {
                Ok((path, line)) => {
                    // The file watch covers the project only: tell the project view.
                    this.backend().emit(IdeEvent::FsChanged {
                        created: vec![path.clone().into()],
                        modified: Vec::new(),
                        removed: Vec::new(),
                        ignore_rules: Vec::new(),
                    });
                    this.open_file(path, Some(Pos::new(line, 0)), window, cx);
                }
                Err(e) => this.notify(Level::Error, IdeError::from(e).message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Lists the Feign, `RestTemplate`, `WebClient` and `RestClient` calls of the endpoint; the only one opens.
    pub fn find_clients(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) {
        let title = format!("{} {}", endpoint.method, endpoint.url);
        let task = self
            .backend()
            .call_trusted(cx, move |host, w| async move { routes::routes_clients(&host, &w, endpoint).await });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| match found {
                Ok(found) if found.is_empty() => {
                    this.notify(Level::Info, messages("No clients of {endpoint} found", &[("endpoint", &title)]), cx)
                }
                Ok(found) => {
                    let certain = found.iter().filter(|c| !c.possible).count();
                    let place = |c: &routes::EndpointClient| (c.path.to_path_buf(), Pos::new(c.line, c.col));
                    let intel = this.intel().clone();
                    if let ([only], 1) = (found.as_slice(), certain) {
                        let (path, at) = place(only);
                        return intel.update(cx, |i, cx| i.open(path, Some(at), cx));
                    }
                    this.clients_pending = Some((title, found.into_iter().map(|c| (place(&c), c)).collect()));
                    cx.notify();
                }
                Err(e) => this.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Shows the callers Find Clients found: the chooser needs the window, which the next frame has.
    pub(crate) fn show_clients(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((title, found)) = self.clients_pending.take() else { return };
        let items = found
            .iter()
            .map(|((path, _), c)| {
                let file = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let place = format!("{} {}  {file}:{}", c.method, c.url, c.line + 1);
                let section = if c.possible { "Possible match" } else { "Clients" };
                crate::chooser::Item::new(c.name.clone())
                    .detail(place)
                    .icon(icons::file_icon_name(&file))
                    .section(section)
            })
            .collect();
        let me = cx.weak_entity();
        let chooser = self.chooser().clone();
        window.defer(cx, move |window, cx| {
            chooser.update(cx, |c, cx| {
                let pick = move |picked, window: &mut Window, cx: &mut App| {
                    let crate::chooser::Picked::Item(i) = picked else { return };
                    let Some(((path, at), _)) = found.get(i).cloned() else { return };
                    me.update(cx, |this, cx| this.open_file(path, Some(at), window, cx)).ok();
                };
                c.show(&title, "Client", items, false, pick, window, cx)
            })
        });
    }

    pub fn copy_endpoint_url(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) {
        let task = self
            .backend()
            .call_trusted(cx, move |host, w| async move { routes::routes_url(&host, &w, endpoint).await });
        cx.spawn(async move |this, cx| {
            let url = task.await;
            this.update(cx, |this, cx| match url {
                Ok(url) => cx.write_to_clipboard(ClipboardItem::new_string(url)),
                Err(e) => this.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// Actions for URL: what can be done with the endpoint at the caret.
    pub fn url_actions_at_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let found = self.editors().read(cx).active().and_then(|v| {
            let v = v.read(cx);
            let text = v.text(cx);
            at_row(&v.decor.marks.endpoints(), &text, v.cursor(cx).line)
        });
        match found {
            Some(e) => self.url_actions(e, window, cx),
            None => self.notify(Level::Info, tr("No request mapping at the caret").to_string(), cx),
        }
    }

    pub fn url_actions(&mut self, endpoint: Endpoint, window: &mut Window, cx: &mut Context<Self>) {
        const ACTIONS: [&str; 4] =
            ["Generate Request in HTTP Client", "Show All Endpoints of Module", "Find Clients", "Copy Full URL"];
        let items = ACTIONS.iter().map(|a| crate::chooser::Item::new(tr(a).to_string())).collect();
        let title = format!("{} {}", endpoint.method, endpoint.url);
        let me = cx.weak_entity();
        self.chooser().clone().update(cx, |c, cx| {
            let pick = move |picked, window: &mut Window, cx: &mut App| {
                let crate::chooser::Picked::Item(i) = picked else { return };
                let e = endpoint.clone();
                me.update(cx, |this, cx| match i {
                    0 => this.generate_request(e, window, cx),
                    1 => {
                        this.open_tool(ToolId::Endpoints, window, cx);
                        let module = routes::module_dir(&e.path.0);
                        // The panel reads the workspace, which is being updated here.
                        let panel = this.endpoints();
                        window.defer(cx, move |window, cx| panel.update(cx, |p, cx| p.show_module(module, window, cx)));
                    }
                    2 => this.find_clients(e, cx),
                    _ => this.copy_endpoint_url(e, cx),
                })
                .ok();
            };
            c.show(&title, "Actions for URL", items, false, pick, window, cx)
        });
    }
}

/// The mappings of the file at `path` among the project's endpoints, by line.
pub fn of_file(found: Vec<Endpoint>, path: &Path) -> Vec<(u32, Endpoint)> {
    let mut out: Vec<_> = found.into_iter().filter(|e| e.path.0 == *path).map(|e| (e.line, e)).collect();
    out.sort_by_key(|(line, _)| *line);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn endpoint(path: &str, method: &str, url: &str, line: u32) -> Endpoint {
        Endpoint {
            method: method.into(),
            framework: "Spring".into(),
            url: url.into(),
            controller: "C".into(),
            method_name: "m".into(),
            path: PathBuf::from(path).into(),
            line,
            col: 0,
            query: Vec::new(),
            body: false,
        }
    }

    fn labels(found: &[Endpoint], by_file: bool, collapsed: &[&str]) -> Vec<String> {
        let list: Vec<_> = found.iter().enumerate().collect();
        let collapsed = collapsed.iter().map(|c| c.to_string()).collect();
        lines(&list, Path::new("/p"), by_file, &collapsed).into_iter().map(|l| l.label).collect()
    }

    #[test]
    fn endpoints_are_listed_by_module_and_by_file() {
        let found = [
            endpoint("/p/api/src/main/java/A.java", "GET", "/a", 3),
            endpoint("/p/shop/src/main/java/B.java", "GET", "/b", 3),
            endpoint("/p/api/src/main/java/C.java", "GET", "/c", 3),
        ];
        assert_eq!(labels(&found, false, &[]), ["api", "/a", "/c", "shop", "/b"]);
        assert_eq!(labels(&found, true, &[]), ["api", "A.java", "/a", "C.java", "/c", "shop", "B.java", "/b"]);
        assert_eq!(labels(&found, false, &["/p/api"]), ["api", "shop", "/b"]);
    }

    #[test]
    fn the_caret_finds_the_mapping_up_to_the_body() {
        let text = "class A {\n  @GetMapping(\"/{id}\")\n  @Deprecated\n  String one(\n    long id) {\n    return x;\n  }\n}\n";
        let marks = [(1, endpoint("/p/A.java", "GET", "/{id}", 1))];
        for row in 1..=4 {
            assert!(at_row(&marks, text, row).is_some(), "row {row}");
        }
        assert!(at_row(&marks, text, 0).is_none());
        assert!(at_row(&marks, text, 5).is_none());
    }

    #[test]
    fn generated_requests_are_added_after_the_ones_there_are() {
        let dir = tempfile::tempdir().unwrap();
        let (path, line) = append_request(dir.path(), "### a\nGET http://a\n").unwrap();
        assert_eq!(line, 0);
        let (_, line) = append_request(dir.path(), "### b\nGET http://b\n").unwrap();
        let text = std::fs::read_to_string(path).unwrap();
        assert_eq!(text, "### a\nGET http://a\n\n### b\nGET http://b\n");
        assert_eq!(text.lines().nth(line as usize), Some("### b"));
    }
}
