//! The tool windows plugins add (`contributes.views`): the plugin says what a view holds, this draws it and tells the
//! plugin what the user does in it. A view that is a web page (`web`) has no window here.

use super::change_review::ChangeReview;
use super::ui::{self, MenuEntry, RunCommand};
use crate::backend::Backend;
use crate::ctxpop::{self, Row as MenuRow};
use crate::icons;
use crate::theme::{self, metrics};
use crate::workspace::{ToolId, Workspace};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_plugin::{FieldValue, View, ViewBody, ViewButton, ViewEvent, ViewField, ViewTable, Viewport};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::sync::{Mutex, OnceLock};

/// A tool window of a plugin: one view, or the views of a group as tabs.
#[derive(Debug, PartialEq, Eq, Hash)]
pub struct PluginTool {
    /// Tells it from every other tool window, across starts.
    pub key: String,
    pub plugin: String,
    /// The view its title and icon are of.
    pub view: String,
    pub title: String,
    pub icon: Option<String>,
    pub location: String,
    pub secondary: bool,
}

/// The one copy of `tool`, so that a [`ToolId`] stays a plain value. A window is only declared so many ways.
fn intern(tool: PluginTool) -> &'static PluginTool {
    static ALL: OnceLock<Mutex<HashSet<&'static PluginTool>>> = OnceLock::new();
    let mut all = ALL.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = all.get(&tool) {
        return known;
    }
    let tool: &'static PluginTool = Box::leak(Box::new(tool));
    all.insert(tool);
    tool
}

/// A view as its plugin declares it.
#[derive(Clone)]
pub struct DeclaredView {
    pub plugin: String,
    pub id: String,
    pub title: String,
    icon: Option<String>,
    location: String,
    secondary: bool,
    pub when: Option<String>,
    /// It compares files (`review`), and whether selecting one opens it in the editor (`reviewInEditor`).
    review: Option<bool>,
    /// The tool window it is in.
    pub key: String,
}

fn declared(backend: &Backend, cx: &App) -> Vec<DeclaredView> {
    ui::declarations("views", &backend.window, cx)
        .into_iter()
        .filter(|c| c.decl["web"].is_null() && c.decl["location"] != "services")
        .filter_map(|c| {
            let (plugin, d) = (c.plugin_id, c.decl);
            let text = |key: &str| d[key].as_str().map(str::to_owned);
            let id = text("id")?;
            let key = match text("group") {
                Some(group) => format!("plugin.{plugin}.group:{group}"),
                None => format!("plugin.{plugin}.{id}"),
            };
            Some(DeclaredView {
                plugin,
                title: text("title")?,
                icon: text("icon"),
                location: text("location")?,
                secondary: d["secondary"].as_bool().unwrap_or(false),
                when: text("when"),
                review: (d["review"] == true).then(|| d["reviewInEditor"] == true),
                id,
                key,
            })
        })
        .collect()
}

/// The plugins' tool windows this window has now: those with a view whose `when` holds.
pub fn tools(backend: &Backend, cx: &App) -> Vec<ToolId> {
    let views = declared(backend, cx);
    if views.is_empty() {
        return Vec::new();
    }
    let facts = ui::facts(backend, cx);
    let mut out = Vec::new();
    for (i, v) in views.iter().enumerate() {
        let first = !views[..i].iter().any(|o| o.key == v.key);
        if first && views.iter().any(|o| o.key == v.key && super::when::holds(o.when.as_deref(), &facts)) {
            out.push(ToolId::Plugin(intern(PluginTool {
                key: v.key.clone(),
                plugin: v.plugin.clone(),
                view: v.id.clone(),
                title: v.title.clone(),
                icon: v.icon.clone(),
                location: v.location.clone(),
                secondary: v.secondary,
            })));
        }
    }
    out
}

/// The views the tool window `key` has now.
pub fn views_of(key: &str, backend: &Backend, cx: &App) -> Vec<DeclaredView> {
    let facts = ui::facts(backend, cx);
    let mut views = declared(backend, cx);
    views.retain(|v| v.key == key && super::when::holds(v.when.as_deref(), &facts));
    views
}

/// The icon of a plugin's tool window.
pub fn icon(tool: &PluginTool, size: Pixels, backend: &Backend, cx: &mut App) -> AnyElement {
    let asset = |_| format!("viewIcon/{}", tool.view);
    let host = backend.plugins();
    let own = tool.icon.as_deref().and_then(|name| ui::icon(&tool.plugin, name, asset, size, host.as_deref(), cx));
    own.unwrap_or_else(|| icons::icon("plugin", size, cx))
}

/// The badge of a window with several views: the sum of numbers, else the first text.
pub fn sum_badges<'a>(badges: impl Iterator<Item = &'a str>) -> Option<String> {
    let badges: Vec<&str> = badges.collect();
    let first = badges.first()?;
    let mut sum = 0u64;
    for badge in &badges {
        match (*badge, badge.parse::<u64>()) {
            ("99+", _) => sum += 100,
            (_, Ok(n)) => sum = sum.saturating_add(n),
            _ => return Some((*first).to_owned()),
        }
    }
    Some(if sum > 99 { "99+".into() } else { sum.to_string() })
}

/// A row of a tree or a list.
#[derive(Clone)]
pub(super) struct Line {
    pub key: String,
    pub parent: Option<String>,
    pub label: String,
    pub icon: Option<String>,
    pub detail: Option<String>,
    pub depth: usize,
    /// `None` for a row that does not open.
    pub open: Option<bool>,
}

fn lines(body: &ViewBody) -> Vec<Line> {
    match body {
        ViewBody::Tree(items) => lines_of(items),
        ViewBody::List(items) => {
            let line = |i: &ide_plugin::ViewListItem| Line {
                key: i.key.clone(),
                parent: None,
                label: i.label.clone(),
                icon: i.icon.clone(),
                detail: i.detail.clone(),
                depth: 0,
                open: None,
            };
            items.iter().map(line).collect()
        }
        _ => Vec::new(),
    }
}

/// The rows of a tree that are not in a folded one.
pub(super) fn lines_of(items: &[ide_plugin::ViewTreeItem]) -> Vec<Line> {
    // An item names a parent that stands before it; any other is a root.
    let mut children: HashMap<Option<usize>, Vec<usize>> = HashMap::new();
    let mut at: HashMap<&str, usize> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        let parent = item.parent.as_deref().and_then(|p| at.get(p).copied());
        children.entry(parent).or_default().push(i);
        at.entry(&item.key).or_insert(i);
    }
    let mut out = Vec::new();
    let mut stack: Vec<(usize, usize)> = children.get(&None).into_iter().flatten().rev().map(|i| (*i, 0)).collect();
    while let Some((i, depth)) = stack.pop() {
        let item = &items[i];
        let below = children.get(&Some(i));
        out.push(Line {
            key: item.key.clone(),
            parent: item.parent.clone().filter(|_| depth > 0),
            label: item.label.clone(),
            icon: item.icon.clone(),
            detail: item.detail.clone(),
            depth,
            open: (item.expandable || below.is_some()).then_some(item.expanded),
        });
        if item.expanded {
            stack.extend(below.into_iter().flatten().rev().map(|i| (*i, depth + 1)));
        }
    }
    out
}

/// Table rows asked for beyond the visible ones, on each side.
const OVERSCAN: usize = 50;

fn wanted(shown: &Range<usize>, total: usize) -> Viewport {
    let first = shown.start.saturating_sub(OVERSCAN);
    let end = (shown.end + OVERSCAN).min(total);
    Viewport { first_row: first as u32, rows: end.saturating_sub(first) as u32 }
}

enum Popup {
    /// The menu of an item (its key; a table's row number).
    Item(String, Vec<MenuEntry>),
    /// The options of a choice field.
    Choice(String, Vec<String>),
}

#[derive(Clone)]
enum Control {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
}

struct TextInput {
    state: Control,
    /// The text the plugin gave.
    given: String,
    _subscription: Subscription,
}

/// The table cell being edited.
struct Cell {
    row: u32,
    column: u32,
    given: String,
    state: Entity<InputState>,
    _subscription: Subscription,
}

pub struct PluginViewPanel {
    backend: Backend,
    workspace: WeakEntity<Workspace>,
    key: String,
    /// The tab chosen in a group.
    chosen: Option<String>,
    /// The view whose content this is.
    shown: Option<(String, String)>,
    content: Option<View>,
    /// The review a view of changed files shows instead of a content.
    review: Option<Entity<ChangeReview>>,
    error: Option<String>,
    stale: bool,
    request: usize,
    viewport: Option<Viewport>,
    selected: Option<String>,
    rows: HashSet<u32>,
    events: VecDeque<ViewEvent>,
    sending: bool,
    inputs: HashMap<String, TextInput>,
    cell: Option<Cell>,
    popup: Option<(Point<Pixels>, Popup)>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl PluginViewPanel {
    pub fn new(key: String, backend: Backend, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            backend,
            workspace,
            key,
            chosen: None,
            shown: None,
            content: None,
            review: None,
            error: None,
            stale: true,
            request: 0,
            viewport: None,
            selected: None,
            rows: HashSet::new(),
            events: VecDeque::new(),
            sending: false,
            inputs: HashMap::new(),
            cell: None,
            popup: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        }
    }

    pub fn choose(&mut self, view: &str, cx: &mut Context<Self>) {
        self.chosen = Some(view.to_owned());
        cx.notify();
    }

    /// The plugin says `view` is to be rendered again; it is once it is on screen.
    pub fn changed(&mut self, plugin: &str, view: &str, cx: &mut Context<Self>) {
        if self.shown.as_ref().is_some_and(|(p, v)| p == plugin && v == view) {
            self.stale = true;
            if let Some(review) = &self.review {
                review.update(cx, |r, cx| r.reload(None, cx));
            }
            cx.notify();
        }
    }

    pub fn review(&self) -> Option<&Entity<ChangeReview>> {
        self.review.as_ref()
    }

    /// The labels on screen, a tree's indented.
    pub fn labels(&self) -> Vec<String> {
        let lines = self.content.iter().flat_map(|c| lines(&c.body));
        lines.map(|l| format!("{}{}", "  ".repeat(l.depth), l.label)).collect()
    }

    pub fn content(&self) -> Option<&View> {
        self.content.as_ref()
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    fn turn_to(&mut self, view: (String, String)) {
        if self.shown.as_ref() == Some(&view) {
            return;
        }
        self.shown = Some(view);
        self.content = None;
        self.error = None;
        self.stale = true;
        self.viewport = None;
        self.selected = None;
        self.rows.clear();
        self.events.clear();
        self.inputs.clear();
        self.cell = None;
        self.popup = None;
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let (Some((plugin, view)), Some(plugins)) = (self.shown.clone(), self.backend.plugins()) else { return };
        self.stale = false;
        self.request += 1;
        let (request, viewport, workspace) = (self.request, self.viewport, self.workspace.clone());
        cx.spawn(async move |this, cx| {
            // The active editor is read after this frame: the workspace may be what is drawing it.
            let editor = workspace.read_with(cx, |w, cx| w.plugin_editor(cx)).ok().flatten();
            let task = this.update(cx, |this, cx| {
                this.backend.call_trusted(cx, move |host, w| async move {
                    ide_host::plugins::views::plugin_view_render(
                        &host, &plugins, &w, plugin, view, viewport, None, editor,
                    )
                    .await
                })
            });
            let Ok(task) = task else { return };
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.request != request {
                    return;
                }
                match result {
                    Ok(content) => {
                        this.error = None;
                        this.take(content);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn take(&mut self, content: View) {
        if let ViewBody::Table(table) = &content.body {
            self.rows.retain(|r| *r < table.total_rows);
        } else if self.selected.is_some()
            && !lines(&content.body).iter().any(|l| Some(&l.key) == self.selected.as_ref())
        {
            self.selected = None;
        }
        let given: HashMap<&str, &str> = match &content.body {
            ViewBody::Form(fields) => fields
                .iter()
                .filter_map(|f| match &f.value {
                    FieldValue::Text(t) | FieldValue::Multiline(t) => Some((f.key.as_str(), t.as_str())),
                    _ => None,
                })
                .collect(),
            _ => HashMap::new(),
        };
        // A field keeps what is being typed unless the plugin gives it another text.
        self.inputs.retain(|key, input| given.get(key.as_str()) == Some(&input.given.as_str()));
        self.content = Some(content);
    }

    /// Tells the plugin what the user did, one event after the other.
    pub fn send(&mut self, event: ViewEvent, cx: &mut Context<Self>) {
        self.events.push_back(event);
        self.send_next(cx);
    }

    fn send_next(&mut self, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        let (Some((plugin, view)), Some(plugins)) = (self.shown.clone(), self.backend.plugins()) else { return };
        let Some(event) = self.events.pop_front() else { return };
        self.sending = true;
        let workspace = self.workspace.clone();
        cx.spawn(async move |this, cx| {
            let editor = workspace.read_with(cx, |w, cx| w.plugin_editor(cx)).ok().flatten();
            let of = (plugin.clone(), view.clone());
            let task = this.update(cx, |this, cx| {
                this.backend.call_trusted(cx, move |host, w| async move {
                    ide_host::plugins::views::plugin_view_event(&host, &plugins, &w, plugin, view, event, None, editor)
                        .await
                })
            });
            let Ok(task) = task else { return };
            let result = task.await;
            this.update(cx, |this, cx| {
                this.sending = false;
                if let Err(e) = result
                    && this.shown.as_ref() == Some(&of)
                {
                    this.error = Some(e.message);
                    cx.notify();
                }
                this.send_next(cx);
            })
            .ok();
        })
        .detach();
    }

    fn select(&mut self, key: &str, cx: &mut Context<Self>) {
        self.selected = Some(key.to_owned());
        self.send(ViewEvent::Select { key: key.to_owned() }, cx);
        cx.notify();
    }

    fn fold(&mut self, key: &str, open: bool, cx: &mut Context<Self>) {
        let key = key.to_owned();
        self.send(if open { ViewEvent::Expand { key } } else { ViewEvent::Collapse { key } }, cx);
    }

    fn open_menu(&mut self, key: String, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((plugin, view)) = self.shown.clone() else { return };
        let list = ui::view_item_menu(&plugin, &view, &key, &self.backend, cx);
        let editable = matches!(&self.content, Some(View { body: ViewBody::Table(t), .. }) if t.editable);
        if !list.is_empty() || editable {
            self.popup = Some((at, Popup::Item(key, list)));
        }
        cx.notify();
    }

    fn popup_rows(&self) -> Vec<MenuRow> {
        match &self.popup {
            Some((_, Popup::Item(_, list))) => {
                let mut rows = ui::rows(list, OWN);
                if let Some(View { body: ViewBody::Table(t), .. }) = &self.content
                    && t.editable
                {
                    if !rows.is_empty() {
                        rows.push(MenuRow::Sep);
                    }
                    let delete = match self.rows.len() {
                        0 | 1 => "Delete Row".to_owned(),
                        n => crate::locale::message("Delete {count} Rows", "count", &n.to_string()),
                    };
                    rows.extend([
                        MenuRow::item(0, "Insert Row Above"),
                        MenuRow::item(1, "Insert Row Below"),
                        MenuRow::Sep,
                        MenuRow::item(2, delete),
                    ]);
                }
                rows
            }
            Some((_, Popup::Choice(key, options))) => {
                let chosen = match &self.content {
                    Some(View { body: ViewBody::Form(fields), .. }) => fields.iter().find(|f| &f.key == key),
                    _ => None,
                };
                let chosen = chosen.and_then(|f| match &f.value {
                    FieldValue::Choice { selected, .. } => Some(selected.as_str()),
                    _ => None,
                });
                let row = |(i, o): (usize, &String)| MenuRow::data(i, o.clone()).active(chosen == Some(o));
                options.iter().enumerate().map(row).collect()
            }
            None => Vec::new(),
        }
    }

    fn pick(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        match self.popup.take() {
            Some((_, Popup::Item(key, list))) if id >= OWN => {
                if let Some(e) = list.get(id - OWN) {
                    let run: RunCommand = e.action(Some(key), &[]);
                    window.dispatch_action(Box::new(run), cx);
                }
            }
            Some((_, Popup::Item(key, _))) => {
                let Ok(row) = key.parse::<u32>() else { return };
                let event = match id {
                    0 => ViewEvent::InsertRow { before: row },
                    1 => ViewEvent::InsertRow { before: row + 1 },
                    _ => {
                        let mut rows: Vec<u32> = self.rows.iter().copied().collect();
                        rows.sort_unstable();
                        ViewEvent::DeleteRows { rows }
                    }
                };
                self.send(event, cx);
            }
            Some((_, Popup::Choice(key, options))) => {
                if let Some(value) = options.into_iter().nth(id) {
                    self.send(ViewEvent::Field { key, value }, cx);
                }
            }
            None => {}
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Keys typed in a field or a cell bubble up here too.
        if !self.focus.is_focused(window) {
            return;
        }
        let key = event.keystroke.key.as_str();
        let Some(content) = &self.content else { return };
        if let ViewBody::Table(table) = &content.body {
            let row = self.rows.iter().min().copied();
            match (key, row) {
                ("enter", Some(row)) => self.send(ViewEvent::TableActivate { row }, cx),
                ("up" | "down", _) if table.total_rows > 0 => {
                    let next = match row {
                        None => 0,
                        Some(r) if key == "up" => r.saturating_sub(1),
                        Some(r) => (r + 1).min(table.total_rows - 1),
                    };
                    self.rows = HashSet::from([next]);
                    self.send(ViewEvent::TableSelect { row: next }, cx);
                    cx.notify();
                }
                _ => return,
            }
            return cx.stop_propagation();
        }
        let lines = lines(&content.body);
        let at = self.selected.as_ref().and_then(|s| lines.iter().position(|l| &l.key == s));
        let line = at.map(|i| lines[i].clone());
        match (key, line) {
            ("up" | "down", _) if !lines.is_empty() => {
                let next = match at {
                    None => 0,
                    Some(i) if key == "up" => i.saturating_sub(1),
                    Some(i) => (i + 1).min(lines.len() - 1),
                };
                self.scroll.scroll_to_item(next);
                if at != Some(next) {
                    self.select(&lines[next].key.clone(), cx);
                }
            }
            ("enter", Some(line)) => self.send(ViewEvent::Activate { key: line.key }, cx),
            ("right", Some(Line { key, open: Some(false), .. })) => self.fold(&key, true, cx),
            ("left", Some(Line { key, open: Some(true), .. })) => self.fold(&key, false, cx),
            ("left", Some(Line { parent: Some(parent), .. })) => self.select(&parent, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    fn line(&self, i: usize, line: Line, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let Line { key, label, icon, detail, depth, open, .. } = line;
        let tree = matches!(self.content, Some(View { body: ViewBody::Tree(_), .. }));
        let selected = self.selected.as_ref() == Some(&key);
        let (click, menu, fold) = (key.clone(), key.clone(), key.clone());
        div()
            .id(("plugin-view-row", i))
            .debug_selector(move || format!("plugin-view-row-{key}"))
            .w_full()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * depth as f32))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .when(tree, |d| {
                let arrow = open.map(|open| if open { "chevron-down" } else { "chevron-right" });
                let selector = format!("plugin-view-fold-{fold}");
                d.child(
                    div()
                        .id(("plugin-view-fold", i))
                        .debug_selector(move || selector.clone())
                        .size(px(14.))
                        .flex_none()
                        .children(arrow.map(|a| icons::icon_tinted(a, px(12.), Some(p.fg_muted), cx)))
                        .when_some(open, |d, open| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.fold(&fold, !open, cx);
                                cx.stop_propagation();
                            }))
                        }),
                )
            })
            .children(icon.filter(|i| icons::known(i)).map(|i| icons::icon(&i, metrics::ICON, cx)))
            .child(div().flex_none().child(label))
            .children(detail.map(|t| {
                div().flex_1().min_w_0().truncate().text_color(p.fg_muted).text_size(metrics::fs_small()).child(t)
            }))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                window.focus(&this.focus, cx);
                if e.click_count() >= 2 {
                    this.send(ViewEvent::Activate { key: click.clone() }, cx);
                } else {
                    this.select(&click, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if this.selected.as_ref() != Some(&menu) {
                        this.select(&menu, cx);
                    }
                    this.open_menu(menu.clone(), e.position, cx);
                }),
            )
            .into_any_element()
    }

    /// The text control of a field, made when the field first shows.
    fn input(
        &mut self,
        key: &str,
        text: &str,
        multiline: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Control {
        if let Some(input) = self.inputs.get(key) {
            return input.state.clone();
        }
        let given = text.to_owned();
        let field = key.to_owned();
        let (state, subscription) = if multiline {
            let state = cx.new(|cx| TextareaState::new(window, cx).default_value(given.clone()));
            let subscription = cx.subscribe(&state, move |this: &mut Self, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur) {
                    this.typed(&field, state.read(cx).value().to_string(), cx);
                }
            });
            (Control::Area(state), subscription)
        } else {
            let state = cx.new(|cx| InputState::new(window, cx).default_value(given.clone()));
            let subscription = cx.subscribe(&state, move |this: &mut Self, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                    this.typed(&field, state.read(cx).value().to_string(), cx);
                }
            });
            (Control::Line(state), subscription)
        };
        self.inputs.insert(key.to_owned(), TextInput { state: state.clone(), given, _subscription: subscription });
        state
    }

    /// A field was left or confirmed with `value`.
    fn typed(&mut self, key: &str, value: String, cx: &mut Context<Self>) {
        if let Some(input) = self.inputs.get_mut(key).filter(|i| i.given != value) {
            input.given = value.clone();
            self.send(ViewEvent::Field { key: key.to_owned(), value }, cx);
        }
    }

    fn field(&mut self, i: usize, field: &ViewField, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let key = field.key.clone();
        let label = div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(field.label.clone());
        let control: AnyElement = match &field.value {
            FieldValue::Label(text) => div().child(text.clone()).into_any_element(),
            FieldValue::ReadonlyText { text, .. } => div()
                .w_full()
                .p(px(6.))
                .rounded(metrics::control_radius())
                .bg(p.hover)
                .children(text.lines().map(|l| div().min_h(metrics::row()).child(l.to_owned())))
                .into_any_element(),
            FieldValue::Text(text) | FieldValue::Multiline(text) => {
                match self.input(&key, text, matches!(field.value, FieldValue::Multiline(_)), window, cx) {
                    Control::Line(state) => Input::new(&state).small().into_any_element(),
                    Control::Area(state) => Textarea::new(&state).small().h(px(96.)).into_any_element(),
                }
            }
            FieldValue::Checkbox(on) => {
                let toggle = cx.listener(move |this, on: &bool, _, cx| {
                    this.send(ViewEvent::Field { key: key.clone(), value: on.to_string() }, cx);
                });
                let selector = format!("plugin-field-{}", field.key);
                return div()
                    .debug_selector(move || selector.clone())
                    .child(
                        Checkbox::new(("plugin-field-box", i)).label(field.label.clone()).checked(*on).on_click(toggle),
                    )
                    .into_any_element();
            }
            FieldValue::Choice { options, selected } => {
                let options = options.clone();
                div()
                    .id(("plugin-field-choice", i))
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded(metrics::control_radius())
                    .border_1()
                    .border_color(p.border)
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .child(selected.clone())
                    .child(icons::icon_tinted("chevron-down", px(12.), Some(p.fg_muted), cx))
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        this.popup = Some((e.position(), Popup::Choice(key.clone(), options.clone())));
                        cx.notify();
                    }))
                    .into_any_element()
            }
        };
        let selector = format!("plugin-field-{}", field.key);
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(label)
            .child(div().debug_selector(move || selector.clone()).child(control))
            .into_any_element()
    }

    fn edit_cell(&mut self, row: u32, column: u32, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let given = text.to_owned();
        let state = cx.new(|cx| InputState::new(window, cx).default_value(given.clone()));
        let subscription = cx.subscribe(&state, move |this: &mut Self, state, event: &InputEvent, cx| {
            if !matches!(event, InputEvent::Blur | InputEvent::PressEnter { .. }) {
                return;
            }
            let Some(Cell { row, column, given, .. }) = this.cell.take() else { return };
            let value = state.read(cx).value().to_string();
            if given != value {
                this.send(ViewEvent::Cell { row, column, value }, cx);
            }
            cx.notify();
        });
        state.update(cx, |s, cx| {
            s.set_selected_range(0..given.len(), cx);
            s.focus(window, cx);
        });
        self.cell = Some(Cell { row, column, given, state, _subscription: subscription });
        cx.notify();
    }

    fn table_row(&self, table: &ViewTable, row: u32, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let cells = row.checked_sub(table.first_row).and_then(|i| table.rows.get(i as usize));
        let on = self.rows.contains(&row);
        let editable = table.editable;
        let cell = |c: usize| {
            let text = cells.and_then(|r| r.get(c)).cloned().unwrap_or_default();
            let editing = self.cell.as_ref().filter(|e| (e.row, e.column as usize) == (row, c));
            let given = text.clone();
            div()
                .id(("plugin-cell", c))
                .debug_selector(move || format!("plugin-cell-{row}-{c}"))
                .flex_1()
                .min_w(px(80.))
                .px(px(6.))
                .truncate()
                .map(|d| match editing {
                    Some(cell) => d.child(Input::new(&cell.state).xsmall()),
                    None => d.child(text),
                })
                .when(editable && cells.is_some(), |d| {
                    d.on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        if e.click_count() == 2 {
                            this.edit_cell(row, c as u32, &given, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                })
        };
        div()
            .id(("plugin-table-row", row as usize))
            .debug_selector(move || format!("plugin-table-row-{row}"))
            .w_full()
            .h(metrics::row())
            .flex()
            .flex_row()
            .items_center()
            .when(on, |d| d.bg(p.selected))
            .when(!on, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().w(px(44.)).flex_none().px(px(6.)).text_color(p.fg_subtle).child((row + 1).to_string()))
            .children((0..table.columns.len()).map(cell))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                if this.cell.is_some() {
                    return;
                }
                window.focus(&this.focus, cx);
                if e.click_count() >= 2 {
                    return this.send(ViewEvent::TableActivate { row }, cx);
                }
                if !e.modifiers().secondary(cx) {
                    this.rows = HashSet::from([row]);
                } else if !this.rows.remove(&row) {
                    this.rows.insert(row);
                }
                this.send(ViewEvent::TableSelect { row }, cx);
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    if !this.rows.contains(&row) {
                        this.rows = HashSet::from([row]);
                        this.send(ViewEvent::TableSelect { row }, cx);
                    }
                    this.open_menu(row.to_string(), e.position, cx);
                }),
            )
            .into_any_element()
    }

    /// The table shows `range`: asks for the rows the plugin has not given yet.
    fn table_shows(&mut self, range: &Range<usize>, cx: &mut Context<Self>) {
        let Some(View { body: ViewBody::Table(t), .. }) = &self.content else { return };
        let given = t.first_row as usize..t.first_row as usize + t.rows.len();
        let end = range.end.min(t.total_rows as usize);
        let want = wanted(range, t.total_rows as usize);
        if (range.start < given.start || end > given.end) && self.viewport != Some(want) {
            self.viewport = Some(want);
            self.stale = true;
            cx.notify();
        }
    }

    fn table(&self, table: &ViewTable, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let sort = table.sort.filter(|_| table.sortable);
        let columns = table.columns.iter().enumerate().map(|(i, name)| {
            let sorted = sort.filter(|s| s.column as usize == i);
            let arrow = sorted.map(|s| if s.descending { "chevron-down" } else { "chevron-up" });
            div()
                .id(("plugin-column", i))
                .debug_selector(move || format!("plugin-column-{i}"))
                .flex_1()
                .min_w(px(80.))
                .px(px(6.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .child(name.clone())
                .children(arrow.map(|a| icons::icon_tinted(a, px(12.), Some(p.fg_muted), cx)))
                .when(table.sortable, |d| {
                    d.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                        let descending = sorted.is_some_and(|s| !s.descending);
                        this.send(ViewEvent::Sort { column: i as u32, descending }, cx);
                    }))
                })
        });
        let header = div()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .text_color(p.fg_muted)
            .border_b_1()
            .border_color(p.border)
            .child(div().w(px(44.)).flex_none())
            .children(columns);
        let list = uniform_list(
            "plugin-table",
            table.total_rows as usize,
            cx.processor(|this, range: Range<usize>, _, cx| {
                this.table_shows(&range, cx);
                let Some(View { body: ViewBody::Table(t), .. }) = this.content.clone() else { return Vec::new() };
                range.map(|r| this.table_row(&t, r as u32, cx)).collect::<Vec<_>>()
            }),
        );
        div().size_full().flex().flex_col().child(header).child(list.flex_1()).into_any_element()
    }

    fn body(&mut self, content: &View, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let note = |text: String| {
            let p = theme::palette(cx);
            div().id("plugin-view-note").p(px(12.)).text_color(p.fg_muted).child(text).into_any_element()
        };
        match &content.body {
            ViewBody::Message(text) => note(text.clone()),
            ViewBody::Html(_) => {
                note(crate::locale::text("This view is a web page, which cannot be shown here.").to_string())
            }
            ViewBody::Table(table) => self.table(table, cx),
            ViewBody::Form(fields) => {
                let fields: Vec<_> = fields.iter().enumerate().map(|(i, f)| self.field(i, f, window, cx)).collect();
                div()
                    .id("plugin-view-form")
                    .size_full()
                    .overflow_y_scroll()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .children(fields)
                    .into_any_element()
            }
            ViewBody::Tree(_) | ViewBody::List(_) => {
                let rows = lines(&content.body).into_iter().enumerate().map(|(i, l)| self.line(i, l, cx));
                let rows: Vec<_> = rows.collect();
                div()
                    .id("plugin-view-list")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .px(px(4.))
                    .children(rows)
                    .into_any_element()
            }
        }
    }

    fn tabs(&self, views: &[DeclaredView], active: &str, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let workspace = self.workspace.upgrade();
        div().h(px(28.)).flex_none().flex().flex_row().items_center().gap(px(2.)).px(px(8.)).children(
            views.iter().enumerate().map(|(i, v)| {
                let on = v.id == active;
                let (id, selector) = (v.id.clone(), format!("plugin-view-tab-{}", v.id));
                let badge = workspace.as_ref().and_then(|w| w.read(cx).view_badge(&v.plugin, &v.id));
                div()
                    .id(("plugin-view-tab", i))
                    .debug_selector(move || selector.clone())
                    .h(px(22.))
                    .px(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .when(on, |d| d.bg(p.selected))
                    .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                    .child(v.title.clone())
                    .children(badge.map(|b| div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(b)))
                    .on_click(cx.listener(move |this, _, _, cx| this.choose(&id, cx)))
            }),
        )
    }
}

/// The first id of the plugins' entries in an item's menu; below it are the app's own.
const OWN: usize = 100;

impl Focusable for PluginViewPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PluginViewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let views = views_of(&self.key, &self.backend, cx);
        let active = views.iter().find(|v| self.chosen.as_ref() == Some(&v.id)).or(views.first()).cloned();
        if let Some(v) = &active {
            self.turn_to((v.plugin.clone(), v.id.clone()));
            self.review.take_if(|r| v.review.is_none() || !r.read(cx).is_of(&v.plugin, &v.id));
            if let Some(in_editor) = v.review.filter(|_| self.review.is_none()) {
                let (backend, ws, focus) = (self.backend.clone(), self.workspace.clone(), self.focus.clone());
                let of = (v.plugin.clone(), v.id.clone());
                let review = cx.new(|cx| ChangeReview::new(backend, ws, of, in_editor, focus, cx));
                // It may turn out to be an ordinary view.
                cx.observe(&review, |_, _, cx| cx.notify()).detach();
                self.review = Some(review);
            }
            if self.stale && self.review.as_ref().is_none_or(|r| r.read(cx).is_fallback()) {
                self.load(cx);
            }
        }
        let grouped = self
            .key
            .starts_with(&format!("plugin.{}.group:", active.as_ref().map(|v| v.plugin.as_str()).unwrap_or_default()));
        let tabs = active.filter(|_| grouped).map(|v| self.tabs(&views, &v.id, cx));
        if let Some(review) = self.review.clone().filter(|r| !r.read(cx).is_fallback()) {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .text_size(metrics::fs_ui())
                .text_color(p.fg)
                .children(tabs)
                .child(div().flex_1().min_h_0().child(review))
                .into_any_element();
        }
        let content = self.content.clone();
        let toolbar = content.as_ref().filter(|c| !c.toolbar.is_empty()).map(|c| {
            let row = div().h(px(28.)).flex_none().flex().flex_row().items_center().gap(px(2.)).px(px(8.));
            row.children(c.toolbar.iter().enumerate().map(|(i, b)| {
                let id = b.id.clone();
                let press =
                    cx.listener(move |this, _: &ClickEvent, _, cx| this.send(ViewEvent::Button { id: id.clone() }, cx));
                button(i, b, press, cx)
            }))
        });
        let body = content.as_ref().map(|c| self.body(c, window, cx));
        let error = self.error.clone().map(|e| {
            let text = match content {
                Some(_) => e,
                None => format!("{}\n{e}", crate::locale::text("The plugin could not show this view")),
            };
            div().flex_none().p(px(8.)).text_color(p.danger).children(text.lines().map(|l| div().child(l.to_owned())))
        });
        let status = content.as_ref().and_then(|c| c.status.clone()).map(|s| {
            div()
                .flex_none()
                .h(metrics::row())
                .flex()
                .items_center()
                .px(px(8.))
                .text_color(p.fg_muted)
                .text_size(metrics::fs_small())
                .child(s)
        });
        let menu = self.popup.as_ref().map(|(at, _)| {
            let (pick, close) = (cx.entity(), cx.entity());
            ctxpop::menu(
                "plugin-view-menu",
                *at,
                &self.popup_rows(),
                move |id| {
                    let panel = pick.clone();
                    Box::new(move |_, window, cx| panel.update(cx, |p, cx| p.pick(id, window, cx)))
                },
                move |_, cx| {
                    close.update(cx, |p, cx| {
                        p.popup = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .children(tabs)
            .children(toolbar)
            .children(error)
            .child(div().flex_1().min_h_0().children(body))
            .children(status)
            .children(menu)
            .into_any_element()
    }
}

/// A button of a view's toolbar: its icon with the label as tooltip, else the label.
pub(super) fn button(
    i: usize,
    b: &ViewButton,
    press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let p = theme::palette(cx);
    let hover = p.hover;
    let (selector, label) = (format!("plugin-view-button-{}", b.id), b.label.clone());
    let icon = b.icon.as_deref().filter(|i| icons::known(i));
    div()
        .id(("plugin-view-button", i))
        .debug_selector(move || selector.clone())
        .h(px(22.))
        .min_w(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(metrics::control_radius())
        .map(|d| match icon {
            Some(name) => d.child(icons::icon(name, metrics::ICON, cx)).tooltip(theme::tooltip(label)),
            None => d.px(px(8.)).child(label),
        })
        .when(!b.enabled, |d| d.opacity(0.4))
        .when(b.enabled, |d| d.cursor_pointer().hover(move |d| d.bg(hover)).on_click(press))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_badge_of_a_group_sums_numbers_and_prefers_text() {
        let sum = |list: &[&str]| sum_badges(list.iter().copied());
        assert_eq!(sum(&[]), None);
        assert_eq!(sum(&["4", "3"]).as_deref(), Some("7"));
        assert_eq!(sum(&["60", "60"]).as_deref(), Some("99+"));
        assert_eq!(sum(&["99+", "1"]).as_deref(), Some("99+"));
        assert_eq!(sum(&["2", "new"]).as_deref(), Some("2"), "the first one, as a text cannot be added");
    }

    #[test]
    fn a_tree_shows_what_is_below_its_open_items() {
        let item = |key: &str, parent: Option<&str>, expanded| ide_plugin::ViewTreeItem {
            key: key.into(),
            parent: parent.map(Into::into),
            label: key.into(),
            icon: None,
            detail: None,
            expandable: false,
            expanded,
        };
        let body = ViewBody::Tree(vec![
            item("a", None, true),
            item("b", None, false),
            item("a1", Some("a"), false),
            item("b1", Some("b"), false),
            item("lost", Some("nowhere"), false),
        ]);
        let shown: Vec<_> = lines(&body).into_iter().map(|l| (l.key, l.depth, l.open)).collect();
        let expect = [("a", 0, Some(true)), ("a1", 1, None), ("b", 0, Some(false)), ("lost", 0, None)];
        assert_eq!(shown, expect.map(|(k, d, o)| (k.to_owned(), d, o)));
    }

    #[test]
    fn a_table_asks_for_rows_around_the_visible_ones() {
        let port = wanted(&(100..120), 130);
        assert_eq!((port.first_row, port.rows), (50, 80));
    }
}
