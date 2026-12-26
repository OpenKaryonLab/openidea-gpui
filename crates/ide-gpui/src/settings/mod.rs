//! The Settings window (web: `features/settings/window/SettingsWindow.tsx`): a page tree with search,
//! Global / This project scope, Apply / OK / Cancel and Reset, over the same `settings.toml` layers
//! the web version writes (`ide_host::ops::project::settings_set`).
//!
//! Pages come from a registry any feature adds to: build a [`PageSpec`] and call [`register`] from
//! the feature's init (see `pages/` for the built-in ones). Edits stay in the dialog's [`Draft`]
//! until Apply; Apply writes each changed key, then raises `SettingsChanged` so everything that
//! follows a hand edit of `settings.toml` follows the dialog too, and runs the [`on_applied`] hooks.

mod dialog;
pub mod keymap;
pub mod pages;
pub mod rows;
pub mod spec;

pub use dialog::{SettingsView, current as dialog_view};
pub use spec::{Opt, PageScope, PageSpec, Section, groups};

use crate::backend::Backend;
use gpui_kit::{App, Context, Entity, Global, Task, Window, actions};
use ide_core::IdeEvent;
use ide_workspace::SettingsScope;
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::rc::Rc;

actions!(settings, [OpenSettings]);

type Applied = Rc<dyn Fn(&[String], &mut Window, &mut App)>;

/// The registered pages and the hooks run after Apply.
#[derive(Default)]
pub struct Registry {
    pages: Vec<PageSpec>,
    applied: Vec<Applied>,
}

impl Global for Registry {}

/// Adds a page to the Settings window, replacing a page with the same id.
pub fn register(cx: &mut App, page: PageSpec) {
    let registry = cx.default_global::<Registry>();
    registry.pages.retain(|p| p.id != page.id);
    registry.pages.push(page);
}

/// Runs `hook` with the keys written after every Apply (also when some of them failed).
/// Values that a hand edit of `settings.toml` should change as well belong in a `SettingsChanged`
/// handler instead, which Apply raises too.
pub fn on_applied(cx: &mut App, hook: impl Fn(&[String], &mut Window, &mut App) + 'static) {
    cx.default_global::<Registry>().applied.push(Rc::new(hook));
}

/// The registered pages in sidebar order: by group ([`spec::group_rank`]), then `order`, then title.
pub fn pages(cx: &mut App) -> Vec<PageSpec> {
    pages::ensure_builtins(cx);
    let mut pages = cx.default_global::<Registry>().pages.clone();
    pages.extend(crate::plugins::settings::pages(cx));
    // Its choices follow the plugins, unlike the built-in pages, which are made once.
    if let Some(section) = pages.iter_mut().find(|p| p.id == "vcs.confirmation").and_then(|p| p.sections.first_mut()) {
        section.options.push(crate::plugins::merge::setting(cx));
    }
    pages.sort_by(|a, b| {
        (spec::group_rank(&a.group), a.order, &a.title).cmp(&(spec::group_rank(&b.group), b.order, &b.title))
    });
    pages
}

const BACKGROUND: &str = "appearance.backgroundImage";

/// `editor.fontSize` → `/editor/fontSize`.
pub fn pointer(key: &str) -> String {
    ide_workspace::settings::key_segments(key).into_iter().fold(String::new(), |mut p, seg| {
        p.push('/');
        p.push_str(&seg.replace('~', "~0").replace('/', "~1"));
        p
    })
}

fn index(scope: SettingsScope) -> usize {
    match scope {
        SettingsScope::Global => 0,
        SettingsScope::Project => 1,
    }
}

/// The values the dialog shows: what the files hold, and the edits not applied yet.
pub struct Draft {
    backend: Backend,
    /// The scope pages with a scope switch edit.
    scope: SettingsScope,
    has_project: bool,
    /// The user layer over the defaults, and the project's effective settings.
    saved: [Json; 2],
    /// What the project file alone holds (over the defaults).
    project_layer: Json,
    defaults: Json,
    pending: [BTreeMap<String, Json>; 2],
    /// Whole files of the config directory a page edits (Live Templates): name → new text.
    files: BTreeMap<String, String>,
    error: Option<String>,
    /// Why Apply and OK do nothing while a page holds input it cannot stage.
    blocking: Option<String>,
    /// This project only: the background image of the project's own file is edited, not the user's.
    background_here: bool,
    /// Counts Resets, for a page that keeps its own copy of what it edits.
    resets: u64,
    applying: bool,
}

impl Draft {
    pub fn new(backend: Backend) -> Self {
        let defaults = serde_json::to_value(ide_core::settings::Settings::default()).unwrap_or_default();
        let mut draft = Self {
            backend,
            scope: SettingsScope::Global,
            has_project: false,
            saved: [Json::Null, Json::Null],
            project_layer: Json::Null,
            defaults,
            pending: Default::default(),
            files: BTreeMap::new(),
            error: None,
            blocking: None,
            background_here: false,
            resets: 0,
            applying: false,
        };
        draft.reload();
        draft
    }

    /// Re-reads both layers from the host.
    pub fn reload(&mut self) {
        let host = &self.backend.host;
        let global = host.global_settings.layer(SettingsScope::Global);
        let project = host.project(&self.backend.window).ok();
        self.has_project = project.as_ref().is_some_and(|p| p.settings.file(SettingsScope::Project).is_some());
        self.project_layer = project
            .as_ref()
            .map(|p| serde_json::to_value(p.settings.layer(SettingsScope::Project)).unwrap_or_default())
            .unwrap_or_default();
        self.background_here = self.background_edit().unwrap_or_else(|| self.background_saved());
        let effective = project.map_or_else(|| host.global_settings.own(), |p| p.settings.own());
        self.saved =
            [serde_json::to_value(global).unwrap_or_default(), serde_json::to_value(effective).unwrap_or_default()];
        if !self.has_project {
            self.scope = SettingsScope::Global;
        }
    }

    /// Whether the project's own file has a background image, also one equal to the user's.
    fn background_saved(&self) -> bool {
        let project = self.backend.host.project(&self.backend.window);
        project.is_ok_and(|p| p.settings.project_has(BACKGROUND).unwrap_or(false))
    }

    /// The unapplied answer to This project only.
    fn background_edit(&self) -> Option<bool> {
        self.pending[1].get(BACKGROUND).map(|v| !v.is_null())
    }

    pub fn background_here(&self) -> bool {
        self.background_here
    }

    /// Gives the project a background image of its own, first the one the page shows, or takes it away.
    pub fn set_background_here(&mut self, here: bool, cx: &mut Context<Self>) {
        if here == self.background_here || !self.has_project {
            return;
        }
        let shown = ["path", "opacity", "fill", "anchor"]
            .map(|field| (field.to_owned(), self.get(&format!("{BACKGROUND}.{field}"), PageScope::Global)));
        let pending = &mut self.pending[1];
        pending.retain(|key, _| !key.starts_with(BACKGROUND));
        self.background_here = here;
        match (here, self.background_saved()) {
            (true, false) => {
                drop(self.pending[1].insert(BACKGROUND.to_owned(), Json::Object(shown.into_iter().collect())))
            }
            (false, true) => drop(self.pending[1].insert(BACKGROUND.to_owned(), Json::Null)),
            _ => {}
        }
        self.error = None;
        cx.notify();
    }

    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    pub fn scope(&self) -> SettingsScope {
        self.scope
    }

    pub fn has_project(&self) -> bool {
        self.has_project
    }

    pub fn set_scope(&mut self, scope: SettingsScope, cx: &mut Context<Self>) {
        if scope == SettingsScope::Project && !self.has_project {
            return;
        }
        self.scope = scope;
        cx.notify();
    }

    fn scope_of(&self, key: &str, page: PageScope) -> SettingsScope {
        let page = match key {
            // The host's JDK registry is global. Only the default JDK selection is per project.
            "languages.java.addedJdks" => PageScope::Global,
            // The project chooses an interpreter. Its path list belongs to that interpreter across projects.
            "spelling.ideWords" | "languages.python.interpreterPaths" | "languages.python.hiddenInterpreters" => {
                PageScope::Global
            }
            _ if self.background_here && key.starts_with(BACKGROUND) => PageScope::Project,
            "spelling.projectWords" | "inspections.profile" => PageScope::Project,
            _ => page,
        };
        match page {
            PageScope::Global => SettingsScope::Global,
            PageScope::Chosen => self.scope,
            PageScope::Project if self.has_project => SettingsScope::Project,
            PageScope::Project => SettingsScope::Global,
        }
    }

    /// The value of `key` as the files hold it in the page's scope (defaults where they say nothing).
    pub fn saved(&self, key: &str, page: PageScope) -> Json {
        let p = pointer(key);
        self.saved[index(self.scope_of(key, page))]
            .pointer(&p)
            .or_else(|| self.defaults.pointer(&p))
            .cloned()
            .unwrap_or(Json::Null)
    }

    /// The value the dialog shows for `key`: an unapplied edit, else the saved value.
    pub fn get(&self, key: &str, page: PageScope) -> Json {
        let pending = &self.pending[index(self.scope_of(key, page))];
        let field = key.strip_prefix(BACKGROUND).and_then(|k| k.strip_prefix('.'));
        if let Some(value) = field.and_then(|f| pending.get(BACKGROUND)?.get(f)) {
            return value.clone();
        }
        match pending.get(key) {
            Some(v) => v.clone(),
            None => self.saved(key, page),
        }
    }

    /// The built-in default of `key`.
    pub fn default_value(&self, key: &str) -> Json {
        self.defaults.pointer(&pointer(key)).cloned().unwrap_or(Json::Null)
    }

    /// Edits `key`; setting it back to its saved value drops the edit.
    pub fn set(&mut self, key: &str, value: Json, page: PageScope, cx: &mut Context<Self>) {
        let saved = self.saved(key, page);
        let pending = &mut self.pending[index(self.scope_of(key, page))];
        let field = key.strip_prefix(BACKGROUND).and_then(|k| k.strip_prefix('.'));
        if let Some((field, Json::Object(whole))) = field.zip(pending.get_mut(BACKGROUND)) {
            // The project's new image is written as a whole.
            whole.insert(field.to_owned(), value);
        } else if value == saved {
            pending.remove(key);
        } else {
            pending.insert(key.to_owned(), value);
        }
        self.error = None;
        cx.notify();
    }

    /// Whether anything waits for Apply.
    pub fn modified(&self) -> bool {
        self.pending.iter().any(|p| !p.is_empty()) || !self.files.is_empty()
    }

    /// The text of the config directory's file `name`: an unapplied edit, else what the disk holds.
    pub fn file(&self, name: &str) -> Option<String> {
        self.files.get(name).cloned().or_else(|| std::fs::read_to_string(self.backend.dirs.config.join(name)).ok())
    }

    /// Edits the config directory's file `name`; Apply writes it, Reset and Cancel drop it.
    pub fn set_file(&mut self, name: &str, text: String, cx: &mut Context<Self>) {
        let saved = std::fs::read_to_string(self.backend.dirs.config.join(name)).ok();
        if saved.as_deref() == Some(text.as_str()) {
            self.files.remove(name);
        } else {
            self.files.insert(name.to_owned(), text);
        }
        self.error = None;
        cx.notify();
    }

    /// Whether `key` has an unapplied edit in the page's scope.
    pub fn is_modified(&self, key: &str, page: PageScope) -> bool {
        self.pending[index(self.scope_of(key, page))].contains_key(key)
    }

    /// The keys with an unapplied edit that start with `prefix`, without it, in the page's scope.
    pub fn pending_keys(&self, prefix: &str, page: PageScope) -> Vec<String> {
        let pending = &self.pending[index(self.scope_of(prefix, page))];
        pending.keys().filter_map(|k| k.strip_prefix(prefix).map(str::to_owned)).collect()
    }

    /// The unapplied edits: scope, key, value.
    pub fn changes(&self) -> Vec<(SettingsScope, String, Json)> {
        let mut changes: Vec<_> = [SettingsScope::Global, SettingsScope::Project]
            .into_iter()
            .flat_map(|scope| {
                self.pending[index(scope)].iter().map(move |(k, v)| (scope, k.clone(), self.stored(scope, k, v)))
            })
            .collect();
        // A new proxy host, port or login forgets the saved password: a password typed with them goes last.
        changes.sort_by_key(|(_, key, _)| key == "proxy.password");
        changes
    }

    /// A project map starts from the effective one: it keeps the entries the project file already holds
    /// and those that differ from the user's, not the ones only inherited.
    fn stored(&self, scope: SettingsScope, key: &str, value: &Json) -> Json {
        if key == BACKGROUND {
            return value.clone();
        }
        let p = pointer(key);
        let (Json::Object(map), SettingsScope::Project, Some(Json::Object(global))) =
            (value, scope, self.saved[0].pointer(&p))
        else {
            return value.clone();
        };
        let own = self.project_layer.pointer(&p).and_then(Json::as_object);
        let kept = |k: &String, v: &Json| global.get(k) != Some(v) || own.is_some_and(|o| o.contains_key(k));
        Json::Object(map.iter().filter(|(k, v)| kept(k, v)).map(|(k, v)| (k.clone(), v.clone())).collect())
    }

    /// What Apply writes for `value` of `key`: a keymap edit goes onto the keymaps stored now, not the ones this
    /// window read when it opened, so the shortcuts another window applied meanwhile stay.
    fn rebased(&self, scope: SettingsScope, key: &str, value: &Json) -> Json {
        if scope != SettingsScope::Global || !keymap::REBASED_KEYS.contains(&key) {
            return value.clone();
        }
        let stored = serde_json::to_value(self.backend.host.global_settings.layer(SettingsScope::Global))
            .ok()
            .and_then(|v| v.pointer(&pointer(key)).cloned())
            .unwrap_or(Json::Null);
        keymap::rebase(key, &self.saved(key, PageScope::Global), value, &stored)
    }

    /// Reset: drops every unapplied edit.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.pending = Default::default();
        self.files.clear();
        self.error = None;
        self.blocking = None;
        self.background_here = self.background_saved();
        self.resets += 1;
        cx.notify();
    }

    pub fn resets(&self) -> u64 {
        self.resets
    }

    /// A page that holds invalid input sets the message Apply answers with (and does nothing); `None` clears it.
    pub fn set_blocking(&mut self, message: Option<String>, cx: &mut Context<Self>) {
        if self.blocking != message {
            self.blocking = message;
            cx.notify();
        }
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn applying(&self) -> bool {
        self.applying
    }

    /// Writes the edits; resolves to whether all of them were stored. The edits that were stored
    /// leave the draft (unless they were edited again meanwhile), a failed one stays with the error shown.
    pub fn apply(draft: &Entity<Self>, window: &mut Window, cx: &mut App) -> Task<bool> {
        if let Some(message) = draft.read(cx).blocking.clone() {
            draft.update(cx, |d, cx| {
                d.error = Some(message);
                cx.notify();
            });
            return Task::ready(false);
        }
        let changes = draft.read(cx).changes();
        let files: Vec<(String, String)> = draft.read(cx).files.clone().into_iter().collect();
        if changes.is_empty() && files.is_empty() {
            return Task::ready(true);
        }
        draft.update(cx, |d, cx| {
            d.applying = true;
            cx.notify();
        });
        let backend = draft.read(cx).backend.clone();
        let writes: Vec<_> = {
            let d = draft.read(cx);
            changes.iter().map(|(scope, key, value)| (*scope, key.clone(), d.rebased(*scope, key, value))).collect()
        };
        // An edit of one field of a language server whose entry is gone from the user settings would recreate
        // half of it: it is dropped instead.
        let stored =
            serde_json::to_value(backend.host.global_settings.layer(SettingsScope::Global)).unwrap_or_default();
        let gone: BTreeMap<String, String> = changes
            .iter()
            .filter(|(scope, _, _)| *scope == SettingsScope::Global)
            .filter_map(|(_, key, _)| {
                let name = key.strip_prefix("languageServers.")?.split_once('.')?.0;
                let exists = stored.pointer(&pointer(&format!("languageServers.{name}"))).is_some_and(|v| !v.is_null());
                (!exists).then(|| (key.clone(), crate::locale::message("`{name}` no longer exists", "name", name)))
            })
            .collect();
        let missing = gone.clone();
        let (file_writes, config) = (files.clone(), backend.dirs.config.clone());
        let task = backend.call(cx, move |host, w| async move {
            let mut results = Vec::new();
            for (scope, key, value) in writes {
                if let Some(message) = missing.get(&key) {
                    results.push(Err(message.clone()));
                    continue;
                }
                let result = ide_host::ops::project::settings_set(&host, &w, scope, key.clone(), value.to_string());
                results.push(result.map(drop).map_err(|e| format!("{key}: {}", e.message)));
            }
            let mut file_results = Vec::new();
            for (name, text) in file_writes {
                let result = write_config_file(&config, &name, &text).map_err(|e| format!("{name}: {e}"));
                file_results.push(result);
            }
            Ok((results, file_results))
        });
        let draft = draft.clone();
        window.spawn(cx, async move |cx| {
            let (results, file_results) = task.await.unwrap_or_else(|e| (vec![Err(e.message)], Vec::new()));
            cx.update(|window, cx| {
                let mut written = Vec::new();
                let mut error = None;
                // A result the host never sent (the call failed as a whole) is a failure, not a write.
                let lost = || Err("not written".to_owned());
                draft.update(cx, |d, cx| {
                    for (i, (scope, key, value)) in changes.iter().enumerate() {
                        match results.get(i).cloned().unwrap_or_else(lost) {
                            Ok(()) => {
                                // An edit made while Apply ran stays for the next Apply.
                                let pending = &mut d.pending[index(*scope)];
                                if pending.get(key).is_some_and(|now| written_as(now, value)) {
                                    pending.remove(key);
                                }
                                written.push(key.clone());
                            }
                            Err(e) => {
                                if gone.contains_key(key) {
                                    d.pending[index(*scope)].remove(key);
                                }
                                error.get_or_insert(e);
                            }
                        }
                    }
                    for (i, (name, text)) in files.iter().enumerate() {
                        match file_results.get(i).cloned().unwrap_or_else(lost) {
                            Ok(()) => {
                                written.push(name.clone());
                                if d.files.get(name) == Some(text) {
                                    d.files.remove(name);
                                }
                            }
                            Err(e) => {
                                error.get_or_insert(e);
                            }
                        }
                    }
                    d.applying = false;
                    d.error = error.clone();
                    d.reload();
                    cx.notify();
                });
                if written.iter().any(|k| k.starts_with("debugger.builtInServer")) {
                    crate::filelinks::apply(cx);
                }
                if !written.is_empty() {
                    draft.read(cx).backend.emit(IdeEvent::SettingsChanged { key: "settings.toml".into() });
                    let hooks = cx.default_global::<Registry>().applied.clone();
                    for hook in hooks {
                        hook(&written, window, cx);
                    }
                }
                error.is_none()
            })
            .unwrap_or(false)
        })
    }
}

/// Whether the pending value `now` is the edit that was written as `stored` (a project map is stored
/// without the entries it only inherits, so it compares as a subset).
fn written_as(now: &Json, stored: &Json) -> bool {
    match (now, stored) {
        (Json::Object(now), Json::Object(stored)) => stored.iter().all(|(k, v)| now.get(k) == Some(v)),
        _ => now == stored,
    }
}

/// Writes `text` to the config directory's file `name` through a temporary file, so a reader never
/// sees half of it.
fn write_config_file(config: &std::path::Path, name: &str, text: &str) -> std::io::Result<()> {
    if name.contains(['/', '\\']) || name.starts_with('.') {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a file of the config directory"));
    }
    std::fs::create_dir_all(config)?;
    let tmp = config.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, config.join(name))
}

/// Opens the Settings dialog over the workspace, at the page `page` (its id) if given.
pub fn open(backend: Backend, page: Option<&str>, window: &mut Window, cx: &mut App) {
    dialog::open(backend, page, window, cx);
}
