//! The pages plugins have in the Settings window: the settings each one declares (`[contributes.settings]`) with the
//! control their schema asks for, its secrets, the page's own actions, and what the plugin may do. Settings wait in
//! the window's [`Draft`] for Apply; secrets and permissions take effect at once, as they are no settings.

use super::ui;
use crate::backend::Backend;
use crate::locale::{message, messages, text as tr};
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Enter, Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState, SliderValue};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeError, IdeResult};
use ide_host::plugins::PluginInfo;
use ide_host::plugins::ui_points::{SettingOption, SettingSchema, setting_icon_asset};
use ide_workspace::SettingsScope;
use ide_workspace::settings::{key_segments, plugin_setting};
use serde::Deserialize;
use serde_json::{Map, Value as Json};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::Duration;

const LIMITS: &str = "The value exceeds this setting's limits.";
const BAD_HOST: &str = "Enter a host (example.com) or a URL (https://example.com/).";
/// How many rows an array setting may hold.
const MAX_ROWS: usize = 1000;

#[derive(Clone, Debug, Deserialize)]
struct Action {
    title: String,
    command: String,
}

#[derive(Clone, Debug, Deserialize)]
struct DeclaredPage {
    id: String,
    title: String,
    properties: Vec<SettingSchema>,
    #[serde(default)]
    actions: Vec<Action>,
}

#[derive(Debug, Deserialize)]
struct Declared {
    title: String,
    #[serde(default)]
    properties: Vec<SettingSchema>,
    #[serde(default)]
    pages: Vec<DeclaredPage>,
}

#[derive(Clone, Debug, Deserialize)]
struct Secret {
    name: String,
    label: String,
    #[serde(default)]
    description: Option<String>,
}

/// What one page shows.
#[derive(Clone, Debug, Default)]
struct Content {
    plugin: String,
    properties: Vec<SettingSchema>,
    actions: Vec<Action>,
    secrets: Vec<Secret>,
    /// Namespaces the plugin stores secrets in while it runs.
    groups: Vec<Secret>,
    permissions: bool,
}

fn page_prefix(plugin: &str) -> String {
    format!("plugins.{}", plugin.replace('.', "-"))
}

/// The Settings page to open for a plugin: the one it names, its permissions, or else its first.
pub fn page_id(plugin: &str, page: Option<&str>, permissions: bool, cx: &App) -> Option<String> {
    let ids: Vec<String> = pages(cx).iter().map(|p| p.id.to_string()).collect();
    let prefix = page_prefix(plugin);
    let known = |id: String| ids.contains(&id).then_some(id);
    if permissions && let Some(id) = known(format!("{prefix}.permissions")) {
        return Some(id);
    }
    page.and_then(|page| known(format!("{prefix}.settings:{page}")))
        .or_else(|| known(prefix.clone()))
        .or_else(|| ids.iter().find(|id| id.starts_with(&format!("{prefix}.settings:"))).cloned())
}

/// The setting a plugin asked to show, until its page has: the plugin and the key.
#[derive(Default)]
struct Wanted(Option<(String, String)>);

impl Global for Wanted {}

/// How long a setting a plugin pointed at stays marked.
const MARKED: Duration = Duration::from_millis(1600);

/// Opens the Settings page of `plugin` that `page` names, `None` when it has none. `page#key` and `#key` also scroll to
/// the setting `key` and focus it.
pub fn open_page(
    backend: &Backend,
    plugin: &str,
    page: Option<&str>,
    permissions: bool,
    window: &mut Window,
    cx: &mut App,
) -> Option<()> {
    let (page, key) = page.map_or((None, None), |p| match p.split_once('#') {
        Some((page, key)) => (Some(page).filter(|p| !p.is_empty()), Some(key)),
        None => (Some(p), None),
    });
    let id = page_id(plugin, page, permissions, cx)?;
    crate::settings::open(backend.clone(), Some(&id), window, cx);
    cx.set_global(Wanted(key.map(|key| (plugin.to_owned(), key.to_owned()))));
    Some(())
}

/// The pages of the plugins that run now.
pub fn pages(cx: &App) -> Vec<PageSpec> {
    let mut out = Vec::new();
    let secrets_of = |point: &str| {
        let mut found: BTreeMap<String, Vec<Secret>> = BTreeMap::new();
        for c in ui::all_declarations(point, cx) {
            if let Ok(secret) = serde_json::from_value(c.decl) {
                found.entry(c.plugin_id).or_default().push(secret);
            }
        }
        found
    };
    let (mut secrets, mut groups_of) = (secrets_of("secrets"), secrets_of("secretGroups"));
    let mut declared: BTreeMap<String, Declared> = BTreeMap::new();
    for c in ui::all_declarations("settings", cx) {
        match serde_json::from_value(c.decl) {
            Ok(settings) => drop(declared.insert(c.plugin_id, settings)),
            Err(e) => tracing::warn!("settings of plugin {}: {e}", c.plugin_id),
        }
    }
    for (plugin, name, asks) in ui::plugins(cx) {
        let secrets = secrets.remove(&plugin).unwrap_or_default();
        let groups = groups_of.remove(&plugin).unwrap_or_default();
        let prefix = page_prefix(&plugin);
        let content = Content { plugin: plugin.clone(), secrets, groups, ..Content::default() };
        match declared.remove(&plugin) {
            Some(d) if !d.pages.is_empty() => {
                let group = format!("{} \u{203a} {}", tr(groups::PLUGINS), d.title);
                let count = d.pages.len();
                for (i, p) in d.pages.into_iter().enumerate() {
                    let content = Content { properties: p.properties, actions: p.actions, ..content.clone() };
                    out.push(page(format!("{prefix}.settings:{}", p.id), &group, p.title, i, &name, content));
                }
                if asks {
                    let content = Content { plugin, permissions: true, ..Content::default() };
                    let title = tr("Permissions").to_string();
                    out.push(page(format!("{prefix}.permissions"), &group, title, count, &name, content));
                }
            }
            d => {
                if d.is_none() && content.secrets.is_empty() && content.groups.is_empty() && !asks {
                    continue;
                }
                let (title, properties) = d.map_or((name.clone(), Vec::new()), |d| (d.title, d.properties));
                out.push(page(
                    prefix,
                    groups::PLUGINS,
                    title,
                    0,
                    &name,
                    Content { properties, permissions: asks, ..content },
                ));
            }
        }
    }
    out
}

fn page(id: String, group: &str, title: String, order: usize, plugin: &str, content: Content) -> PageSpec {
    let mut words = vec![SharedString::from(plugin.to_owned()), content.plugin.clone().into()];
    content.properties.iter().for_each(|s| add_words(s, &mut words));
    words.extend(content.actions.iter().map(|a| a.title.clone().into()));
    words.extend(content.secrets.iter().chain(&content.groups).map(|s| s.label.clone().into()));
    if content.permissions {
        words.push("Permissions".into());
    }
    let (content, key) = (Rc::new(content), SharedString::from(format!("plugin-settings-{id}")));
    let label = if content.properties.is_empty() { "" } else { "Settings of the plugin; projects can override them." };
    let per_project = !content.properties.is_empty();
    let body = Opt::Custom {
        label: label.into(),
        keywords: words,
        render: Rc::new(move |draft, scope, window, cx| {
            let (draft, content) = (draft.clone(), content.clone());
            let view = window
                .use_keyed_state(key.clone(), cx, |window, cx| PluginSettings::new(draft, content, scope, window, cx));
            view.into_any_element()
        }),
    };
    PageSpec {
        id: id.into(),
        group: group.to_owned().into(),
        title: title.into(),
        order: order as i32,
        keywords: Vec::new(),
        project_scope: per_project,
        sections: vec![Section::plain(vec![body])],
    }
}

fn add_words(s: &SettingSchema, out: &mut Vec<SharedString>) {
    out.extend([s.key.clone().into(), s.title.clone().into()]);
    out.extend(s.description.iter().chain(&s.group).cloned().map(SharedString::from));
    out.extend(s.options.iter().flatten().cloned().map(SharedString::from));
    for option in &s.enum_options {
        out.push(option.label.clone().into());
        out.extend(option.description.clone().map(SharedString::from));
    }
    s.items.iter().for_each(|item| add_words(item, out));
    s.properties.iter().for_each(|p| add_words(p, out));
}

/// Which settings show for `values`: those without a condition, and those whose condition holds while the setting
/// it names shows as well.
fn shown(properties: &[SettingSchema], values: &BTreeMap<&str, Json>) -> Vec<bool> {
    fn holds(s: &SettingSchema, all: &[SettingSchema], values: &BTreeMap<&str, Json>, depth: usize) -> bool {
        let Some(when) = &s.when else { return true };
        let Some(target) = all.iter().find(|t| t.key == when.key).filter(|_| depth <= all.len()) else { return true };
        let value = values.get(target.key.as_str());
        when.values().any(|v| Some(v) == value) && holds(target, all, values, depth + 1)
    }
    properties.iter().map(|s| holds(s, properties, values, 0)).collect()
}

/// `value` as the text field of a setting shows it.
fn as_text(value: &Json) -> String {
    match value {
        Json::String(s) => s.clone(),
        Json::Null => String::new(),
        other => other.to_string(),
    }
}

/// What the user typed as a value of `s`; `None` when it is none.
fn parse(s: &SettingSchema, text: &str) -> Option<Json> {
    let value = match s.kind.as_str() {
        "integer" => Json::from(text.trim().parse::<i64>().ok()?),
        "number" => {
            let text = text.trim();
            match text.parse::<i64>() {
                Ok(whole) => Json::from(whole),
                Err(_) => Json::from(text.parse::<f64>().ok().filter(|n| n.is_finite())?),
            }
        }
        _ => Json::String(text.to_owned()),
    };
    s.accepts(&value).then_some(value)
}

/// The range and the increment of a slider.
fn slider_range(s: &SettingSchema) -> (f64, f64, f64) {
    let (min, max) = (s.minimum.unwrap_or(0.), s.maximum.unwrap_or(100.));
    let step = s.step.unwrap_or(if s.kind == "integer" { 1. } else { (max - min) / 100. });
    (min, max, step)
}

/// The value of a slider at `raw`: on a step, within the range, without the noise of single precision.
fn slider_value(s: &SettingSchema, raw: f32) -> Json {
    let (min, max, step) = slider_range(s);
    let steps = if step > 0. { ((f64::from(raw) - min) / step).round() } else { 0. };
    let value = (min + steps * step).clamp(min, max);
    if s.kind == "integer" {
        return Json::from(value.round() as i64);
    }
    Json::from((value * 1e6).round() / 1e6)
}

/// One control: a setting, or a cell of an array setting's row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Path {
    setting: usize,
    /// The row, and the property of an object row.
    cell: Option<(usize, Option<usize>)>,
}

impl Path {
    fn of(setting: usize) -> Self {
        Self { setting, cell: None }
    }
}

enum Control {
    Line(Entity<InputState>),
    Area(Entity<TextareaState>),
    Slider(Entity<SliderState>),
    Color(Entity<ColorPickerState>),
}

/// A control with a state of its own, and the value it was last told.
struct Held {
    control: Control,
    given: Json,
    _subscription: Subscription,
}

struct SecretField {
    input: Entity<InputState>,
    set: bool,
    _subscription: Subscription,
}

pub struct PluginSettings {
    draft: Entity<Draft>,
    content: Rc<Content>,
    scope: PageScope,
    held: BTreeMap<Path, Held>,
    /// The fields whose text is no value of their setting, and why.
    invalid: BTreeMap<Path, &'static str>,
    resets: u64,
    layer: SettingsScope,
    secrets: Vec<SecretField>,
    /// The stored entries of the secret groups, `group/entry`.
    entries: Vec<String>,
    info: Option<PluginInfo>,
    /// An action of the page, a secret or a permission is on its way.
    busy: bool,
    error: Option<String>,
    /// The setting a plugin pointed at, and whether it was scrolled to.
    marked: Option<(usize, bool, Task<()>)>,
    _draft: Subscription,
    _wanted: Subscription,
}

impl PluginSettings {
    fn new(
        draft: Entity<Draft>,
        content: Rc<Content>,
        scope: PageScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let secrets = (0..content.secrets.len())
            .map(|i| {
                let input = cx.new(|cx| InputState::new(window, cx).masked(true));
                let subscription =
                    cx.subscribe_in(&input, window, move |this, _, e: &InputEvent, window, cx| match e {
                        InputEvent::Change => cx.notify(),
                        InputEvent::PressEnter { .. } => this.save_secret(i, true, window, cx),
                        _ => {}
                    });
                SecretField { input, set: false, _subscription: subscription }
            })
            .collect();
        let (resets, layer) = (draft.read(cx).resets(), draft.read(cx).scope());
        let observed = cx.observe(&draft, |this: &mut Self, draft, cx| {
            let (resets, layer) = (draft.read(cx).resets(), draft.read(cx).scope());
            if (resets, layer) != (this.resets, this.layer) {
                (this.resets, this.layer) = (resets, layer);
                // The fields show what the settings hold again, not what was typed.
                for path in std::mem::take(&mut this.invalid).into_keys() {
                    this.held.remove(&path);
                }
                draft.update(cx, |d, cx| d.set_blocking(None, cx));
            }
            cx.notify();
        });
        cx.default_global::<Wanted>();
        let mut this = Self {
            draft,
            content,
            scope,
            held: BTreeMap::new(),
            invalid: BTreeMap::new(),
            resets,
            layer,
            secrets,
            entries: Vec::new(),
            info: None,
            busy: false,
            error: None,
            marked: None,
            _draft: observed,
            _wanted: cx.observe_global::<Wanted>(|_, cx| cx.notify()),
        };
        this.reload(cx);
        this
    }

    fn backend(&self, cx: &App) -> Backend {
        self.draft.read(cx).backend().clone()
    }

    /// Reads which secrets are stored and what the plugin may do.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.content.secrets.is_empty() && self.content.groups.is_empty() && !self.content.permissions {
            return;
        }
        let Some(plugins) = self.backend(cx).plugins() else { return };
        let id = self.content.plugin.clone();
        let project = self.backend(cx).plugin_project();
        let task = cx.background_spawn(async move {
            let info = plugins.list(project.as_deref()).plugins.into_iter().find(|p| p.id == id);
            (plugins.secrets(&id).unwrap_or_default(), info)
        });
        cx.spawn(async move |this, cx| {
            let (stored, info) = task.await;
            this.update(cx, |this, cx| {
                for (secret, field) in this.content.secrets.iter().zip(&mut this.secrets) {
                    field.set = stored.iter().any(|(name, set)| *name == secret.name && *set);
                }
                let own = |name: &str| this.content.secrets.iter().any(|s| s.name == name);
                this.entries =
                    stored.into_iter().filter(|(name, set)| *set && !own(name)).map(|(name, _)| name).collect();
                this.info = info;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs `work` on the plugin host, then reads the page's state again.
    fn change(
        &mut self,
        work: impl FnOnce(&ide_host::plugins::PluginHost, &str) -> IdeResult<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(plugins) = self.backend(cx).plugins().filter(|_| !self.busy) else { return };
        let id = self.content.plugin.clone();
        self.busy = true;
        self.error = None;
        cx.notify();
        let task = cx.background_spawn(async move { work(&plugins, &id) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                this.error = result.err().map(|e| e.message);
                this.reload(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn save_secret(&mut self, i: usize, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.secrets[i].input.clone();
        let value = keep.then(|| input.read(cx).value().trim().to_owned());
        if self.busy || value.as_ref().is_some_and(String::is_empty) {
            return;
        }
        input.update(cx, |s, cx| s.set_value("", window, cx));
        let name = self.content.secrets[i].name.clone();
        self.change(move |plugins, id| plugins.set_secret(id, &name, value.as_deref()), cx);
    }

    /// The value setting `i` has now: what is stored or staged, else its default.
    fn value(&self, i: usize, cx: &App) -> Json {
        let s = &self.content.properties[i];
        let stored = self.draft.read(cx).get(&plugin_setting(&self.content.plugin, &s.key), self.scope);
        if s.accepts(&stored) { stored } else { s.default.clone() }
    }

    fn schema(&self, path: Path) -> &SettingSchema {
        let s = &self.content.properties[path.setting];
        match (path.cell, &s.items) {
            (Some((_, None)), Some(item)) => item,
            (Some((_, Some(column))), Some(item)) => &item.properties[column],
            _ => s,
        }
    }

    fn value_at(&self, path: Path, cx: &App) -> Json {
        let value = self.value(path.setting, cx);
        match path.cell {
            None => value,
            Some((row, None)) => value[row].clone(),
            Some((row, Some(_))) => value[row][&self.schema(path).key].clone(),
        }
    }

    /// Stages `value` for a control, or says why it can't be.
    fn put(&mut self, path: Path, value: Option<Json>, cx: &mut Context<Self>) {
        let problem = match &value {
            Some(v) if self.schema(path).accepts(v) => self.refused_host(path, v, cx).then_some(BAD_HOST),
            _ => Some(LIMITS),
        };
        let was = !self.invalid.is_empty();
        match problem {
            Some(problem) => drop(self.invalid.insert(path, problem)),
            None => drop(self.invalid.remove(&path)),
        }
        if was || problem.is_some() {
            let message = self.invalid.values().next().map(|m| tr(m).to_string());
            self.draft.update(cx, |d, cx| d.set_blocking(message, cx));
        }
        cx.notify();
        let Some(value) = value.filter(|v| problem.is_none() && *v != self.value_at(path, cx)) else { return };
        if let Some(held) = self.held.get_mut(&path) {
            held.given = value.clone();
        }
        let whole = match path.cell {
            None => value,
            Some((row, column)) => {
                let key = column.map(|_| self.schema(path).key.clone());
                let mut rows = self.value(path.setting, cx);
                match key {
                    Some(key) => rows[row][key] = value,
                    None => rows[row] = value,
                }
                rows
            }
        };
        self.stage(path.setting, whole, cx);
    }

    fn stage(&mut self, i: usize, value: Json, cx: &mut Context<Self>) {
        let (key, scope) = (plugin_setting(&self.content.plugin, &self.content.properties[i].key), self.scope);
        self.draft.update(cx, |d, cx| d.set(&key, value, scope, cx));
    }

    /// Replaces the rows of an array setting. What was typed in a row that is no value goes with the change.
    fn set_rows(&mut self, i: usize, rows: Vec<Json>, cx: &mut Context<Self>) {
        self.held.retain(|path, _| path.setting != i);
        if self.invalid.keys().any(|path| path.setting == i) {
            self.invalid.retain(|path, _| path.setting != i);
            let message = self.invalid.values().next().map(|m| tr(m).to_string());
            self.draft.update(cx, |d, cx| d.set_blocking(message, cx));
        }
        self.stage(i, Json::Array(rows), cx);
    }

    /// Whether a setting a network permission reads its host from would hold none.
    fn refused_host(&self, path: Path, value: &Json, cx: &App) -> bool {
        let Some(text) = value.as_str().map(str::trim).filter(|t| !t.is_empty() && path.cell.is_none()) else {
            return false;
        };
        let (plugin, key) = (&self.content.plugin, &self.content.properties[path.setting].key);
        ui::reads_host_of(plugin, key, cx)
            && self.backend(cx).plugins().is_some_and(|p| p.net_setting_host(plugin, key, text).is_err())
    }

    /// The state of the control at `path`, made for its value and told a value it does not have yet.
    fn held(
        &mut self,
        path: Path,
        window: &mut Window,
        cx: &mut Context<Self>,
        make: impl FnOnce(&Json, &mut Window, &mut Context<Self>) -> (Control, Subscription),
    ) -> &Control {
        let value = self.value_at(path, cx);
        let held = self.held.entry(path).or_insert_with(|| {
            let (control, subscription) = make(&value, window, cx);
            Held { control, given: value.clone(), _subscription: subscription }
        });
        if held.given != value {
            let text = as_text(&value);
            match &held.control {
                Control::Line(s) => s.update(cx, |s, cx| s.set_value(text, window, cx)),
                Control::Area(s) => s.update(cx, |s, cx| s.set_value(text, window, cx)),
                Control::Slider(s) => {
                    let at = value.as_f64().unwrap_or_default() as f32;
                    s.update(cx, |s, cx| s.set_value(SliderValue::Single(at), window, cx))
                }
                Control::Color(s) => {
                    if let Ok(color) = Rgba::try_from(text.as_str()) {
                        s.update(cx, |s, cx| s.set_value(color, window, cx))
                    }
                }
            }
            held.given = value;
        }
        &held.control
    }

    fn text_control(&mut self, path: Path, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (label, multiline) = (self.schema(path).title.clone(), self.schema(path).multiline);
        let control = self.held(path, window, cx, |value, window, cx| {
            let text = as_text(value);
            if multiline {
                let state = cx.new(|cx| TextareaState::new(window, cx).default_value(text));
                let subscription = cx.subscribe(&state, move |this, state, e: &InputEvent, cx| {
                    if matches!(e, InputEvent::Change) {
                        let value = parse(this.schema(path), &state.read(cx).value());
                        this.put(path, value, cx);
                    }
                });
                return (Control::Area(state), subscription);
            }
            let state = cx.new(|cx| InputState::new(window, cx).default_value(text));
            let subscription = cx.subscribe(&state, move |this, state, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    let value = parse(this.schema(path), &state.read(cx).value());
                    this.put(path, value, cx);
                }
            });
            (Control::Line(state), subscription)
        });
        match control {
            Control::Area(state) => Textarea::new(state).small().w_full().h(px(96.)).into_any_element(),
            Control::Line(state) => {
                Input::new(state).small().aria_label(SharedString::from(label)).w_full().into_any_element()
            }
            _ => div().into_any_element(),
        }
    }

    fn slider(&mut self, path: Path, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (title, (min, max, step)) = (self.schema(path).title.clone(), slider_range(self.schema(path)));
        let shown = as_text(&self.value_at(path, cx));
        let muted = theme::palette(cx).fg_secondary;
        let control = self.held(path, window, cx, |value, _, cx| {
            let at = value.as_f64().unwrap_or(min) as f32;
            let state = cx.new(|_| {
                SliderState::new()
                    .max(max as f32)
                    .min(min as f32)
                    .step(step as f32)
                    .default_value(SliderValue::Single(at))
            });
            let subscription = cx.subscribe(&state, move |this, _, e: &SliderEvent, cx| {
                let (SliderEvent::Change(at) | SliderEvent::Release(at)) = e;
                let value = slider_value(this.schema(path), at.end());
                this.put(path, Some(value), cx);
            });
            (Control::Slider(state), subscription)
        });
        let Control::Slider(state) = control else { return div().into_any_element() };
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(div().flex_1().child(Slider::new(state).accessibility_label(title)))
            .child(div().w(px(48.)).flex_none().text_color(muted).child(shown))
            .into_any_element()
    }

    fn color(&mut self, path: Path, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let title = self.schema(path).title.clone();
        let shown = as_text(&self.value_at(path, cx));
        let muted = theme::palette(cx).fg_secondary;
        let control = self.held(path, window, cx, |value, window, cx| {
            let color = Rgba::try_from(as_text(value).as_str()).ok();
            let state = cx.new(|cx| {
                let state = ColorPickerState::new(window, cx);
                match color {
                    Some(color) => state.default_value(color),
                    None => state,
                }
            });
            let subscription = cx.subscribe(&state, move |this, _, e: &ColorPickerEvent, cx| {
                let ColorPickerEvent::Change(Some(color)) = e else { return };
                let hex = crate::tokeninfo::hex(*color).to_lowercase();
                this.put(path, Some(Json::String(hex)), cx);
            });
            (Control::Color(state), subscription)
        });
        let Control::Color(state) = control else { return div().into_any_element() };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(ColorPicker::new(state).small().accessibility_label(title))
            .child(div().text_color(muted).child(shown))
            .into_any_element()
    }

    /// The values of an `enum` with how each shows.
    fn options(s: &SettingSchema) -> Vec<SettingOption> {
        if !s.enum_options.is_empty() {
            return s.enum_options.clone();
        }
        let plain = |v: &String| SettingOption {
            value: v.clone(),
            label: v.clone(),
            description: None,
            icon: None,
            icon_dark: None,
        };
        s.options.iter().flatten().map(plain).collect()
    }

    /// The icon of option `i` of the setting at `path`.
    fn option_icon(&self, path: Path, option: &SettingOption, i: usize, cx: &mut App) -> Option<AnyElement> {
        let name = option.icon.as_ref()?.to_string_lossy().into_owned();
        let key = &self.content.properties[path.setting].key;
        let plugins = self.backend(cx).plugins();
        let asset = |dark| setting_icon_asset(key, i, dark);
        ui::icon(&self.content.plugin, &name, asset, metrics::ICON, plugins.as_deref(), cx)
    }

    fn select(&mut self, path: Path, cx: &mut Context<Self>) -> AnyElement {
        let (options, current) = (Self::options(self.schema(path)), as_text(&self.value_at(path, cx)));
        let at = options.iter().position(|o| o.value == current);
        let label = at.map_or(current.clone(), |i| options[i].label.clone());
        let icon = at.and_then(|i| self.option_icon(path, &options[i], i, cx));
        let view = cx.entity();
        div()
            .flex()
            .items_center()
            .gap_2()
            .children(icon)
            .child(
                Button::new(SharedString::from(format!("plugin-setting-select-{path:?}")))
                    .label(label)
                    .small()
                    .outline()
                    .dropdown_caret(true)
                    .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                        for option in &options {
                            let (view, value) = (view.clone(), option.value.clone());
                            let label = match &option.description {
                                Some(hint) => format!("{} \u{2014} {hint}", option.label),
                                None => option.label.clone(),
                            };
                            menu = menu.item(PopupMenuItem::new(label).checked(option.value == current).on_click(
                                move |_, _, cx| {
                                    let value = Json::String(value.clone());
                                    view.update(cx, |this, cx| this.put(path, Some(value), cx));
                                },
                            ));
                        }
                        menu.scrollable(true)
                    }),
            )
            .into_any_element()
    }

    /// An option of a radio group or a checkbox list: its icon and label, and its hint under them.
    fn option_text(&self, path: Path, option: &SettingOption, i: usize, cx: &mut App) -> Div {
        let muted = theme::palette(cx).fg_secondary;
        let icon = self.option_icon(path, option, i, cx);
        let hint = option.description.clone();
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().flex().items_center().gap_1().children(icon).child(option.label.clone()))
            .children(hint.map(|hint| div().text_size(metrics::fs_small()).text_color(muted).child(hint)))
    }

    fn radio(&mut self, path: Path, cx: &mut Context<Self>) -> AnyElement {
        let (options, current) = (Self::options(self.schema(path)), as_text(&self.value_at(path, cx)));
        let selected = options.iter().position(|o| o.value == current);
        let key = self.schema(path).key.clone();
        let radios: Vec<Radio> = options
            .iter()
            .enumerate()
            .map(|(i, option)| {
                let selector = format!("plugin-setting-{key}-{}", option.value);
                Radio::new(i)
                    .debug_selector(move || selector)
                    .accessibility_label(option.label.clone())
                    .small()
                    .child(self.option_text(path, option, i, cx))
            })
            .collect();
        let values: Vec<String> = options.into_iter().map(|o| o.value).collect();
        RadioGroup::vertical(SharedString::from(format!("plugin-setting-radio-{path:?}")))
            .selected_index(selected)
            .children(radios)
            .on_click(cx.listener(move |this, i: &usize, _, cx| {
                this.put(path, Some(Json::String(values[*i].clone())), cx);
            }))
            .into_any_element()
    }

    /// The options side by side, as the Global / This project switch of the window.
    fn segmented(&mut self, path: Path, cx: &mut Context<Self>) -> AnyElement {
        let (options, current) = (Self::options(self.schema(path)), as_text(&self.value_at(path, cx)));
        let key = self.schema(path).key.clone();
        let mut row = div().flex().flex_wrap().gap_1();
        for (i, option) in options.iter().enumerate() {
            let (selector, value) = (format!("plugin-setting-{key}-{}", option.value), option.value.clone());
            let button = Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .children(self.option_icon(path, option, i, cx))
                .label(option.label.clone())
                .when_some(option.description.clone(), |b, hint| b.tooltip(hint));
            let button = if option.value == current { button.primary() } else { button.ghost() };
            row = row.child(button.on_click(cx.listener(move |this, _, _, cx| {
                this.put(path, Some(Json::String(value.clone())), cx);
            })));
        }
        row.into_any_element()
    }

    /// The `enum` of a list's items as checkboxes; the list keeps the order of the `enum`.
    fn checkbox_list(&mut self, path: Path, cx: &mut Context<Self>) -> AnyElement {
        let options = self.schema(path).items.as_deref().map(Self::options).unwrap_or_default();
        let on: BTreeSet<String> = self.value_at(path, cx).as_array().into_iter().flatten().map(as_text).collect();
        let key = self.schema(path).key.clone();
        let values: Rc<Vec<String>> = Rc::new(options.iter().map(|o| o.value.clone()).collect());
        let mut list = div().flex().flex_col().gap_2();
        for (i, option) in options.iter().enumerate() {
            let (values, on) = (values.clone(), on.clone());
            let checked = on.contains(&option.value);
            let toggle = cx.listener(move |this, add: &bool, _, cx| {
                let kept = values.iter().enumerate().filter(|(n, v)| if *n == i { *add } else { on.contains(*v) });
                let value = Json::Array(kept.map(|(_, v)| Json::String(v.clone())).collect());
                this.put(path, Some(value), cx);
            });
            let selector = format!("plugin-setting-{key}-{}", option.value);
            let check = Checkbox::new(SharedString::from(selector.clone()))
                .accessibility_label(option.label.clone())
                .small()
                .checked(checked)
                .on_click(toggle)
                .child(self.option_text(path, option, i, cx));
            list = list.child(div().debug_selector(move || selector).child(check));
        }
        list.into_any_element()
    }

    /// An array setting: a block for each row with its fields, and Add under them.
    fn table(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let s = self.content.properties[i].clone();
        let Some(item) = s.items.clone() else { return div().into_any_element() };
        let rows = self.value(i, cx).as_array().cloned().unwrap_or_default();
        let mut list = div().flex().flex_col().gap_2();
        for row in 0..rows.len() {
            let mut fields = div().flex_1().min_w_0().flex().flex_wrap().gap_3();
            if item.kind == "object" {
                for (column, field) in item.properties.iter().enumerate() {
                    let path = Path { setting: i, cell: Some((row, Some(column))) };
                    fields = fields.child(self.cell(path, field.kind != "boolean", window, cx));
                }
            } else {
                fields = fields.child(self.cell(Path { setting: i, cell: Some((row, None)) }, false, window, cx));
            }
            let button = |name: &str, icon: &'static str, tip: &'static str, off: bool, cx: &mut App| {
                let id = format!("plugin-setting-{}-{name}-{row}", s.key);
                Button::new(SharedString::from(id.clone()))
                    .debug_selector(move || id)
                    .xsmall()
                    .ghost()
                    .child(crate::icons::icon_tinted(icon, metrics::ICON, off.then_some(p.fg_muted), cx))
                    .tooltip(tr(tip))
                    .accessibility_label(tr(tip))
                    .disabled(off)
            };
            let swapped = |a: usize, b: usize| {
                let mut rows = rows.clone();
                if b < rows.len() {
                    rows.swap(a, b);
                }
                rows
            };
            let (above, below) = (swapped(row.saturating_sub(1), row), swapped(row, row + 1));
            let up = button("up", "arrow-up", "Move Up", row == 0, cx)
                .on_click(cx.listener(move |this, _, _, cx| this.set_rows(i, above.clone(), cx)));
            let down = button("down", "arrow-down", "Move Down", row + 1 == rows.len(), cx)
                .on_click(cx.listener(move |this, _, _, cx| this.set_rows(i, below.clone(), cx)));
            let without = rows.clone();
            let remove = button("remove", "trash", "Remove", false, cx).on_click(cx.listener(move |this, _, _, cx| {
                let mut rows = without.clone();
                rows.remove(row);
                this.set_rows(i, rows, cx);
            }));
            list = list.child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .when(item.kind == "object", |d| {
                        d.p_2().border_1().border_color(cx.theme().border).rounded(metrics::control_radius())
                    })
                    .child(fields)
                    .child(div().flex().flex_none().child(up).child(down).child(remove)),
            );
        }
        let (id, full) = (format!("plugin-setting-{}-add", s.key), rows.len() >= MAX_ROWS);
        let add = Button::new(SharedString::from(id.clone()))
            .debug_selector(move || id)
            .label(tr("Add"))
            .small()
            .disabled(full)
            .on_click(cx.listener(move |this, _, _, cx| {
                let mut rows = rows.clone();
                rows.push(fresh(&item));
                this.set_rows(i, rows, cx);
            }));
        list.child(div().flex().child(add)).into_any_element()
    }

    fn cell(&mut self, path: Path, labelled: bool, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let title = self.schema(path).title.clone();
        let control = self.control(path, window, cx);
        let (row, _) = path.cell.unwrap_or_default();
        let (key, column) = (&self.content.properties[path.setting].key, &self.schema(path).key);
        let selector = format!("plugin-setting-{key}-{row}-{column}");
        let control = div().debug_selector(move || selector).child(control);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .min_w(px(130.))
            .when(labelled, |d| d.child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(title)))
            .child(control)
            .children(self.problem(path, cx))
            .into_any_element()
    }

    fn problem(&self, path: Path, cx: &App) -> Option<AnyElement> {
        let message = self.invalid.get(&path)?;
        let danger = cx.theme().danger;
        Some(div().text_size(metrics::fs_small()).text_color(danger).child(tr(message)).into_any_element())
    }

    fn control(&mut self, path: Path, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let s = self.schema(path);
        let presentation = s.presentation.clone().unwrap_or_default();
        match (s.kind.as_str(), presentation.as_str()) {
            ("boolean", _) => {
                let (title, on) = (s.title.clone(), self.value_at(path, cx) == Json::Bool(true));
                Checkbox::new(SharedString::from(format!("plugin-setting-check-{path:?}")))
                    .label(title)
                    .small()
                    .checked(on)
                    .on_click(cx.listener(move |this, on: &bool, _, cx| this.put(path, Some(Json::Bool(*on)), cx)))
                    .into_any_element()
            }
            ("array", "checkbox-list") => self.checkbox_list(path, cx),
            ("array", _) => self.table(path.setting, window, cx),
            (_, "slider") => self.slider(path, window, cx),
            (_, "color") => self.color(path, window, cx),
            (_, "radio") => self.radio(path, cx),
            (_, "segmented") => self.segmented(path, cx),
            _ if s.options.is_some() => self.select(path, cx),
            _ => self.text_control(path, window, cx),
        }
    }

    /// Marks the setting a plugin asked for, when it is one of this page.
    fn take_wanted(&mut self, cx: &mut Context<Self>) {
        let Some((plugin, key)) = cx.try_global::<Wanted>().and_then(|w| w.0.as_ref()) else { return };
        if *plugin != self.content.plugin {
            return;
        }
        let Some(i) = self.content.properties.iter().position(|s| s.key == *key) else { return };
        cx.global_mut::<Wanted>().0 = None;
        let rest = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MARKED).await;
            this.update(cx, |this, cx| {
                this.marked = None;
                cx.notify();
            })
            .ok();
        });
        self.marked = Some((i, false, rest));
    }

    /// The setting `i` as [`Self::setting`] draws it, marked and scrolled to when a plugin pointed at it.
    fn marked_setting(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let field = self.setting(i, window, cx);
        let Some((_, shown, _)) = self.marked.as_mut().filter(|m| m.0 == i) else { return field };
        let first = !std::mem::replace(shown, true);
        if first && let Some(Held { control: Control::Line(input), .. }) = self.held.get(&Path::of(i)) {
            input.update(cx, |input, cx| input.focus(window, cx));
        }
        div()
            .debug_selector(|| "plugin-setting-marked".into())
            .relative()
            .rounded(metrics::control_radius())
            .bg(theme::palette(cx).selected)
            .child(field)
            .when(first, |d| {
                let reveal = canvas(|bounds, window, _| window.request_autoscroll(bounds), |_, _, _, _| {});
                d.child(reveal.absolute().size_full())
            })
            .into_any_element()
    }

    fn setting(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let s = self.content.properties[i].clone();
        let path = Path::of(i);
        let control = self.control(path, window, cx);
        let presentation = s.presentation.as_deref().unwrap_or_default();
        // Lists and long texts take the width; a short control sits beside its title where there is room.
        let wide = s.kind == "array" || s.multiline || presentation == "radio";
        let sample = s.example.as_ref().map(|e| {
            let (theme, text) = (cx.theme(), div().child(e.text.clone()));
            match e.style.as_str() {
                "error" => text.text_color(theme.danger),
                "warning" => text.text_color(theme.warning),
                "info" => text.text_color(theme.info),
                "typo" => text.text_color(theme.success),
                _ => text.text_color(p.fg_secondary),
            }
        });
        let hint = |text: &String| div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(text.clone());
        let control = div()
            .flex()
            .flex_col()
            .gap_1()
            .when(!wide && presentation != "segmented", |d| d.w(px(260.)))
            .max_w_full()
            .child(div().flex().items_center().gap_3().child(div().flex_1().min_w_0().child(control)).children(sample))
            .children(self.problem(path, cx));
        let selector = format!("plugin-setting-{}", s.key);
        let field = div().debug_selector(move || selector).w_full();
        if s.kind == "boolean" {
            return field
                .flex()
                .flex_col()
                .gap_1()
                .child(control.w_full())
                .children(s.description.as_ref().map(hint))
                .into_any_element();
        }
        let title = div().flex().flex_col().child(s.title.clone()).children(s.description.as_ref().map(hint));
        if wide {
            return field.flex().flex_col().gap_2().child(title).child(control).into_any_element();
        }
        field
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_2()
            .child(title.flex_1().min_w(px(150.)))
            .child(control)
            .into_any_element()
    }

    /// Applies what waits in the window, then runs the command of an action.
    fn run(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let (draft, backend, plugin) = (self.draft.clone(), self.backend(cx), self.content.plugin.clone());
        let applied = apply(&draft, false, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = if applied.await {
                let task = cx.update(|_, cx| {
                    let (plugins, scope) = (backend.plugins(), draft.read(cx).scope());
                    backend.call_trusted(cx, move |host, w| async move {
                        let plugins = plugins.ok_or_else(|| IdeError::not_found("no plugins"))?;
                        ide_host::plugins::commands::plugin_run_command(
                            &host,
                            &plugins,
                            &w,
                            plugin,
                            command,
                            None,
                            None,
                            None,
                            Some(scope),
                            None,
                            None,
                        )
                        .await
                    })
                });
                match task {
                    Ok(task) => task.await.map(drop).map_err(|e| e.message),
                    Err(_) => return,
                }
            } else {
                Err(tr("Could not apply settings.").to_string())
            };
            this.update(cx, |this, cx| {
                this.busy = false;
                this.error = result.err();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn secret_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let mut rows = Vec::new();
        for (i, (secret, field)) in self.content.secrets.iter().zip(&self.secrets).enumerate() {
            let empty = field.input.read(cx).value().trim().is_empty();
            let (save, clear) =
                (format!("plugin-secret-save-{}", secret.name), format!("plugin-secret-clear-{}", secret.name));
            let typed = format!("plugin-secret-{}", secret.name);
            let state = if field.set { "Stored" } else { "Not set" };
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(secret.label.clone())
                            .child(div().text_color(p.fg_secondary).child(tr(state))),
                    )
                    .children(secret.description.as_ref().map(|text| {
                        div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(text.clone())
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div().debug_selector(move || typed).child(
                                    Input::new(&field.input)
                                        .small()
                                        .aria_label(SharedString::from(secret.label.clone()))
                                        .w(px(260.)),
                                ),
                            )
                            .child(
                                Button::new(SharedString::from(save.clone()))
                                    .debug_selector(move || save)
                                    .label(tr("Save"))
                                    .small()
                                    .disabled(empty || self.busy)
                                    .on_click(
                                        cx.listener(move |this, _, window, cx| this.save_secret(i, true, window, cx)),
                                    ),
                            )
                            .child(
                                Button::new(SharedString::from(clear.clone()))
                                    .debug_selector(move || clear)
                                    .label(tr("Clear"))
                                    .small()
                                    .disabled(!field.set || self.busy)
                                    .on_click(
                                        cx.listener(move |this, _, window, cx| this.save_secret(i, false, window, cx)),
                                    ),
                            ),
                    )
                    .into_any_element(),
            );
        }
        rows
    }

    /// What the plugin stored in each of its groups, each entry with a button that forgets it.
    fn group_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let mut rows = Vec::new();
        for group in &self.content.groups {
            let prefix = format!("{}/", group.name);
            let entries: Vec<_> = self.entries.iter().filter(|e| e.starts_with(&prefix)).cloned().collect();
            let none = entries.is_empty().then(|| div().text_color(p.fg_muted).child(tr("Nothing saved yet.")));
            let list = entries.iter().map(|name| {
                let (name, id) = (name.clone(), format!("plugin-secret-remove-{name}"));
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().child(name[prefix.len()..].to_owned()))
                    .child(
                        Button::new(SharedString::from(id.clone()))
                            .debug_selector(move || id)
                            .label(tr("Remove"))
                            .small()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let name = name.clone();
                                this.change(move |plugins, id| plugins.set_secret(id, &name, None), cx)
                            })),
                    )
            });
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(group.label.clone())
                            .child(div().text_color(p.fg_secondary).child(entries.len().to_string())),
                    )
                    .children(group.description.as_ref().map(|text| {
                        div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(text.clone())
                    }))
                    .children(none)
                    .children(list)
                    .into_any_element(),
            );
        }
        rows
    }

    fn permission_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let Some(info) = &self.info else { return Vec::new() };
        let mut rows = Vec::new();
        for cap in &info.capabilities {
            let (id, selector) = (cap.id.clone(), format!("plugin-permission-{}", cap.id));
            let note = if cap.optional { cap.id.clone() } else { format!("{} \u{b7} {}", cap.id, tr("Needed to run")) };
            rows.push(
                div()
                    .debug_selector({
                        let selector = selector.clone();
                        move || selector
                    })
                    .child(
                        Checkbox::new(SharedString::from(selector))
                            .label(cap.description.clone())
                            .small()
                            .checked(cap.granted)
                            // Without a required one the plugin does not run: that is what Disable is for.
                            .disabled(self.busy || (!cap.optional && cap.granted))
                            .on_click(cx.listener(move |this, on: &bool, _, cx| {
                                let (id, on) = (id.clone(), *on);
                                this.change(move |host, plugin| host.set_capability(plugin, &id, on).map(drop), cx);
                            }))
                            .child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(note)),
                    )
                    .into_any_element(),
            );
        }
        for (i, net) in info.net_settings.iter().enumerate() {
            let Some(host) = net.pending.clone() else { continue };
            let (key, http, shown) = (net.setting.clone(), net.http, host.clone());
            let id = format!("plugin-host-approve-{i}");
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(message("{host} is not approved yet", "host", &shown))
                    .child(
                        Button::new(SharedString::from(id.clone()))
                            .debug_selector(move || id)
                            .label(tr(if http { "Allow unencrypted HTTP" } else { "Allow" }))
                            .small()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let (key, host) = (key.clone(), host.clone());
                                this.change(
                                    move |plugins, id| plugins.approve_net_setting(id, &key, http, &host).map(drop),
                                    cx,
                                );
                            })),
                    )
                    .into_any_element(),
            );
        }
        rows
    }
}

/// A new row of an array setting.
fn fresh(item: &SettingSchema) -> Json {
    if item.accepts(&item.default) {
        return item.default.clone();
    }
    Json::Object(item.properties.iter().map(|p| (p.key.clone(), p.default.clone())).collect::<Map<_, _>>())
}

impl Render for PluginSettings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.take_wanted(cx);
        let content = self.content.clone();
        let values: Vec<Json> = (0..content.properties.len()).map(|i| self.value(i, cx)).collect();
        let by_key = content.properties.iter().map(|s| s.key.as_str()).zip(values).collect();
        let visible = shown(&content.properties, &by_key);
        let heading = |text: SharedString| div().pt_2().font_weight(FontWeight::SEMIBOLD).child(text);
        let small = |text: SharedString, cx: &App| {
            div().text_size(metrics::fs_small()).text_color(theme::palette(cx).fg_secondary).child(text)
        };
        // Enter in a field is the field's: the window would close on it and lose what was edited.
        let mut body = div().flex().flex_col().gap_4().w_full().text_sm().on_action(|_: &Enter, _, _| {});
        let mut groups: Vec<Option<&String>> = Vec::new();
        for s in content.properties.iter().zip(&visible).filter(|(_, on)| **on).map(|(s, _)| s) {
            if !groups.contains(&s.group.as_ref()) {
                groups.push(s.group.as_ref());
            }
        }
        for group in groups {
            body = body.children(group.map(|title| heading(title.clone().into())));
            for (i, s) in content.properties.iter().enumerate() {
                if visible[i] && s.group.as_ref() == group {
                    body = body.child(self.marked_setting(i, window, cx));
                }
            }
        }
        if !content.actions.is_empty() {
            let buttons = content.actions.iter().enumerate().map(|(i, action)| {
                let (id, command) = (format!("plugin-settings-action-{i}"), action.command.clone());
                Button::new(SharedString::from(id.clone()))
                    .debug_selector(move || id)
                    .label(action.title.clone())
                    .small()
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, window, cx| this.run(command.clone(), window, cx)))
            });
            let buttons = div().flex().flex_wrap().gap_2().children(buttons);
            body = body.child(small(tr("Running an action applies pending settings first."), cx)).child(buttons);
        }
        if !content.secrets.is_empty() || !content.groups.is_empty() {
            body = body.child(heading(tr("Secrets"))).children(self.secret_rows(cx)).children(self.group_rows(cx));
        }
        if content.permissions {
            body = body
                .child(heading(tr("Permissions")))
                .child(small(tr("Permissions change at once, without Apply."), cx))
                .children(self.permission_rows(cx));
        }
        let danger = cx.theme().danger;
        body.children(self.error.clone().map(|e| div().text_color(danger).child(e)))
    }
}

/// Applies `draft` (closing the window after it with `close`), then asks about each host a plugin would reach through
/// a setting that changed; whether everything was stored.
pub fn apply(draft: &Entity<Draft>, close: bool, window: &mut Window, cx: &mut App) -> Task<bool> {
    let changed: Vec<(String, String, bool)> = draft
        .read(cx)
        .changes()
        .into_iter()
        .filter_map(|(_, key, value)| match key_segments(&key)[..] {
            ["plugins", plugin, key] if ui::reads_host_of(plugin, key, cx) => {
                Some((plugin.to_owned(), key.to_owned(), value.as_str().is_none_or(|v| v.trim().is_empty())))
            }
            _ => None,
        })
        .collect();
    let backend = draft.read(cx).backend().clone();
    let task = Draft::apply(draft, window, cx);
    window.spawn(cx, async move |cx| {
        let stored = task.await;
        if stored && close {
            cx.update(|window, cx| window.close_dialog(cx)).ok();
        }
        let Some(plugins) = backend.plugins().filter(|_| !changed.is_empty()) else { return stored };
        let (read, project) = (plugins.clone(), backend.plugin_project());
        let infos = cx.background_spawn(async move { read.list(project.as_deref()).plugins }).await;
        for (plugin, key, cleared) in changed {
            let Some(info) = infos.iter().find(|p| p.id == plugin) else { continue };
            for net in info.net_settings.iter().filter(|n| n.setting == key) {
                let capability = format!("{}:setting:{key}", if net.http { "net.http" } else { "net" });
                if !info.capabilities.iter().any(|c| c.id == capability && c.granted) {
                    continue;
                }
                let http = net.http;
                let allowed = match &net.pending {
                    Some(host) => {
                        let Ok(answer) = cx.update(|window, cx| ask(&info.name, &key, host, http, window, cx)) else {
                            return stored;
                        };
                        answer.await.unwrap_or(false).then(|| host.clone())
                    }
                    None => None,
                };
                let (plugins, plugin, key) = (plugins.clone(), plugin.clone(), key.clone());
                let result = cx
                    .background_spawn(async move {
                        match allowed {
                            Some(host) => plugins.approve_net_setting(&plugin, &key, http, &host).map(drop),
                            None if cleared => plugins.forget_net_setting(&plugin, &key, http).map(drop),
                            None => Ok(()),
                        }
                    })
                    .await;
                if let Err(e) = result {
                    tracing::warn!("network permission of a plugin: {}", e.message);
                }
            }
        }
        stored
    })
}

/// Asks whether `plugin` may connect to `host`; closing the question leaves the host unapproved.
fn ask(
    plugin: &str,
    setting: &str,
    host: &str,
    http: bool,
    window: &mut Window,
    cx: &mut App,
) -> futures::channel::oneshot::Receiver<bool> {
    let (tx, rx) = futures::channel::oneshot::channel();
    let answer = Rc::new(std::cell::Cell::new(Some(tx)));
    let title = messages("Allow {name} to connect to {host}?", &[("name", plugin), ("host", host)]);
    let how = if http {
        "The connection is unencrypted HTTP: anyone on the network can read it."
    } else {
        "This allows this exact host on any port; subdomains need separate permission."
    };
    let body = [
        message("This host comes from the plugin's \u{201c}{setting}\u{201d} setting.", "setting", setting),
        tr(how).to_string(),
        tr("Deny leaves the host unapproved; you can approve it any time in the plugin's permissions.").to_string(),
    ]
    .join(" ");
    window.open_alert_dialog(cx, move |alert, _, _| {
        let button = |id: &'static str, label: &str, allow: bool| {
            let answer = answer.clone();
            Button::new(id).debug_selector(move || id.into()).label(tr(label)).small().on_click(move |_, window, cx| {
                if let Some(tx) = answer.take() {
                    tx.send(allow).ok();
                }
                window.close_dialog(cx);
            })
        };
        let allow = button("plugin-host-allow", if http { "Allow unencrypted HTTP" } else { "Allow" }, true);
        let deny = button("plugin-host-deny", "Deny", false).primary();
        let closed = answer.clone();
        alert
            .title(title.clone())
            .description(body.clone())
            .footer(DialogFooter::new().child(allow).child(deny))
            // Enter and Escape both leave it unapproved.
            .on_ok(|_, _, _| true)
            .on_close(move |_, _, _| drop(closed.take()))
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::{BTreeMap, Json, SettingSchema, parse, shown, slider_value};
    use serde_json::json;
    use std::prelude::v1::test;

    fn schema(more: Json) -> SettingSchema {
        let mut base = json!({ "key": "k", "type": "string", "title": "K", "default": "" });
        base.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(base).unwrap()
    }

    #[test]
    fn a_setting_shows_while_its_condition_and_the_ones_before_it_hold() {
        let all = [
            schema(json!({ "key": "a" })),
            schema(json!({ "key": "b", "when": { "key": "a", "equals": "on" } })),
            schema(json!({ "key": "c", "when": { "key": "b", "in": ["x", "y"] } })),
        ];
        let values = |a: &str, b: &str| BTreeMap::from([("a", json!(a)), ("b", json!(b)), ("c", json!(""))]);
        assert_eq!(shown(&all, &values("on", "y")), [true, true, true]);
        assert_eq!(shown(&all, &values("on", "z")), [true, true, false]);
        assert_eq!(shown(&all, &values("off", "y")), [true, false, false], "a hidden setting hides what hangs on it");
    }

    #[test]
    fn typed_numbers_keep_to_the_kind_and_the_limits() {
        let int = schema(json!({ "type": "integer", "default": 1, "minimum": 1.0, "maximum": 9.0 }));
        assert_eq!(parse(&int, " 7 "), Some(json!(7)));
        assert_eq!([parse(&int, "7.5"), parse(&int, "10"), parse(&int, "")], [None, None, None]);
        let number = schema(json!({ "type": "number", "default": 1 }));
        assert_eq!([parse(&number, "2"), parse(&number, "0.7")], [Some(json!(2)), Some(json!(0.7))]);
        assert_eq!([parse(&number, "NaN"), parse(&number, "x")], [None, None]);
    }

    #[test]
    fn a_slider_stops_on_its_steps() {
        let int = schema(json!({ "type": "integer", "default": 24, "minimum": 16.0, "maximum": 40.0, "step": 2.0 }));
        assert_eq!([slider_value(&int, 23.2), slider_value(&int, 99.)], [json!(24), json!(40)]);
        let number = schema(json!({ "type": "number", "default": 0.8, "minimum": 0.2, "maximum": 1.0, "step": 0.05 }));
        assert_eq!(slider_value(&number, 0.849_999_9), json!(0.85));
    }
}
