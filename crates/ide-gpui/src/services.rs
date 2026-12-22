//! The Services tool window (`features/services`), Docker node: the containers of the default daemon, grouped by
//! Compose project and service; the selected container's log streams beside the tree, with Start, Stop and Restart.
//! `docker events` keep the list current.

use crate::backend::Backend;
use crate::ctxpop::Row as MenuRow;
use crate::icons;
use crate::prompt::Level;
use crate::theme::{self, metrics};
use futures::StreamExt as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::RequestId;
use ide_docker::{ContainerOp, DockerAvailability, DockerContainer, DockerEndpoint, DockerLogLine, DockerSnapshot};
use ide_host::ops::{self, Channel};
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

pub mod limits;
mod usage;

actions!(services, [ViewServices]);

/// Log lines kept per container; older ones scroll away.
const MAX_LOG_LINES: usize = 5000;
/// Events arriving close together refresh the list once.
const REFRESH_AFTER: Duration = Duration::from_millis(300);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Node {
    Docker,
    Project(String),
    Service(String, String),
    Container(String),
    Images,
    /// An image by its reference (`repository:tag`, or the id of an untagged one).
    Image(String),
}

/// What the panel leaves to the workspace.
#[derive(Clone, Debug)]
pub enum ServicesEvent {
    /// A Terminal tab running `program` with `args`.
    Terminal {
        title: String,
        program: String,
        args: Vec<String>,
    },
    /// Push Image\u{2026}: asks for the name to push the image under.
    Push(String),
    Notify(Level, String),
    ChangeLimits(limits::DevContainer),
}

/// The log pane shows the output of a push under this id.
fn push_log(image: &str) -> String {
    format!("image:{image}")
}

/// The tree under Docker: Compose projects (by name) with their services and containers, then the other containers.
pub struct Grouped<'a> {
    pub projects: BTreeMap<&'a str, BTreeMap<&'a str, Vec<&'a DockerContainer>>>,
    pub single: Vec<&'a DockerContainer>,
}

pub fn group(containers: &[DockerContainer]) -> Grouped<'_> {
    let mut projects: BTreeMap<&str, BTreeMap<&str, Vec<&DockerContainer>>> = BTreeMap::new();
    let mut single = Vec::new();
    for c in containers {
        match (&c.compose_project, &c.compose_service) {
            (Some(p), Some(s)) => projects.entry(p).or_default().entry(s).or_default().push(c),
            _ => single.push(c),
        }
    }
    Grouped { projects, single }
}

struct Row {
    depth: usize,
    node: Node,
    label: String,
    detail: String,
    icon: &'static str,
    expanded: Option<bool>,
    selector: String,
}

pub struct ServicesPanel {
    usage: usage::Usage,
    backend: Backend,
    pub snapshot: Option<DockerSnapshot>,
    pub error: Option<String>,
    pub selected: Option<Node>,
    folded: HashSet<Node>,
    /// The log shown: container id and its lines.
    pub log: Option<(String, Vec<DockerLogLine>)>,
    log_request: Option<RequestId>,
    log_task: Option<Task<()>>,
    events_request: Option<RequestId>,
    _events: Option<Task<()>>,
    refresh_task: Option<Task<()>>,
    pub busy: bool,
    started: bool,
    focus: FocusHandle,
    log_scroll: ScrollHandle,
    /// Scroll to End: new lines keep the log at its end until the user scrolls up.
    pub follow_end: bool,
    /// Where the context menu stands, and its row.
    menu: Option<(Point<Pixels>, Node)>,
    pushing: Option<RequestId>,
}

impl EventEmitter<ServicesEvent> for ServicesPanel {}

impl ServicesPanel {
    /// The selected running dev container.
    fn dev_container(&self) -> Option<limits::DevContainer> {
        let Some(Node::Container(id)) = &self.selected else { return None };
        self.container(id).and_then(limits::DevContainer::of)
    }

    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        Self {
            usage: Default::default(),
            backend,
            snapshot: None,
            error: None,
            selected: None,
            folded: HashSet::from([Node::Images]),
            log: None,
            log_request: None,
            log_task: None,
            events_request: None,
            _events: None,
            refresh_task: None,
            busy: false,
            started: false,
            focus: cx.focus_handle(),
            log_scroll: ScrollHandle::new(),
            follow_end: true,
            menu: None,
            pushing: None,
        }
    }

    pub fn containers(&self) -> &[DockerContainer] {
        self.snapshot.as_ref().map(|s| s.containers.as_slice()).unwrap_or_default()
    }

    pub fn container(&self, id: &str) -> Option<&DockerContainer> {
        self.containers().iter().find(|c| c.id == id)
    }

    pub fn container_named(&self, name: &str) -> Option<&DockerContainer> {
        self.containers().iter().find(|c| c.name == name)
    }

    /// The first time the window shows: the list, then `docker events` for changes.
    fn start(&mut self, cx: &mut Context<Self>) {
        self.started = true;
        self.refresh(cx);
        let request = RequestId::next();
        self.events_request = Some(request);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let call = self.backend.call_trusted(cx, move |host, _| async move {
            let sink = Channel::new(move |e| {
                tx.unbounded_send(e).ok();
            });
            ops::docker::docker_events(&host, request, DockerEndpoint::Default, sink).await
        });
        self._events = Some(cx.spawn(async move |this, cx| {
            let _call = call;
            while rx.next().await.is_some() {
                if this.update(cx, |this, cx| this.refresh_soon(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn refresh_soon(&mut self, cx: &mut Context<Self>) {
        if self.refresh_task.is_some() {
            return;
        }
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH_AFTER).await;
            this.update(cx, |this, cx| {
                this.refresh_task = None;
                this.refresh(cx);
            })
            .ok();
        }));
    }

    /// Reads the containers again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, |host, _| async move {
            ops::docker::docker_snapshot(&host, DockerEndpoint::Default).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(snapshot) => {
                        this.error = match &snapshot.availability {
                            DockerAvailability::Ready { .. } => None,
                            DockerAvailability::NotInstalled => Some("Docker is not installed".into()),
                            DockerAvailability::DaemonDown { message, .. } => Some(message.clone()),
                            #[allow(unreachable_patterns)]
                            _ => None,
                        };
                        this.snapshot = Some(snapshot);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                this.restart_usage(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The container ids `node` stands for: one container, a service's or a project's.
    pub fn ids(&self, node: &Node) -> Vec<String> {
        let g = group(self.containers());
        match node {
            Node::Docker | Node::Images | Node::Image(_) => Vec::new(),
            Node::Container(id) => vec![id.clone()],
            Node::Service(p, s) => g
                .projects
                .get(p.as_str())
                .and_then(|m| m.get(s.as_str()))
                .into_iter()
                .flatten()
                .map(|c| c.id.clone())
                .collect(),
            Node::Project(p) => g
                .projects
                .get(p.as_str())
                .into_iter()
                .flat_map(|m| m.values().flatten())
                .map(|c| c.id.clone())
                .collect(),
        }
    }

    /// Start, Stop or Restart on the selection; the list follows through `docker events`.
    pub fn op(&mut self, op: ContainerOp, cx: &mut Context<Self>) {
        let Some(node) = self.selected.clone() else { return };
        let ids = self.ids(&node);
        if ids.is_empty() {
            return;
        }
        self.busy = true;
        cx.notify();
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::docker::docker_container_op(&host, DockerEndpoint::Default, ids, op).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                if let Err(e) = result {
                    this.error = Some(e.message);
                }
                this.refresh(cx);
                // A started container has a new log; follow it again.
                if op != ContainerOp::Stop
                    && let Some(Node::Container(id)) = this.selected.clone()
                {
                    this.follow(id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn select(&mut self, node: Node, cx: &mut Context<Self>) {
        if self.selected.as_ref() == Some(&node) {
            return;
        }
        if let Node::Container(id) = &node {
            self.follow(id.clone(), cx);
        }
        self.selected = Some(node);
        self.restart_usage(cx);
        cx.notify();
    }

    /// Streams the log of container `id` into the pane, replacing the one shown.
    fn follow(&mut self, id: String, cx: &mut Context<Self>) {
        if let Some(old) = self.log_request.take() {
            self.backend.host.cancel_request(old);
        }
        let request = RequestId::next();
        self.log_request = Some(request);
        self.log = Some((id.clone(), Vec::new()));
        self.follow_end = true;
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<Vec<DockerLogLine>>();
        let call = self.backend.call_trusted(cx, move |host, _| async move {
            let sink = Channel::new(move |lines| {
                tx.unbounded_send(lines).ok();
            });
            ops::docker::docker_logs(&host, request, DockerEndpoint::Default, id, 500, true, false, sink).await
        });
        self.log_task = Some(cx.spawn(async move |this, cx| {
            let _call = call;
            while let Some(batch) = rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    if let Some((_, lines)) = &mut this.log {
                        lines.extend(batch);
                        let over = lines.len().saturating_sub(MAX_LOG_LINES);
                        lines.drain(..over);
                        if this.follow_end {
                            this.log_scroll.scroll_to_bottom();
                        }
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// Folds or unfolds `node`.
    pub fn toggle(&mut self, node: Node, cx: &mut Context<Self>) {
        if !self.folded.remove(&node) {
            self.folded.insert(node);
        }
        cx.notify();
    }

    /// Keeps the log at its end, or leaves it where it is.
    pub fn toggle_follow_end(&mut self, cx: &mut Context<Self>) {
        self.follow_end = !self.follow_end;
        if self.follow_end {
            self.log_scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    /// Scrolling up stops following the end; reaching the end follows it again.
    fn log_scrolled(&mut self, event: &ScrollEvent, window: &Window, cx: &mut Context<Self>) {
        let dy = event.delta.pixel_delta(window.line_height()).y;
        let at_end = self.log_scroll.offset().y + dy <= -self.log_scroll.max_offset().y + px(1.);
        let overflows = self.log_scroll.max_offset().y > px(0.);
        if dy != px(0.) && overflows && self.follow_end != at_end {
            self.follow_end = at_end;
            cx.notify();
        }
    }

    /// A shell in the running container `id`, as the image's user or as root.
    pub fn terminal(&mut self, id: &str, root: bool, cx: &mut Context<Self>) {
        let (Some(c), Some(snapshot)) = (self.container(id), &self.snapshot) else { return };
        let title = if root { format!("{} (root)", c.name) } else { c.name.clone() };
        let mut args = snapshot.global_args.clone();
        args.extend(["exec", "-it"].map(String::from));
        if root {
            // By id: an image without /etc/passwd has no "root" name.
            args.extend(["-u", "0"].map(String::from));
        }
        let shell = "command -v bash >/dev/null 2>&1 && exec bash || exec sh";
        args.extend([&c.id, "sh", "-c", shell].map(String::from));
        let program = snapshot.executable.clone().unwrap_or_else(|| "docker".into());
        cx.emit(ServicesEvent::Terminal { title, program, args });
    }

    /// Pushes image `source` as `target`, tagging it first when the names differ; the output is the image's log.
    pub fn push(&mut self, source: String, target: String, cx: &mut Context<Self>) {
        if self.pushing.is_some() {
            return;
        }
        if let Some(old) = self.log_request.take() {
            self.backend.host.cancel_request(old);
        }
        let (request, id) = (RequestId::next(), push_log(&source));
        self.pushing = Some(request);
        self.log = Some((id.clone(), Vec::new()));
        self.follow_end = true;
        self.selected = Some(Node::Image(source.clone()));
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<String>();
        let name = target.clone();
        let call = self.backend.call_trusted(cx, move |host, _| async move {
            let sink = Channel::new(move |line| {
                tx.unbounded_send(line).ok();
            });
            ops::docker::docker_push(&host, request, DockerEndpoint::Default, source, target, sink).await
        });
        self.log_task = None;
        cx.spawn(async move |this, cx| {
            while let Some(text) = rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    let Some((_, lines)) = this.log.as_mut().filter(|(shown, _)| *shown == id) else { return };
                    lines.push(DockerLogLine { stderr: false, text });
                    if this.follow_end {
                        this.log_scroll.scroll_to_bottom();
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
            let result = call.await;
            this.update(cx, |this, cx| {
                this.pushing = None;
                let (level, text) = match result {
                    Ok(()) => (Level::Info, crate::locale::message("Pushed {image}", "image", &name)),
                    Err(e) => {
                        let values = [("image", name.as_str()), ("error", e.message.as_str())];
                        (Level::Error, crate::locale::messages("Could not push {image}: {error}", &values))
                    }
                };
                cx.emit(ServicesEvent::Notify(level, text));
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn context_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (at, node) = self.menu.clone()?;
        let rows = match &node {
            Node::Container(id) => {
                let running = self.container(id).is_some_and(DockerContainer::running);
                let mut rows = vec![
                    MenuRow::item(0, "Create Terminal").when(running),
                    MenuRow::item(1, "Create Terminal as Root").when(running),
                ];
                if self.container(id).and_then(limits::DevContainer::of).is_some() {
                    rows.push(MenuRow::item(3, "Change Limits\u{2026}"));
                }
                rows
            }
            Node::Image(name) => {
                let named = self.images().iter().any(|i| i.reference() == *name && i.repository != "<none>");
                vec![MenuRow::item(2, "Push Image\u{2026}").when(named && self.pushing.is_none())]
            }
            _ => return None,
        };
        let (me, closer) = (cx.entity(), cx.entity());
        let pick = move |which: usize| -> crate::ctxpop::Pick {
            let (me, node) = (me.clone(), node.clone());
            Box::new(move |_, _, cx| {
                me.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify();
                    match &node {
                        Node::Container(id) if which == 3 => {
                            if let Some(container) = this.container(id).and_then(limits::DevContainer::of) {
                                cx.emit(ServicesEvent::ChangeLimits(container));
                            }
                        }
                        Node::Container(id) => this.terminal(id, which == 1, cx),
                        Node::Image(name) => cx.emit(ServicesEvent::Push(name.clone())),
                        _ => {}
                    }
                })
            })
        };
        let close = move |_: &mut Window, cx: &mut App| {
            closer.update(cx, |this, cx| {
                this.menu = None;
                cx.notify()
            })
        };
        Some(crate::ctxpop::menu("svc-menu", at, &rows, pick, close, cx).into_any_element())
    }

    fn images(&self) -> &[ide_docker::DockerImage] {
        self.snapshot.as_ref().map(|s| s.images.as_slice()).unwrap_or_default()
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        let Some(snapshot) = &self.snapshot else { return rows };
        let ready = matches!(snapshot.availability, DockerAvailability::Ready { .. });
        let open = |n: &Node| !self.folded.contains(n);
        rows.push(Row {
            depth: 0,
            node: Node::Docker,
            label: "Docker".into(),
            detail: if ready { String::new() } else { "not connected".into() },
            icon: "docker-connected",
            expanded: Some(open(&Node::Docker)),
            selector: "svc-docker".into(),
        });
        if !open(&Node::Docker) {
            return rows;
        }
        let container_row = |c: &DockerContainer, depth: usize| Row {
            depth,
            node: Node::Container(c.id.clone()),
            label: c.name.clone(),
            detail: c.status.clone(),
            icon: if c.running() { "docker-container-running" } else { "docker-container-stopped" },
            expanded: None,
            selector: format!("svc-container-{}", c.name),
        };
        let g = group(&snapshot.containers);
        for (project, services) in &g.projects {
            let node = Node::Project((*project).to_owned());
            let up = services.values().flatten().filter(|c| c.running()).count();
            let all = services.values().map(Vec::len).sum::<usize>();
            let expanded = open(&node);
            rows.push(Row {
                depth: 1,
                label: (*project).to_owned(),
                detail: format!("{up}/{all} running"),
                icon: if up > 0 { "docker-compose-running" } else { "docker-compose-stopped" },
                expanded: Some(expanded),
                selector: format!("svc-compose-{project}"),
                node,
            });
            if !expanded {
                continue;
            }
            for (service, containers) in services {
                let node = Node::Service((*project).to_owned(), (*service).to_owned());
                let expanded = open(&node);
                rows.push(Row {
                    depth: 2,
                    label: (*service).to_owned(),
                    detail: String::new(),
                    icon: if containers.iter().any(|c| c.running()) {
                        "docker-service-up"
                    } else {
                        "docker-service-stopped"
                    },
                    expanded: Some(expanded),
                    selector: format!("svc-service-{project}/{service}"),
                    node,
                });
                if expanded {
                    rows.extend(containers.iter().map(|c| container_row(c, 3)));
                }
            }
        }
        if !g.single.is_empty() {
            rows.extend(g.single.iter().map(|c| container_row(c, 1)));
        }
        if !snapshot.images.is_empty() {
            let expanded = open(&Node::Images);
            rows.push(Row {
                depth: 1,
                node: Node::Images,
                label: crate::locale::text("Images").to_string(),
                detail: snapshot.images.len().to_string(),
                icon: "docker-images",
                expanded: Some(expanded),
                selector: "svc-images".into(),
            });
            if expanded {
                rows.extend(snapshot.images.iter().map(|i| Row {
                    depth: 2,
                    node: Node::Image(i.reference()),
                    label: i.reference(),
                    detail: i.size.clone(),
                    icon: "docker-image",
                    expanded: None,
                    selector: format!("svc-image-{}", i.reference()),
                }));
            }
        }
        rows
    }

    /// The labels of the rows as shown, for tests.
    pub fn labels(&self) -> Vec<String> {
        self.rows().into_iter().map(|r| format!("{}{}", "  ".repeat(r.depth), r.label)).collect()
    }
}

impl Focusable for ServicesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Drop for ServicesPanel {
    fn drop(&mut self) {
        for id in [self.log_request.take(), self.events_request.take(), self.pushing.take()].into_iter().flatten() {
            self.backend.host.cancel_request(id);
        }
    }
}

impl Render for ServicesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.started {
            self.start(cx);
        }
        let p = *theme::palette(cx);
        let selected_running = match &self.selected {
            Some(node @ (Node::Container(_) | Node::Service(..) | Node::Project(_))) => {
                let ids = self.ids(node);
                Some(ids.iter().any(|id| self.container(id).is_some_and(DockerContainer::running)))
            }
            _ => None,
        };
        let tool =
            |id: &'static str, icon: &'static str, label: &'static str, enabled: bool, cx: &mut Context<Self>| {
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::control_radius())
                    .when(enabled, |d| d.hover(|d| d.bg(p.toolbar_hover)))
                    .when(!enabled, |d| d.opacity(0.4))
                    .tooltip(theme::tooltip(label))
                    .child(icons::icon(icon, px(16.), cx))
            };
        let can =
            |want_running: bool| !self.busy && selected_running.is_some_and(|r| r == want_running || !want_running);
        let toolbar =
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap_1()
                .px_1()
                .py_1()
                .border_r_1()
                .border_color(p.border)
                .child(
                    tool("svc-refresh", "refresh", "Refresh", true, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .child(
                    tool("svc-start", "run", "Start", can(false), cx)
                        .on_click(cx.listener(|this, _, _, cx| this.op(ContainerOp::Start, cx))),
                )
                .child(
                    tool("svc-stop", "stop", "Stop", can(true), cx)
                        .on_click(cx.listener(|this, _, _, cx| this.op(ContainerOp::Stop, cx))),
                )
                .child(
                    tool("svc-restart", "rerun", "Restart", can(true), cx)
                        .on_click(cx.listener(|this, _, _, cx| this.op(ContainerOp::Restart, cx))),
                )
                .child(
                    tool("svc-scroll-end", "scroll-to-end", "Scroll to End", true, cx)
                        .when(self.follow_end, |d| d.bg(p.selected))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_follow_end(cx))),
                )
                .when_some(self.dev_container(), |d, container| {
                    d.child(tool("svc-limits", "settings", "Change Limits\u{2026}", true, cx).on_click(
                        cx.listener(move |_, _, _, cx| cx.emit(ServicesEvent::ChangeLimits(container.clone()))),
                    ))
                });
        let menu = self.context_menu(cx);
        let rows = self.rows();
        let tree = rows.into_iter().enumerate().map(|(i, row)| {
            let selected = self.selected.as_ref() == Some(&row.node);
            let node = row.node.clone();
            let fold = row.node.clone();
            let on_menu = row.node.clone();
            let selector = row.selector.clone();
            div()
                .id(("svc-row", i))
                .debug_selector(move || selector)
                .h(px(24.))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .pl(px(6. + row.depth as f32 * 16.))
                .pr_2()
                .when(selected, |d| d.bg(p.selected))
                .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                .child(match row.expanded {
                    Some(open) => div()
                        .id(("svc-twisty", i))
                        .child(icons::icon(if open { "chevron-down" } else { "chevron-right" }, px(16.), cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle(fold.clone(), cx);
                        }))
                        .into_any_element(),
                    None => div().w(px(16.)).into_any_element(),
                })
                .child(icons::icon(row.icon, px(16.), cx))
                .child(div().whitespace_nowrap().child(row.label))
                .when(!row.detail.is_empty(), |d| {
                    d.child(div().text_color(p.fg_muted).whitespace_nowrap().overflow_hidden().child(row.detail))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    this.select(node.clone(), cx);
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.select(on_menu.clone(), cx);
                        this.menu = Some((event.position, on_menu.clone()));
                        cx.notify();
                    }),
                )
        });
        let shown_log = match (&self.selected, &self.log) {
            (Some(Node::Container(id)), Some((log_id, lines))) if id == log_id => Some(lines),
            (Some(Node::Image(name)), Some((log_id, lines))) if push_log(name) == *log_id => Some(lines),
            _ => None,
        };
        let details: AnyElement = match shown_log {
            Some(lines) => div()
                .id("svc-logs")
                .debug_selector(|| "svc-logs".into())
                .track_scroll(&self.log_scroll)
                .size_full()
                .overflow_y_scroll()
                .on_scroll(cx.listener(|this, event, window, cx| this.log_scrolled(event, window, cx)))
                .px_2()
                .py_1()
                .font_family(theme::CODE_FONT)
                .text_size(metrics::fs_ui())
                .children(lines.iter().map(|l| {
                    div().whitespace_nowrap().text_color(if l.stderr { p.danger } else { p.fg }).child(l.text.clone())
                }))
                .when(lines.is_empty(), |d| d.child(div().text_color(p.fg_muted).child("The log is empty")))
                .into_any_element(),
            None => div()
                .p_3()
                .text_color(p.fg_muted)
                .child(match &self.selected {
                    Some(Node::Service(..) | Node::Project(_)) => {
                        let n = self.selected.as_ref().map(|n| self.ids(n).len()).unwrap_or(0);
                        format!("{n} container{}", if n == 1 { "" } else { "s" })
                    }
                    _ => "Select a container to see its log".into(),
                })
                .into_any_element(),
        };
        div()
            .id("services-panel")
            .key_context("ServicesPanel")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_row()
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .children(menu)
            .child(toolbar)
            .child(
                div()
                    .w(px(320.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(p.border)
                    .when_some(self.error.clone(), |d, e| {
                        d.child(div().debug_selector(|| "svc-error".into()).px_2().py_1().text_color(p.danger).child(e))
                    })
                    .child(div().id("svc-tree").flex_1().min_h_0().overflow_y_scroll().children(tree)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .when(selected_running.is_some(), |d| d.child(self.charts(cx)))
                    .child(div().flex_1().min_h_0().child(details)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn container(name: &str, project: Option<&str>, service: Option<&str>, state: &str) -> DockerContainer {
        DockerContainer {
            id: format!("id-{name}"),
            name: name.into(),
            image: "busybox".into(),
            command: String::new(),
            state: state.into(),
            status: String::new(),
            ports: String::new(),
            created_at: String::new(),
            compose_project: project.map(Into::into),
            compose_service: service.map(Into::into),
            compose_working_dir: None,
            compose_files: Vec::new(),
            mounts: Vec::new(),
            networks: Vec::new(),
            labels: BTreeMap::new(),
        }
    }

    #[test]
    fn compose_metrics_include_running_members_once_and_reflect_removals() {
        let web = container("web", Some("shop"), Some("web"), "running");
        let api = container("api", Some("shop"), Some("api"), "running");
        let idle = container("idle", Some("shop"), Some("db"), "exited");
        let project = Node::Project("shop".into());
        let mut all = vec![web.clone(), web, idle, api];
        assert_eq!(usage::members(&project, &all), ["id-api", "id-web"]);
        assert_eq!(usage::members(&Node::Container("id-api".into()), &all), ["id-api"]);
        all.pop();
        assert_eq!(usage::members(&project, &all), ["id-web"]);
    }

    #[test]
    fn only_a_running_dev_container_has_limits_to_change() {
        let mut dev = container("dev", None, None, "running");
        assert_eq!(limits::DevContainer::of(&dev), None);
        dev.labels.insert("devcontainer.local_folder".into(), "/work".into());
        assert_eq!(limits::DevContainer::of(&dev).unwrap().name, "dev");
        dev.state = "exited".into();
        assert_eq!(limits::DevContainer::of(&dev), None);
    }

    #[test]
    fn compose_containers_group_under_project_and_service() {
        let all = vec![
            container("web-1", Some("shop"), Some("web"), "running"),
            container("solo", None, None, "exited"),
            container("db-1", Some("shop"), Some("db"), "exited"),
            container("web-2", Some("shop"), Some("web"), "running"),
        ];
        let g = group(&all);
        assert_eq!(g.single.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["solo"]);
        let shop = &g.projects["shop"];
        assert_eq!(shop.keys().copied().collect::<Vec<_>>(), ["db", "web"]);
        assert_eq!(shop["web"].iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["web-1", "web-2"]);
    }
}
