//! Languages & Frameworks › Language Servers: add, edit, turn off and remove the servers you define in
//! settings (`languageServers.<name>` with `languages`). Overrides of the language definitions' own servers
//! are not listed and never touched; the page edits the user settings. Each server is one draft key, staged as
//! you type and written by Apply.

use crate::locale::{message, text};
use crate::run::{join_args, split_args};
use crate::settings::pages::cmake::remember;
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use crate::theme::metrics;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::{Map, Value as Json};
use std::collections::BTreeSet;

const PAGE: PageScope = PageScope::Global;
const PREFIX: &str = "languageServers";

pub(super) fn page() -> PageSpec {
    PageSpec::new("languages.languageServers", groups::LANGUAGES, "Language Servers")
        .order(5)
        .keywords(&["language server", "lsp", "custom server", "languageServers"])
        .section(Section::plain(vec![Opt::custom(
            "Custom language servers",
            &["add server", "command", "arguments", "root markers", "initialization options", "server settings"],
            |draft, _, window, cx| {
                let draft = draft.clone();
                window
                    .use_keyed_state("settings-language-servers", cx, |w, cx| ServersView::new(draft, w, cx))
                    .into_any_element()
            },
        )]))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    Name,
    Command,
    Args,
    Languages,
    Markers,
    Init,
    Settings,
}

const FIELDS: [Field; 7] =
    [Field::Name, Field::Command, Field::Args, Field::Languages, Field::Markers, Field::Init, Field::Settings];

impl Field {
    fn label(self) -> &'static str {
        match self {
            Field::Name => "Name",
            Field::Command => "Command",
            Field::Args => "Arguments",
            Field::Languages => "Languages",
            Field::Markers => "Root markers",
            Field::Init => "Initialization options",
            Field::Settings => "Server settings",
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Field::Name => "e.g. my-pyright",
            Field::Command => "Executable, e.g. pyright-langserver",
            Field::Args => "e.g. --stdio \"--log file.txt\"",
            Field::Languages => "Language ids, comma-separated, e.g. python",
            Field::Markers => "Files marking a project root, e.g. pyproject.toml",
            Field::Init => "JSON object sent at startup",
            Field::Settings => "JSON object answering workspace/configuration",
        }
    }

    /// The key of the entry the field edits.
    fn key(self) -> &'static str {
        match self {
            Field::Name => "",
            Field::Command => "command",
            Field::Args => "args",
            Field::Languages => "languages",
            Field::Markers => "rootMarkers",
            Field::Init => "initializationOptions",
            Field::Settings => "settings",
        }
    }
}

/// A listed server.
#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub name: String,
    pub enabled: bool,
    pub languages: Vec<String>,
    pub command: String,
}

/// Names a custom server cannot take, besides the ones in use: the language definitions' servers and
/// the tools the IDE installs (a server named like one would be offered that download).
struct Known {
    languages: BTreeSet<String>,
    reserved: BTreeSet<String>,
}

pub struct ServersView {
    draft: Entity<Draft>,
    known: Known,
    name: Entity<InputState>,
    command: Entity<InputState>,
    args: Entity<InputState>,
    languages: Entity<InputState>,
    markers: Entity<InputState>,
    init: Entity<TextareaState>,
    settings: Entity<TextareaState>,
    /// The server the fields show; `None` while they describe a new one.
    selected: Option<String>,
    /// The entry when it was selected, and the field texts then: a field still showing its text goes back to it.
    base: Map<String, Json>,
    shown: [String; 7],
    /// The entry and its saved value as the form last knew them: a draft change that differs is a Reset or an Apply.
    current: Map<String, Json>,
    saved_seen: Json,
    resets: u64,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

fn key_of(name: &str) -> String {
    format!("{PREFIX}.{name}")
}

fn field_key(name: &str, field: &str) -> String {
    format!("{PREFIX}.{name}.{field}")
}

/// Whether `name` is a spelling the host accepts as a server name.
fn name_error(name: &str) -> Option<String> {
    let mut chars = name.chars();
    let first = chars.next()?;
    let ok = first.is_ascii_alphanumeric() && chars.all(|c| c.is_ascii_alphanumeric() || "_+-".contains(c));
    (!ok).then(|| text("Letters, digits, - _ + only").to_string())
}

/// Whether `line` ends inside a quote, reading quotes and backslashes as [`split_args`] does.
fn unclosed_quote(line: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) if c == q => quote = None,
            Some('"') if c == '\\' && chars.peek().is_some_and(|n| "\"\\$`".contains(*n)) => {
                chars.next();
            }
            Some(_) => {}
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c == '\\' => {
                chars.next();
            }
            None => {}
        }
    }
    quote.is_some()
}

fn has_null(value: &Json) -> bool {
    match value {
        Json::Null => true,
        Json::Array(items) => items.iter().any(has_null),
        Json::Object(map) => map.values().any(has_null),
        _ => false,
    }
}

/// `Ok(None)` for empty text; an object without null otherwise.
fn parse_object(input: &str) -> Result<Option<Json>, String> {
    if input.trim().is_empty() {
        return Ok(None);
    }
    let value: Json = serde_json::from_str(input).map_err(|e| e.to_string())?;
    if !value.is_object() {
        return Err(text("Must be a JSON object").to_string());
    }
    if has_null(&value) {
        return Err(text("null is not allowed: leave the key out").to_string());
    }
    Ok(Some(value))
}

fn list(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect()
}

fn blank() -> String {
    text("Required").to_string()
}

fn pretty(value: Option<&Json>) -> String {
    value.map(|v| serde_json::to_string_pretty(v).unwrap_or_default()).unwrap_or_default()
}

fn field_texts(entry: &Map<String, Json>, name: &str) -> [String; 7] {
    let strings = |key: &str| -> Vec<String> {
        entry
            .get(key)
            .and_then(Json::as_array)
            .map_or_else(Vec::new, |a| a.iter().filter_map(Json::as_str).map(str::to_owned).collect())
    };
    [
        name.to_owned(),
        entry.get("command").and_then(Json::as_str).unwrap_or_default().to_owned(),
        join_args(&strings("args")),
        strings("languages").join(", "),
        strings("rootMarkers").join(", "),
        pretty(entry.get("initializationOptions")),
        pretty(entry.get("settings")),
    ]
}

impl ServersView {
    pub fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let host = draft.read(cx).backend().host.clone();
        let configs = host.languages.all();
        let mut reserved: BTreeSet<String> =
            configs.iter().flat_map(|l| l.language_servers.iter().map(|s| s.name.clone())).collect();
        reserved.extend(ide_tools::registry::TOOLS.iter().map(|t| t.name.to_owned()));
        let known = Known { languages: configs.iter().map(|l| l.id.as_str().to_owned()).collect(), reserved };
        let input = |field: Field, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(text(field.hint())))
        };
        let area = |field: Field, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8).placeholder(text(field.hint())))
        };
        let name = input(Field::Name, window, cx);
        let command = input(Field::Command, window, cx);
        let args = input(Field::Args, window, cx);
        let languages = input(Field::Languages, window, cx);
        let markers = input(Field::Markers, window, cx);
        let init = area(Field::Init, window, cx);
        let settings = area(Field::Settings, window, cx);
        let mut subs = vec![cx.observe_in(&draft, window, |this, _, window, cx| this.resync(window, cx))];
        for state in [&name, &command, &args, &languages, &markers] {
            subs.push(cx.subscribe(state, |this, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    this.stage_selected(cx);
                }
            }));
        }
        for state in [&init, &settings] {
            subs.push(cx.subscribe(state, |this, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    this.stage_selected(cx);
                }
            }));
        }
        subs.push(cx.on_release(|this, cx| this.leave(cx)));
        let this = Self {
            draft,
            known,
            name,
            command,
            args,
            languages,
            markers,
            init,
            settings,
            selected: None,
            base: Map::new(),
            shown: Default::default(),
            current: Map::new(),
            saved_seen: Json::Null,
            resets: 0,
            focus: cx.focus_handle().tab_stop(true),
            _subs: subs,
        };
        remember(cx);
        this
    }

    fn input(&self, field: Field) -> Option<&Entity<InputState>> {
        match field {
            Field::Name => Some(&self.name),
            Field::Command => Some(&self.command),
            Field::Args => Some(&self.args),
            Field::Languages => Some(&self.languages),
            Field::Markers => Some(&self.markers),
            Field::Init | Field::Settings => None,
        }
    }

    fn area(&self, field: Field) -> Option<&Entity<TextareaState>> {
        match field {
            Field::Init => Some(&self.init),
            Field::Settings => Some(&self.settings),
            _ => None,
        }
    }

    /// The server the fields show.
    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Focuses the list of servers.
    pub fn focus_list(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    /// Focuses the field, to type into it.
    pub fn focus(&self, field: Field, window: &mut Window, cx: &mut App) {
        match (self.input(field), self.area(field)) {
            (Some(i), _) => i.update(cx, |s, cx| s.focus(window, cx)),
            (_, Some(a)) => a.update(cx, |s, cx| s.focus(window, cx)),
            _ => {}
        }
    }

    /// Follows a change of the draft not made here: a Reset shows the entry again (an entry that is gone empties
    /// the form), an Apply only makes what was written the baseline the fields are compared with.
    fn resync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let resets = self.draft.read(cx).resets();
        let reset = std::mem::replace(&mut self.resets, resets) != resets;
        if let Some(name) = self.selected.clone() {
            let saved = self.draft.read(cx).saved(&key_of(&name), PAGE);
            match self.entry(&name, cx) {
                None => self.empty(window, cx),
                Some(entry) if reset || entry != self.current => self.select_now(&name, window, cx),
                Some(entry) if saved != self.saved_seen => {
                    self.saved_seen = saved;
                    self.shown = self.texts(cx);
                    self.base = entry;
                }
                Some(_) => {}
            }
        }
        cx.notify();
    }

    /// Leaving the page with an invalid field: that field goes back to what was shown, the valid edits stay.
    fn leave(&mut self, cx: &mut App) {
        if let Some(name) = self.selected.clone() {
            for (field, _) in self.errors(cx) {
                let value = self.base.get(field.key()).cloned().unwrap_or(Json::Null);
                self.stage_field(&name, field.key(), value, cx);
            }
        }
        self.draft.update(cx, |d, cx| d.set_blocking(None, cx));
    }

    fn discard_edits(&self, name: &str, cx: &mut App) {
        let fields = self.draft.read(cx).pending_keys(&format!("{PREFIX}.{name}."), PAGE);
        self.draft.update(cx, |d, cx| {
            for field in fields {
                let key = field_key(name, &field);
                let saved = d.saved(&key, PAGE);
                d.set(&key, saved, PAGE, cx);
            }
        });
    }

    /// Makes Apply refuse while the selected server holds a field with an error.
    fn sync_blocking(&self, cx: &mut App) {
        let message = self
            .selected
            .as_ref()
            .and_then(|_| self.errors(cx).into_iter().next())
            .map(|(field, e)| format!("{}: {}: {e}", text("Language Servers"), text(field.label())));
        self.draft.update(cx, |d, cx| d.set_blocking(message, cx));
    }

    fn invalid(&self, cx: &App) -> bool {
        self.selected.is_some() && !self.errors(cx).is_empty()
    }

    pub fn text_of(&self, field: Field, cx: &App) -> String {
        match (self.input(field), self.area(field)) {
            (Some(i), _) => i.read(cx).value().to_string(),
            (_, Some(a)) => a.read(cx).value().to_string(),
            _ => String::new(),
        }
    }

    fn texts(&self, cx: &App) -> [String; 7] {
        FIELDS.map(|f| self.text_of(f, cx))
    }

    fn put(&self, field: Field, value: String, window: &mut Window, cx: &mut App) {
        match (self.input(field), self.area(field)) {
            (Some(i), _) => i.update(cx, |s, cx| s.set_value(value, window, cx)),
            (_, Some(a)) => a.update(cx, |s, cx| s.set_value(value, window, cx)),
            _ => {}
        }
    }

    /// Types `value` into `field`, as the user would.
    pub fn set_field(&mut self, field: Field, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.put(field, value.to_owned(), window, cx);
        self.stage_selected(cx);
        cx.notify();
    }

    /// The entry with the unapplied edits: a whole new entry, or the fields edited one by one.
    fn entry(&self, name: &str, cx: &App) -> Option<Map<String, Json>> {
        let d = self.draft.read(cx);
        let Json::Object(mut map) = d.get(&key_of(name), PAGE) else { return None };
        for field in d.pending_keys(&format!("{PREFIX}.{name}."), PAGE) {
            match d.get(&field_key(name, &field), PAGE) {
                Json::Null => map.remove(&field),
                value => map.insert(field, value),
            };
        }
        Some(map)
    }

    /// The names of the saved entries and of the unapplied ones.
    fn names(&self, cx: &App) -> BTreeSet<String> {
        let d = self.draft.read(cx);
        let mut names: BTreeSet<String> =
            d.saved(PREFIX, PAGE).as_object().map(|m| m.keys().cloned().collect()).unwrap_or_default();
        let pending = d.pending_keys(&format!("{PREFIX}."), PAGE);
        names.extend(pending.iter().filter_map(|k| k.split('.').next()).map(str::to_owned));
        names.retain(|n| !d.get(&key_of(n), PAGE).is_null());
        names
    }

    /// The servers defined in settings, with the unapplied edits.
    pub fn servers(&self, cx: &App) -> Vec<Server> {
        self.names(cx)
            .into_iter()
            .filter_map(|name| {
                let entry = self.entry(&name, cx)?;
                let languages: Vec<String> = field_texts(&entry, &name)[3].split(", ").map(str::to_owned).collect();
                if languages.iter().all(String::is_empty) {
                    return None;
                }
                Some(Server {
                    enabled: entry.get("enabled").and_then(Json::as_bool).unwrap_or(true),
                    command: entry.get("command").and_then(Json::as_str).unwrap_or_default().to_owned(),
                    languages,
                    name,
                })
            })
            .collect()
    }

    /// `Ok(None)`: the field is left out of the entry.
    fn parse(&self, field: Field, input: &str) -> Result<Option<Json>, String> {
        match field {
            Field::Name => Ok(None),
            Field::Command => match input.trim() {
                "" => Err(blank()),
                command => Ok(Some(Json::from(command))),
            },
            Field::Args => {
                if unclosed_quote(input) {
                    return Err(text("Unclosed quote").to_string());
                }
                let args = split_args(input);
                Ok((!args.is_empty()).then(|| Json::from(args)))
            }
            Field::Languages => {
                let ids = list(input);
                if ids.is_empty() {
                    return Err(blank());
                }
                if let Some(id) = ids.iter().find(|id| !self.known.languages.contains(*id)) {
                    return Err(message("Unknown language `{id}`", "id", id));
                }
                Ok(Some(Json::from(ids)))
            }
            Field::Markers => Ok(Some(Json::from(list(input)))),
            Field::Init | Field::Settings => parse_object(input),
        }
    }

    fn name_check(&self, name: &str, cx: &App) -> Result<(), String> {
        let name = name.trim();
        if name.is_empty() {
            return Err(blank());
        }
        if let Some(e) = name_error(name) {
            return Err(e);
        }
        if self.known.reserved.contains(name) || self.names(cx).contains(name) {
            return Err(message("`{name}` already exists", "name", name));
        }
        Ok(())
    }

    /// The error of every field for the texts it holds now.
    pub fn errors(&self, cx: &App) -> Vec<(Field, String)> {
        let texts = self.texts(cx);
        FIELDS
            .into_iter()
            .zip(texts)
            .enumerate()
            .filter_map(|(i, (field, text))| {
                if self.selected.is_some() && text == self.shown[i] {
                    return None;
                }
                let result = match field {
                    Field::Name if self.selected.is_some() => return None,
                    Field::Name => self.name_check(&text, cx),
                    _ => self.parse(field, &text).map(drop),
                };
                result.err().map(|e| (field, e))
            })
            .collect()
    }

    /// The message to show under `field`: a blank new form says nothing.
    pub fn error(&self, field: Field, cx: &App) -> Option<String> {
        let shown = self.selected.is_some() || !self.text_of(field, cx).trim().is_empty();
        self.errors(cx).into_iter().find(|(f, e)| *f == field && shown && !e.is_empty()).map(|(_, e)| e)
    }

    /// Whether the fields hold a new server that Add accepts.
    pub fn can_add(&self, cx: &App) -> bool {
        self.selected.is_none() && self.errors(cx).is_empty()
    }

    /// Stages the fields changed since the server was shown, one draft key each (the valid ones), and puts the
    /// unchanged ones back to what was shown.
    fn stage_selected(&mut self, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else { return };
        if self.entry(&name, cx).is_none() {
            return;
        }
        let texts = self.texts(cx);
        for (i, field) in FIELDS.into_iter().enumerate().skip(1) {
            let key = field.key();
            let want = if texts[i] == self.shown[i] {
                Some(self.base.get(key).cloned().unwrap_or(Json::Null))
            } else {
                self.parse(field, &texts[i]).ok().map(|v| v.unwrap_or(Json::Null))
            };
            if let Some(value) = want {
                self.stage_field(&name, key, value, cx);
            }
        }
        self.current = self.entry(&name, cx).unwrap_or_default();
        self.sync_blocking(cx);
    }

    /// Edits one field of `name` (`Null` removes it): a server not saved yet is staged whole, a saved one by key,
    /// so what the file holds besides the field stays as it is.
    fn stage_field(&self, name: &str, field: &str, value: Json, cx: &mut App) {
        let d = self.draft.read(cx);
        let unsaved = d.saved(&key_of(name), PAGE).is_null() || d.is_modified(&key_of(name), PAGE);
        if unsaved {
            let Some(mut entry) = self.entry(name, cx) else { return };
            match value {
                Json::Null => entry.remove(field),
                v => entry.insert(field.to_owned(), v),
            };
            self.stage(name, Json::Object(entry), cx);
        } else {
            self.draft.update(cx, |d, cx| d.set(&field_key(name, field), value, PAGE, cx));
        }
    }

    fn stage(&self, name: &str, value: Json, cx: &mut App) {
        self.draft.update(cx, |d, cx| d.set(&key_of(name), value, PAGE, cx));
    }

    /// Shows the server `name` in the fields, for editing; not while the server shown has an error to fix.
    pub fn select(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.invalid(cx) && self.selected.as_deref() != Some(name) {
            return;
        }
        self.select_now(name, window, cx);
    }

    fn select_now(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.entry(name, cx) else { return };
        self.selected = Some(name.to_owned());
        for (field, value) in FIELDS.into_iter().zip(field_texts(&entry, name)) {
            self.put(field, value, window, cx);
        }
        self.shown = self.texts(cx);
        self.saved_seen = self.draft.read(cx).saved(&key_of(name), PAGE);
        self.current = entry.clone();
        self.base = entry;
        self.sync_blocking(cx);
        cx.notify();
    }

    /// Empties the fields for a new server; not while the server shown has an error to fix.
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.invalid(cx) {
            self.empty(window, cx);
        }
    }

    fn empty(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = None;
        self.base = Map::new();
        self.current = Map::new();
        for field in FIELDS {
            self.put(field, String::new(), window, cx);
        }
        self.shown = self.texts(cx);
        self.sync_blocking(cx);
        cx.notify();
    }

    /// Adds the server the fields describe, and selects it.
    pub fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_add(cx) {
            return;
        }
        let texts = self.texts(cx);
        let name = texts[0].trim().to_owned();
        let mut entry = Map::new();
        entry.insert("enabled".to_owned(), Json::Bool(true));
        for (i, field) in FIELDS.into_iter().enumerate().skip(1) {
            match self.parse(field, &texts[i]) {
                Ok(Some(Json::Array(a))) if a.is_empty() => {}
                Ok(Some(v)) => {
                    entry.insert(field.key().to_owned(), v);
                }
                _ => {}
            }
        }
        self.stage(&name, Json::Object(entry), cx);
        self.select_now(&name, window, cx);
    }

    pub fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.selected.clone() else { return };
        self.discard_edits(&name, cx);
        self.stage(&name, Json::Null, cx);
        self.empty(window, cx);
    }

    pub fn set_enabled(&mut self, name: &str, enabled: bool, cx: &mut Context<Self>) {
        if self.entry(name, cx).is_none() {
            return;
        }
        self.stage_field(name, "enabled", Json::Bool(enabled), cx);
        if self.selected.as_deref() == Some(name) {
            self.current = self.entry(name, cx).unwrap_or_default();
        }
    }

    fn labelled(&self, field: Field, body: impl IntoElement, cx: &App) -> Div {
        let p = *crate::theme::palette(cx);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(text(field.label())))
            .child(body)
            .children(self.error(field, cx).map(|e| div().text_size(metrics::fs_small()).text_color(p.danger).child(e)))
    }
}

impl Render for ServersView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *crate::theme::palette(cx);
        let (border, muted, selected_bg, hover) = (p.border, p.fg_muted, p.selected, p.hover);
        let mut list = div()
            .id("language-servers-list")
            .flex()
            .flex_col()
            .w_full()
            .max_h(px(200.))
            .overflow_y_scroll()
            .border_1()
            .border_color(border)
            .rounded(px(6.))
            .track_focus(&self.focus)
            .focus(|s| s.border_color(p.accent))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let servers = this.servers(cx);
                let at = servers.iter().position(|s| Some(s.name.as_str()) == this.selected.as_deref());
                let target = match (e.keystroke.key.as_str(), at) {
                    ("down", None) => servers.first(),
                    ("down", Some(i)) => servers.get(i + 1),
                    ("up", Some(i)) if i > 0 => servers.get(i - 1),
                    ("space", Some(i)) if this.focus.is_focused(window) => {
                        let server = &servers[i];
                        this.set_enabled(&server.name, !server.enabled, cx);
                        cx.stop_propagation();
                        return;
                    }
                    _ => return,
                };
                if let Some(server) = target {
                    this.select(&server.name, window, cx);
                }
                cx.stop_propagation();
            }));
        let servers = self.servers(cx);
        if servers.is_empty() {
            list = list.child(div().px_2().py_1().text_color(muted).child(text("No custom language servers")));
        }
        for (i, server) in servers.into_iter().enumerate() {
            let chosen = self.selected.as_deref() == Some(server.name.as_str());
            let (toggle, picked) = (server.name.clone(), server.name.clone());
            list = list.child(
                div()
                    .id(("language-server", i))
                    .debug_selector(move || format!("language-server-{i}"))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_0p5()
                    .when(chosen, |d| d.bg(selected_bg))
                    .when(!chosen, |d| d.hover(|d| d.bg(hover)))
                    .child(div().debug_selector(move || format!("language-server-on-{i}")).child(
                        Checkbox::new(("language-server-on", i)).checked(server.enabled).on_click(cx.listener(
                            move |this, on: &bool, _, cx| {
                                this.set_enabled(&toggle, *on, cx);
                                cx.stop_propagation();
                            },
                        )),
                    ))
                    .child(div().flex_none().font_weight(FontWeight::SEMIBOLD).child(server.name.clone()))
                    .child(div().flex_none().text_color(muted).child(server.languages.join(", ")))
                    .child(div().flex_1().min_w_0().truncate().text_color(muted).child(server.command.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| this.select(&picked, window, cx))),
            );
        }
        let selected = self.selected.clone();
        let can_add = self.can_add(cx);
        let fields = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.labelled(Field::Name, Input::new(&self.name).small().disabled(selected.is_some()), cx))
            .child(self.labelled(Field::Command, Input::new(&self.command).small(), cx))
            .child(self.labelled(Field::Args, Input::new(&self.args).small(), cx))
            .child(self.labelled(Field::Languages, Input::new(&self.languages).small(), cx))
            .child(self.labelled(Field::Markers, Input::new(&self.markers).small(), cx))
            .child(self.labelled(Field::Init, Textarea::new(&self.init), cx))
            .child(self.labelled(Field::Settings, Textarea::new(&self.settings), cx));
        let buttons = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                Button::new("language-server-add")
                    .label(text("Add"))
                    .small()
                    .primary()
                    .disabled(!can_add)
                    .on_click(cx.listener(|this, _, window, cx| this.add(window, cx))),
            )
            .when(can_add, |b| {
                b.child(div().text_size(metrics::fs_small()).text_color(muted).child(text("Not added yet")))
            })
            .child(
                Button::new("language-server-remove")
                    .label(text("Remove"))
                    .small()
                    .disabled(selected.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
            )
            .child(
                Button::new("language-server-new")
                    .label(text("New"))
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| this.clear(window, cx))),
            );
        div().flex().flex_col().gap_2().w_full().child(list).child(fields).child(buttons)
    }
}
