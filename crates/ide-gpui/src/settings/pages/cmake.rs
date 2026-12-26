//! Build, Execution, Deployment › CMake and › Toolchains (web: `pages/cmake.tsx`, `pages/toolchains.tsx`,
//! `platform/cmakeSettings.ts`), laid out as CLion's: a list of profiles (toolchains) with Add, Remove, Copy
//! and Move, and the fields of the selected one. Values are edited as the JSON the web app writes, so the
//! fields a page does not show are kept. After Apply the run list reloads and the CMake projects configure
//! again (`Run::cmake_settings_changed`).

use crate::locale::{message, text as tr};
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops::build::{ToolCheck, ToolchainCheck};
use ide_run::cmake_cache::CacheEntry;
use serde_json::{Value as Json, json};
use std::collections::HashMap;
use std::time::Duration;

pub const PROFILES: &str = "cmake.profiles";
const IGNORE_PRESETS: &str = "cmake.ignorePresets";
const ENABLED_PRESETS: &str = "cmake.enabledPresets";
pub const TOOLCHAINS: &str = "toolchains";
/// CMake profiles belong to the project, as in CLion (the web page's default scope).
const SCOPE: PageScope = PageScope::Project;

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("build.toolchains", groups::BUILD, "Toolchains")
            .order(10)
            .keywords(&[
                "compiler",
                "c compiler",
                "c++ compiler",
                "make",
                "ninja",
                "gdb",
                "lldb",
                "debugger",
                "mingw",
                "docker",
            ])
            .section(Section::plain(vec![part("Toolchains", ToolchainsView::list)]))
            .section(Section::plain(vec![part("Toolchain settings", ToolchainsView::fields)])),
        PageSpec::new("build.cmake", groups::BUILD, "CMake")
            .order(20)
            .keywords(&[
                "profile",
                "generator",
                "ninja",
                "build type",
                "cmake options",
                "build directory",
                "build options",
                "enable profile",
                "toolchain",
                "presets",
                "cache variables",
                "environment",
            ])
            .section(Section::plain(vec![part("CMake profiles", ProfilesView::list)]))
            .section(Section::plain(vec![part("Profile settings", ProfilesView::fields)]))
            .section(Section::plain(vec![part("CMake presets", ProfilesView::presets)])),
    ]
}

/// A page's state, shared by the parts its sections show.
pub(super) trait PageView: Render + Sized + 'static {
    const KEY: &'static str;
    fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self;
}

pub(super) type PartRender<V> = fn(&mut V, &mut Window, &mut Context<V>) -> AnyElement;

/// One section of a page: renders a part of the page's shared view, and follows it.
struct Part<V: PageView> {
    view: Entity<V>,
    render: PartRender<V>,
    _sub: Subscription,
}

impl<V: PageView> Render for Part<V> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let render = self.render;
        self.view.update(cx, |v, cx| render(v, window, cx))
    }
}

pub(super) fn part<V: PageView>(label: &'static str, render: PartRender<V>) -> Opt {
    Opt::custom(label, &[], move |draft, _, window, cx| {
        let draft = draft.clone();
        let view = window.use_keyed_state(SharedString::from(V::KEY), cx, |window, cx| V::new(draft, window, cx));
        let key = SharedString::from(format!("{}-{label}", V::KEY));
        window
            .use_keyed_state(key, cx, |_, cx| Part { _sub: cx.observe(&view, |_, _, cx| cx.notify()), view, render })
            .into_any_element()
    })
}

/// The view of the page `V` the Settings window showed last (for tests).
pub fn current<V: 'static>(cx: &App) -> Option<Entity<V>> {
    cx.try_global::<Current>()?.0.iter().rev().find_map(|v| v.upgrade()?.downcast::<V>().ok())
}

#[derive(Default)]
struct Current(Vec<AnyWeakEntity>);

impl Global for Current {}

pub(super) fn remember<V: 'static>(cx: &mut Context<V>) {
    let me = cx.weak_entity().into();
    let list = &mut cx.default_global::<Current>().0;
    list.retain(|v| v.upgrade().is_some());
    list.push(me);
}

/// CLion's default build directory: `cmake-build-<build type>`, `cmake-build-default` without one.
pub fn default_build_dir(build_type: &str) -> String {
    format!("cmake-build-{}", if build_type.is_empty() { "default".into() } else { build_type.to_lowercase() })
}

/// `-DNAME=value` / `-DNAME:TYPE=value` among CMake options: the cache variable it sets.
pub fn cache_override(arg: &str) -> Option<(&str, &str)> {
    let rest = arg.strip_prefix("-D")?;
    let eq = rest.find('=')?;
    let name = rest[..eq].split(':').next().filter(|n| !n.is_empty())?;
    Some((name, &rest[eq + 1..]))
}

/// CMake options with `name` set to `value` (replacing an earlier `-D` of it), or without it (`None`).
pub fn with_cache_value(args: &[String], name: &str, kind: &str, value: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> =
        args.iter().filter(|a| cache_override(a).is_none_or(|(n, _)| n != name)).cloned().collect();
    if let Some(value) = value {
        let kind = if kind.is_empty() { String::new() } else { format!(":{kind}") };
        out.push(format!("-D{name}{kind}={value}"));
    }
    out
}

fn default_profile() -> Json {
    json!({
        "name": "Debug", "buildType": "Debug", "generator": "", "cmakeArgs": [], "buildDir": "",
        "buildArgs": [], "env": {}, "enabled": true, "toolchain": ""
    })
}

fn default_toolchain() -> Json {
    json!({
        "name": "Default", "kind": "system", "path": "", "cmake": "", "buildTool": "",
        "cCompiler": "", "cxxCompiler": "", "debugger": ""
    })
}

pub(super) fn text(v: &Json, key: &str) -> String {
    v.get(key).and_then(Json::as_str).unwrap_or_default().to_owned()
}

pub(super) fn args(v: &Json, key: &str) -> Vec<String> {
    v.get(key).and_then(Json::as_array).into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect()
}

fn names(list: &[Json]) -> Vec<String> {
    list.iter().map(|p| text(p, "name")).collect()
}

/// The saved profiles, or CLion's implicit Debug profile while none is saved (`false`).
pub fn saved_profiles(value: &Json) -> (Vec<Json>, bool) {
    match value.as_array() {
        Some(list) => (list.iter().filter(|p| p.is_object()).cloned().collect(), true),
        None => (vec![default_profile()], false),
    }
}

/// A copy of `profile` the user can edit: a saved profile named `<name>-copy`, `<name>-copy2`, ….
pub fn copy_of(profile: &Json, taken: &[String]) -> Json {
    let base = text(profile, "name");
    let mut name = format!("{base}-copy");
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("{base}-copy{n}");
        n += 1;
    }
    let mut copy = profile.clone();
    if let Some(o) = copy.as_object_mut() {
        o.remove("preset");
        o.insert("name".into(), name.into());
        o.insert("enabled".into(), true.into());
    }
    copy
}

/// `base`, else `base 2`, `base 3`, … whichever is not taken.
pub(super) fn free_name(base: &str, taken: &[String]) -> String {
    let mut name = base.to_owned();
    let mut n = 2;
    while taken.contains(&name) {
        name = format!("{base} {n}");
        n += 1;
    }
    name
}

fn join_env(v: &Json) -> String {
    let pairs = v.get("env").and_then(Json::as_object);
    let pairs = pairs.into_iter().flatten().map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or_default()));
    pairs.collect::<Vec<_>>().join("; ")
}

pub(super) fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    let p = theme::palette(cx);
    div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(text.into())
}

pub(super) fn row(label: &'static str, field: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().w(px(130.)).flex_none().child(tr(label)))
        .child(div().flex_1().min_w_0().child(field))
}

/// Add, Remove, Copy, Move Up and Move Down over a list.
pub(super) struct Toolbar {
    pub(super) remove: bool,
    pub(super) copy: bool,
    pub(super) up: bool,
    pub(super) down: bool,
}

pub(super) fn toolbar<V: 'static>(
    id: &'static str,
    can: Toolbar,
    cx: &mut Context<V>,
    act: fn(&mut V, Edit, &mut Window, &mut Context<V>),
) -> Div {
    let button = |name: &'static str, icon: IconName, tip: &'static str, on: bool, edit: Edit, cx: &mut Context<V>| {
        Button::new(SharedString::from(format!("{id}-{name}")))
            .icon(icon)
            .xsmall()
            .ghost()
            .tooltip(tr(tip))
            .disabled(!on)
            .on_click(cx.listener(move |this, _, window, cx| act(this, edit, window, cx)))
    };
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(button("add", IconName::Plus, "Add", true, Edit::Add, cx))
        .child(button("remove", IconName::Minus, "Remove", can.remove, Edit::Remove, cx))
        .child(button("copy", IconName::Copy, "Copy", can.copy, Edit::Copy, cx))
        .child(button("up", IconName::ArrowUp, "Move Up", can.up, Edit::Move(-1), cx))
        .child(button("down", IconName::ArrowDown, "Move Down", can.down, Edit::Move(1), cx))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edit {
    Add,
    Remove,
    Copy,
    Move(isize),
}

/// The rows of a list: the name, a badge, dimmed when disabled; the selected one highlighted.
pub(super) fn list_rows<V: 'static>(
    id: &'static str,
    rows: Vec<(String, Option<&'static str>, bool)>,
    selected: usize,
    empty: &'static str,
    cx: &mut Context<V>,
    select: fn(&mut V, usize, &mut Context<V>),
) -> Stateful<Div> {
    let p = *theme::palette(cx);
    let mut list =
        div().id(id).flex().flex_col().w_full().border_1().border_color(p.border).rounded(px(6.)).py_1().min_h(px(60.));
    if rows.is_empty() {
        list = list.child(div().px_2().child(note(tr(empty), cx)));
    }
    for (i, (name, badge, enabled)) in rows.into_iter().enumerate() {
        list = list.child(
            div()
                .id((id, i))
                .debug_selector(move || format!("{id}-{i}"))
                .h(metrics::row())
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .when(i == selected, |r| r.bg(p.selected))
                .when(!enabled, |r| r.text_color(p.fg_muted))
                .child(div().min_w_0().truncate().child(name))
                .when_some(badge, |r, b| {
                    r.child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(tr(b)))
                })
                .on_click(cx.listener(move |this, _, _, cx| select(this, i, cx))),
        );
    }
    list
}

pub(super) fn new_input(window: &mut Window, cx: &mut App) -> Entity<InputState> {
    cx.new(|cx| InputState::new(window, cx))
}

const PROFILE_FIELDS: [(&str, &str); 6] = [
    ("name", "Name"),
    ("buildType", "Build type"),
    ("generator", "Generator"),
    ("cmakeArgs", "CMake options"),
    ("buildDir", "Build directory"),
    ("buildArgs", "Build options"),
];

/// Settings › CMake: the saved profiles and the presets in one list, each enabled or not, presets
/// read-only until copied.
pub struct ProfilesView {
    draft: Entity<Draft>,
    selected: usize,
    presets: Vec<Json>,
    presets_error: Option<String>,
    inputs: Vec<Entity<InputState>>,
    env: Entity<InputState>,
    /// The profile the fields were filled from: they are filled again when another is selected or the draft
    /// changes under them (Reset), not while they are typed in.
    shown: Option<(usize, Json)>,
    /// `CMakeCache.txt` of the build directory asked for last: its entries once read.
    cache: Option<(String, Option<Vec<CacheEntry>>)>,
    cache_inputs: HashMap<String, (Entity<InputState>, Subscription)>,
    advanced: bool,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl PageView for ProfilesView {
    const KEY: &'static str = "settings-cmake-profiles";

    fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let inputs: Vec<_> = PROFILE_FIELDS.iter().map(|_| new_input(window, cx)).collect();
        let env = new_input(window, cx);
        env.update(cx, |i, cx| i.set_placeholder("NAME=value; NAME2=value", window, cx));
        let mut subs = vec![cx.observe(&draft, |_, _, cx| cx.notify())];
        for (i, input) in inputs.iter().enumerate() {
            subs.push(cx.subscribe_in(input, window, move |this, input, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    this.edit_field(PROFILE_FIELDS[i].0, &value, cx);
                }
            }));
        }
        subs.push(cx.subscribe_in(&env, window, |this, input, e: &InputEvent, _, cx| {
            if matches!(e, InputEvent::Change) {
                let value = crate::settings::dialog::split_pairs(&input.read(cx).value());
                this.update_profile(|p| p["env"] = value.clone(), cx);
            }
        }));
        let backend = draft.read(cx).backend().clone();
        let task = backend.call(cx, |host, w| async move { ide_host::ops::build::cmake_profiles(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let Ok(list) = task.await else { return };
            this.update(cx, |this, cx| {
                let presets = list.profiles.into_iter().filter(|p| p.preset.is_some());
                this.presets = presets.filter_map(|p| serde_json::to_value(p).ok()).collect();
                this.presets_error = list.presets_error;
                cx.notify();
            })
            .ok();
        })
        .detach();
        remember(cx);
        Self {
            draft,
            selected: 0,
            presets: Vec::new(),
            presets_error: None,
            inputs,
            env,
            shown: None,
            cache: None,
            cache_inputs: HashMap::new(),
            advanced: false,
            focus: cx.focus_handle(),
            _subs: subs,
        }
    }
}

impl ProfilesView {
    fn saved(&self, cx: &App) -> (Vec<Json>, bool) {
        saved_profiles(&self.draft.read(cx).get(PROFILES, SCOPE))
    }

    fn ignore_presets(&self, cx: &App) -> bool {
        self.draft.read(cx).get(IGNORE_PRESETS, SCOPE).as_bool().unwrap_or(false)
    }

    fn shown_presets(&self, cx: &App) -> &[Json] {
        if self.ignore_presets(cx) { &[] } else { &self.presets }
    }

    fn enabled_presets(&self, cx: &App) -> Vec<String> {
        args(&json!({ "v": self.draft.read(cx).get(ENABLED_PRESETS, SCOPE) }), "v")
    }

    /// Every profile listed: the saved ones, then the presets.
    pub fn names(&self, cx: &App) -> Vec<String> {
        let (saved, _) = self.saved(cx);
        names(&saved).into_iter().chain(names(self.shown_presets(cx))).collect()
    }

    fn index(&self, cx: &App) -> usize {
        self.selected.min(self.names(cx).len().saturating_sub(1))
    }

    /// The selected profile and whether it is a preset.
    fn current(&self, cx: &App) -> Option<(Json, bool)> {
        let (saved, _) = self.saved(cx);
        let i = self.index(cx);
        match saved.get(i) {
            Some(p) => Some((p.clone(), false)),
            None => self.shown_presets(cx).get(i - saved.len()).map(|p| (p.clone(), true)),
        }
    }

    fn write(&self, profiles: Vec<Json>, cx: &mut App) {
        self.draft.update(cx, |d, cx| d.set(PROFILES, Json::Array(profiles), SCOPE, cx));
    }

    fn update_profile(&mut self, f: impl FnOnce(&mut Json), cx: &mut Context<Self>) {
        let (mut saved, _) = self.saved(cx);
        let i = self.index(cx);
        let Some(profile) = saved.get_mut(i) else { return };
        let before = profile.clone();
        f(profile);
        if *profile == before {
            return;
        }
        self.shown = Some((i, profile.clone()));
        self.write(saved, cx);
    }

    fn edit_field(&mut self, key: &str, value: &str, cx: &mut Context<Self>) {
        let value = match key {
            "cmakeArgs" | "buildArgs" => {
                Json::Array(ide_run::import::split_args(value).into_iter().map(Json::String).collect())
            }
            _ => Json::String(value.to_owned()),
        };
        self.update_profile(|p| p[key] = value, cx);
    }

    pub fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        cx.notify();
    }

    pub fn act(&mut self, edit: Edit, _: &mut Window, cx: &mut Context<Self>) {
        let (mut saved, _) = self.saved(cx);
        let i = self.index(cx);
        let preset = i >= saved.len();
        match edit {
            Edit::Add => {
                let mut profile = default_profile();
                profile["name"] = format!("CMake profile {}", saved.len() + 1).into();
                saved.push(profile);
                self.selected = saved.len() - 1;
            }
            Edit::Remove if !preset && !saved.is_empty() => {
                saved.remove(i);
                self.selected = i.saturating_sub(1);
            }
            Edit::Copy => {
                let Some((current, _)) = self.current(cx) else { return };
                saved.push(copy_of(&current, &self.names(cx)));
                self.selected = saved.len() - 1;
            }
            Edit::Move(by) if !preset => {
                let to = i as isize + by;
                if to < 0 || to as usize >= saved.len() {
                    return;
                }
                saved.swap(i, to as usize);
                self.selected = to as usize;
            }
            _ => return,
        }
        self.write(saved, cx);
    }

    fn set_enabled(&mut self, on: bool, cx: &mut Context<Self>) {
        match self.current(cx) {
            Some((p, true)) => {
                let name = p.pointer("/preset/configure").and_then(Json::as_str).unwrap_or_default().to_owned();
                let mut list = self.enabled_presets(cx);
                list.retain(|n| *n != name);
                if on {
                    list.push(name);
                }
                self.draft.update(cx, |d, cx| d.set(ENABLED_PRESETS, json!(list), SCOPE, cx));
            }
            Some((_, false)) => self.update_profile(|p| p["enabled"] = on.into(), cx),
            None => {}
        }
    }

    /// Fills the fields from the selected profile when it is not the one they show, and reads the
    /// `CMakeCache.txt` of its build directory.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.index(cx);
        let Some((profile, _)) = self.current(cx) else { return };
        if self.shown.as_ref() != Some(&(index, profile.clone())) {
            for ((key, _), input) in PROFILE_FIELDS.iter().zip(&self.inputs) {
                let value = match *key {
                    "cmakeArgs" | "buildArgs" => crate::run::join_args(&args(&profile, key)),
                    _ => text(&profile, key),
                };
                if input.read(cx).value() != value.as_str() {
                    input.update(cx, |i, cx| i.set_value(value, window, cx));
                }
            }
            let placeholder = default_build_dir(&text(&profile, "buildType"));
            self.inputs[4].update(cx, |i, cx| i.set_placeholder(placeholder, window, cx));
            self.inputs[2].update(cx, |i, cx| i.set_placeholder(tr("Let CMake decide"), window, cx));
            self.inputs[1].update(cx, |i, cx| i.set_placeholder(tr("Default"), window, cx));
            let env = join_env(&profile);
            self.env.update(cx, |i, cx| i.set_value(env, window, cx));
            self.shown = Some((index, profile.clone()));
            self.cache_inputs.clear();
        }
        let dir = Some(text(&profile, "buildDir"))
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| default_build_dir(&text(&profile, "buildType")));
        if self.cache.as_ref().is_none_or(|(d, _)| *d != dir) {
            self.cache = Some((dir.clone(), None));
            self.cache_inputs.clear();
            let backend = self.draft.read(cx).backend().clone();
            let asked = dir.clone();
            let task = backend
                .call(cx, move |host, w| async move { ide_host::ops::build::cmake_cache(&host, &w, asked).await });
            cx.spawn(async move |this, cx| {
                let entries = task.await.unwrap_or_default();
                this.update(cx, |this, cx| {
                    if let Some((d, slot)) = this.cache.as_mut()
                        && *d == dir
                    {
                        *slot = Some(entries);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn set_cache(&mut self, name: &str, kind: &str, value: Option<&str>, cx: &mut Context<Self>) {
        self.update_profile(|p| p["cmakeArgs"] = json!(with_cache_value(&args(p, "cmakeArgs"), name, kind, value)), cx);
        // The CMake options field shows the new -D option.
        self.shown = None;
        cx.notify();
    }

    fn list(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (saved, is_saved) = self.saved(cx);
        let presets = self.shown_presets(cx).to_vec();
        let on = self.enabled_presets(cx);
        let index = self.index(cx);
        let preset = index >= saved.len();
        let mut rows: Vec<_> = saved
            .iter()
            .map(|p| (text(p, "name"), None, p.get("enabled").and_then(Json::as_bool).unwrap_or(true)))
            .collect();
        rows.extend(presets.iter().map(|p| {
            let name = p.pointer("/preset/configure").and_then(Json::as_str).unwrap_or_default();
            (text(p, "name"), Some("preset"), on.iter().any(|n| n == name))
        }));
        let total = rows.len();
        let can = Toolbar {
            remove: total > 0 && !preset,
            copy: total > 0,
            up: !preset && index > 0,
            down: !preset && index + 1 < saved.len(),
        };
        let list = list_rows("cmake-profile", rows, index, "No CMake profiles. Click + to add one.", cx, Self::select)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                let key = e.keystroke.key.as_str();
                if key == "d" && e.keystroke.modifiers.secondary(cx) {
                    this.act(Edit::Copy, window, cx);
                } else if key == "down" || key == "up" {
                    let at = this.index(cx) as isize + if key == "down" { 1 } else { -1 };
                    this.select(at.clamp(0, total.saturating_sub(1) as isize) as usize, cx);
                } else {
                    return;
                }
                cx.stop_propagation();
            }));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(toolbar("cmake-profiles", can, cx, Self::act))
            .child(list)
            .when(!is_saved, |d| {
                d.child(note(
                    tr("Not saved yet: until a profile is edited or added, the build directories already configured in \
                     the project (else build/) are used."),
                    cx,
                ))
            })
            .into_any_element()
    }

    fn fields(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.sync(window, cx);
        let Some((profile, read_only)) = self.current(cx) else {
            return note(tr("Select a profile."), cx).into_any_element();
        };
        let enabled = if read_only {
            let name = profile.pointer("/preset/configure").and_then(Json::as_str).unwrap_or_default();
            self.enabled_presets(cx).iter().any(|n| n == name)
        } else {
            profile.get("enabled").and_then(Json::as_bool).unwrap_or(true)
        };
        let mut col = div().flex().flex_col().gap_2().w_full().child(
            Checkbox::new("cmake-profile-enabled")
                .label(tr("Enable profile"))
                .checked(enabled)
                .on_click(cx.listener(|this, on: &bool, _, cx| this.set_enabled(*on, cx))),
        );
        if read_only {
            col = col.child(note(
                tr("From CMakePresets.json: read-only. Copy it (Ctrl+D) to edit a profile of your own."),
                cx,
            ));
        }
        for (i, (key, label)) in PROFILE_FIELDS.iter().enumerate() {
            if *key == "generator" {
                col = col.child(row("Toolchain", self.toolchain_picker(&profile, read_only, cx)));
            }
            let input = Input::new(&self.inputs[i]).small().disabled(read_only);
            col = col.child(row(label, div().debug_selector(move || format!("cmake-field-{key}")).child(input)));
        }
        col = col.child(self.cache_table(&profile, read_only, window, cx));
        col.child(row("Environment", Input::new(&self.env).small().disabled(read_only)))
            .child(note(
                tr("Quote arguments containing spaces. Build options go to cmake --build; use -- before native build \
                 tool options."),
                cx,
            ))
            .into_any_element()
    }

    fn toolchain_picker(&self, profile: &Json, read_only: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let toolchains = self.draft.read(cx).get(TOOLCHAINS, PageScope::Global);
        let mut choices = vec![(tr("Use Default").to_string(), String::new())];
        choices.extend(names(toolchains.as_array().map_or(&[][..], Vec::as_slice)).into_iter().map(|n| (n.clone(), n)));
        let current = text(profile, "toolchain");
        if !current.is_empty() && !choices.iter().any(|(_, v)| *v == current) {
            choices.push((message("{name} (not found)", "name", &current), current.clone()));
        }
        let shown = choices.iter().find(|(_, v)| *v == current).map(|(l, _)| l.clone()).unwrap_or_default();
        let view = cx.entity();
        Button::new("cmake-toolchain")
            .label(shown)
            .small()
            .outline()
            .disabled(read_only)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for (label, value) in choices.clone() {
                    let view = view.clone();
                    let checked = value == current;
                    menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| v.update_profile(|p| p["toolchain"] = value.clone().into(), cx));
                    }));
                }
                menu
            })
    }

    /// CLion's Cache variables: the build directory's `CMakeCache.txt`, edited through the profile's CMake options.
    fn cache_table(&mut self, profile: &Json, read_only: bool, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let mut col = div().flex().flex_col().gap_1().w_full().child(tr("Cache variables"));
        let Some((_, Some(entries))) = self.cache.clone() else { return col };
        let overrides: Vec<(String, String)> = args(profile, "cmakeArgs")
            .iter()
            .filter_map(|a| cache_override(a).map(|(n, v)| (n.to_owned(), v.to_owned())))
            .collect();
        let overridden = |name: &str| overrides.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.clone());
        if entries.is_empty() {
            col = col.child(note(tr("No CMakeCache.txt yet: the variables show once the profile is configured."), cx));
        } else {
            col = col.child(
                Checkbox::new("cmake-cache-advanced").label(tr("Show advanced")).checked(self.advanced).on_click(
                    cx.listener(|this, on: &bool, _, cx| {
                        this.advanced = *on;
                        cx.notify();
                    }),
                ),
            );
        }
        // Variables the options set that the cache does not hold yet are listed too.
        let mut rows: Vec<CacheEntry> =
            entries.iter().filter(|e| self.advanced || !e.advanced || overridden(&e.name).is_some()).cloned().collect();
        for (name, _) in &overrides {
            if !entries.iter().any(|e| e.name == *name) && !rows.iter().any(|e| e.name == *name) {
                rows.push(CacheEntry {
                    name: name.clone(),
                    kind: String::new(),
                    value: String::new(),
                    help: String::new(),
                    advanced: false,
                });
            }
        }
        if rows.is_empty() {
            return col;
        }
        let mut table = div().flex().flex_col().w_full().border_1().border_color(p.border).rounded(px(6.)).p_1();
        for entry in rows {
            let over = overridden(&entry.name);
            let value = over.clone().unwrap_or_else(|| entry.value.clone());
            let (name, kind) = (entry.name.clone(), entry.kind.clone());
            let field = if kind == "BOOL" {
                let on = matches!(value.to_uppercase().as_str(), "ON" | "TRUE" | "YES" | "Y" | "1");
                let (name, kind) = (name.clone(), kind.clone());
                Checkbox::new(SharedString::from(format!("cmake-cache-{name}")))
                    .checked(on)
                    .disabled(read_only)
                    .on_click(cx.listener(move |this, on: &bool, _, cx| {
                        this.set_cache(&name, &kind, Some(if *on { "ON" } else { "OFF" }), cx)
                    }))
                    .into_any_element()
            } else {
                let input = self.cache_input(&name, &kind, &value, window, cx);
                Input::new(&input).xsmall().disabled(read_only).into_any_element()
            };
            let revert = over.is_some() && !read_only;
            table = table.child(
                div()
                    .id(SharedString::from(format!("cmake-cache-row-{name}")))
                    .debug_selector({
                        let name = name.clone();
                        move || format!("cmake-cache-{name}")
                    })
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_1()
                    .when(!entry.help.is_empty(), |r| r.tooltip(theme::tooltip(entry.help.clone())))
                    .child(
                        div()
                            .w(px(220.))
                            .flex_none()
                            .truncate()
                            .when(over.is_some(), |d| d.font_weight(FontWeight::SEMIBOLD))
                            .child(name.clone()),
                    )
                    .child(div().flex_1().min_w_0().child(field))
                    .child(div().w(px(24.)).flex_none().when(revert, |d| {
                        let (name, kind) = (name.clone(), kind.clone());
                        d.child(
                            Button::new(SharedString::from(format!("cmake-cache-revert-{name}")))
                                .icon(IconName::Undo)
                                .xsmall()
                                .ghost()
                                .tooltip(tr("Revert"))
                                .on_click(cx.listener(move |this, _, _, cx| this.set_cache(&name, &kind, None, cx))),
                        )
                    })),
            );
        }
        col.child(table)
    }

    fn cache_input(
        &mut self,
        name: &str,
        kind: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some((input, _)) = self.cache_inputs.get(name) {
            return input.clone();
        }
        let input = new_input(window, cx);
        input.update(cx, |i, cx| i.set_value(value.to_owned(), window, cx));
        let (n, k) = (name.to_owned(), kind.to_owned());
        let sub = cx.subscribe_in(&input, window, move |this, input, e: &InputEvent, _, cx| {
            if matches!(e, InputEvent::Change) {
                let value = input.read(cx).value().to_string();
                this.update_profile(
                    |p| p["cmakeArgs"] = json!(with_cache_value(&args(p, "cmakeArgs"), &n, &k, Some(&value))),
                    cx,
                );
                this.shown = None;
            }
        });
        self.cache_inputs.insert(name.to_owned(), (input.clone(), sub));
        input
    }

    fn presets(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let ignore = self.ignore_presets(cx);
        let draft = self.draft.clone();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Checkbox::new("cmake-use-presets").label(tr("Use CMakePresets.json")).checked(!ignore).on_click(
                move |on: &bool, _, cx| draft.update(cx, |d, cx| d.set(IGNORE_PRESETS, (!on).into(), SCOPE, cx)),
            ))
            .when_some(self.presets_error.clone(), |d, e| d.child(note(e, cx).text_color(theme::palette(cx).danger)))
            .child(note(tr("Presets are listed with the profiles, disabled until enabled."), cx))
            .into_any_element()
    }

    /// For tests: what the field `key` (`name`, `buildType`, …, `env`) shows.
    pub fn field(&self, key: &str, cx: &App) -> String {
        let input = PROFILE_FIELDS.iter().position(|(k, _)| *k == key).map_or(&self.env, |i| &self.inputs[i]);
        input.read(cx).value().to_string()
    }

    /// For tests: types `value` into the field `key` (`name`, `buildType`, …) of the selected profile.
    pub fn type_field(&mut self, key: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = PROFILE_FIELDS.iter().position(|(k, _)| *k == key) {
            self.inputs[i].update(cx, |s, cx| s.replace_all(value.to_owned(), window, cx));
        }
    }
}

impl Render for ProfilesView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

const TOOLS: [(&str, &str); 5] = [
    ("cmake", "CMake"),
    ("buildTool", "Build Tool"),
    ("cCompiler", "C Compiler"),
    ("cxxCompiler", "C++ Compiler"),
    ("debugger", "Debugger"),
];

/// The text fields above the tools.
const PLACE: [&str; 4] = ["name", "path", "image", "runOptions"];

/// Settings › Toolchains (IDE-wide, as in CLion): the first is the default; a CMake profile picks
/// another by name. Each tool shows the executable it resolves to and its version.
pub struct ToolchainsView {
    draft: Entity<Draft>,
    selected: usize,
    /// Name, the MinGW toolset, the Docker image and run options, then the tools.
    inputs: Vec<Entity<InputState>>,
    /// Id and name of the Services window's Docker connections, once read.
    docker: Option<Vec<(String, String)>>,
    shown: Option<(usize, Json)>,
    /// The toolchain checked last and what each of its tools resolves to (`None` while checking).
    check: Option<(Json, Option<ToolchainCheck>)>,
    detecting: bool,
    /// The placeholder each tool field shows ("Detected: gcc").
    placeholders: Vec<String>,
    _subs: Vec<Subscription>,
}

impl PageView for ToolchainsView {
    const KEY: &'static str = "settings-toolchains";

    fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let inputs: Vec<_> = (0..PLACE.len() + TOOLS.len()).map(|_| new_input(window, cx)).collect();
        for (input, example) in inputs[1..].iter().zip([r"C:\msys64\ucrt64", "ubuntu:24.04", "--network host"]) {
            input.update(cx, |i, cx| i.set_placeholder(example, window, cx));
        }
        let mut subs = vec![cx.observe(&draft, |_, _, cx| cx.notify())];
        let keys: Vec<&'static str> = PLACE.into_iter().chain(TOOLS.iter().map(|(k, _)| *k)).collect();
        for (input, key) in inputs.iter().zip(keys) {
            subs.push(cx.subscribe_in(input, window, move |this, input, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::Change) {
                    let value = input.read(cx).value().to_string();
                    this.update_toolchain(|t| t[key] = value.into(), cx);
                }
            }));
        }
        remember(cx);
        let backend = draft.read(cx).backend().clone();
        let task = backend.call(cx, |host, _| async move { ide_host::ops::docker::docker_settings(&host).await });
        cx.spawn(async move |this, cx| {
            let Ok(docker) = task.await else { return };
            this.update(cx, |this, cx| {
                this.docker = Some(docker.connections.into_iter().map(|c| (c.id, c.name)).collect());
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self {
            draft,
            selected: 0,
            inputs,
            docker: None,
            shown: None,
            check: None,
            detecting: false,
            placeholders: vec![String::new(); TOOLS.len()],
            _subs: subs,
        }
    }
}

impl ToolchainsView {
    /// The saved toolchains, or the implicit System one while none is saved (`false`).
    fn saved(&self, cx: &App) -> (Vec<Json>, bool) {
        let value = self.draft.read(cx).get(TOOLCHAINS, PageScope::Global);
        match value.as_array().filter(|l| !l.is_empty()) {
            Some(list) => (list.clone(), true),
            None => (vec![default_toolchain()], false),
        }
    }

    fn index(&self, cx: &App) -> usize {
        self.selected.min(self.saved(cx).0.len().saturating_sub(1))
    }

    fn write(&self, list: Vec<Json>, cx: &mut App) {
        self.draft.update(cx, |d, cx| d.set(TOOLCHAINS, Json::Array(list), PageScope::Global, cx));
    }

    pub fn update_toolchain(&mut self, f: impl FnOnce(&mut Json), cx: &mut Context<Self>) {
        let (mut list, _) = self.saved(cx);
        let i = self.index(cx);
        let Some(t) = list.get_mut(i) else { return };
        let before = t.clone();
        f(t);
        if *t != before {
            self.shown = Some((i, t.clone()));
            self.write(list, cx);
        }
    }

    pub fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        cx.notify();
    }

    pub fn act(&mut self, edit: Edit, _: &mut Window, cx: &mut Context<Self>) {
        let (mut list, saved) = self.saved(cx);
        let i = self.index(cx);
        let taken = names(&list);
        match edit {
            Edit::Add | Edit::Copy => {
                let mut t = if edit == Edit::Add { default_toolchain() } else { list[i].clone() };
                t["name"] = free_name(&text(&t, "name"), &taken).into();
                list.push(t);
                self.selected = list.len() - 1;
            }
            Edit::Remove if saved => {
                list.remove(i);
                self.selected = i.saturating_sub(1);
            }
            Edit::Move(by) => {
                let to = i as isize + by;
                if to < 0 || to as usize >= list.len() {
                    return;
                }
                list.swap(i, to as usize);
                self.selected = to as usize;
            }
            Edit::Remove => return,
        }
        self.write(list, cx);
    }

    fn detect(&mut self, cx: &mut Context<Self>) {
        self.detecting = true;
        let backend = self.draft.read(cx).backend().clone();
        let task = backend.call(cx, |_, _| ide_host::ops::build::toolchains_detect());
        cx.spawn(async move |this, cx| {
            let found = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.detecting = false;
                let (mut list, _) = this.saved(cx);
                let fresh: Vec<Json> = found
                    .into_iter()
                    .filter_map(|t| serde_json::to_value(t).ok())
                    .filter(|f| {
                        !list.iter().any(|t| text(t, "kind") == text(f, "kind") && text(t, "path") == text(f, "path"))
                    })
                    .collect();
                if !fresh.is_empty() {
                    this.selected = list.len();
                    list.extend(fresh);
                    this.write(list, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn list(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (list, saved) = self.saved(cx);
        let index = self.index(cx);
        let rows =
            list.iter().enumerate().map(|(i, t)| (text(t, "name"), (i == 0).then_some("default"), true)).collect();
        let can = Toolbar { remove: saved, copy: true, up: index > 0, down: index + 1 < list.len() };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(toolbar("toolchains", can, cx, Self::act))
            .child(list_rows("toolchain", rows, index, "", cx, Self::select))
            .when(cfg!(windows), |d| {
                d.child(
                    Button::new("toolchains-detect")
                        .label(tr(if self.detecting { "Detecting…" } else { "Detect MinGW" }))
                        .small()
                        .disabled(self.detecting)
                        .on_click(cx.listener(|this, _, _, cx| this.detect(cx))),
                )
            })
            .child(note(tr("The first toolchain is the default one; a CMake profile can choose another."), cx))
            .when(!saved, |d| {
                d.child(note(
                    tr("Not saved yet: until a toolchain is edited or added, the tools found on PATH are used."),
                    cx,
                ))
            })
            .into_any_element()
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Json> {
        let (list, _) = self.saved(cx);
        let index = self.index(cx);
        let t = list.get(index)?.clone();
        if self.shown.as_ref() != Some(&(index, t.clone())) {
            let keys = PLACE.into_iter().chain(TOOLS.iter().map(|(k, _)| *k));
            for (input, key) in self.inputs.iter().zip(keys) {
                let value = text(&t, key);
                if input.read(cx).value() != value.as_str() {
                    input.update(cx, |i, cx| i.set_value(value, window, cx));
                }
            }
            self.shown = Some((index, t.clone()));
        }
        // Each tool's executable and version, checked again a moment after the fields stop changing.
        if self.check.as_ref().is_none_or(|(c, _)| *c != t) {
            self.check = Some((t.clone(), None));
            let backend = self.draft.read(cx).backend().clone();
            let asked = t.clone();
            let toolchain = serde_json::from_value::<ide_core::settings::Toolchain>(t.clone()).unwrap_or_default();
            let task = backend
                .call(cx, move |host, _| async move { ide_host::ops::build::toolchain_check(&host, toolchain).await });
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(400)).await;
                let still = this.update(cx, |this, _| this.check.as_ref().is_some_and(|(c, _)| *c == asked));
                if !still.unwrap_or(false) {
                    return;
                }
                let result = task.await.unwrap_or_default();
                this.update(cx, |this, cx| {
                    if let Some((c, slot)) = this.check.as_mut()
                        && *c == asked
                    {
                        *slot = Some(result);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        Some(t)
    }

    fn fields(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(t) = self.sync(window, cx) else { return div().into_any_element() };
        let check = self.check.as_ref().and_then(|(_, c)| c.clone());
        let p = *theme::palette(cx);
        let kind = text(&t, "kind");
        let view = cx.entity();
        let kind_picker = Button::new("toolchain-kind")
            .label(tr(match kind.as_str() {
                "mingw" => "MinGW",
                "docker" => "Docker",
                _ => "System",
            }))
            .small()
            .outline()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for (label, value) in [("System", "system"), ("MinGW", "mingw"), ("Docker", "docker")] {
                    let view = view.clone();
                    let checked = value == kind;
                    menu = menu.item(PopupMenuItem::new(tr(label)).checked(checked).on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| v.update_toolchain(|t| t["kind"] = value.into(), cx));
                    }));
                }
                menu
            });
        let mut col = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(row("Name", Input::new(&self.inputs[0]).small()))
            .child(row("Kind", kind_picker))
            .when(text(&t, "kind") == "mingw", |c| c.child(row("Toolset", Input::new(&self.inputs[1]).small())));
        let docker = text(&t, "kind") == "docker";
        if docker {
            col = self.docker_fields(&t, col, cx);
        }
        for (i, (key, label)) in TOOLS.iter().enumerate() {
            // Nothing debugs in a container yet.
            if docker && *key == "debugger" {
                continue;
            }
            let input = &self.inputs[PLACE.len() + i];
            let checked: Option<ToolCheck> = check.as_ref().map(|c| c.get(*key).cloned().unwrap_or_default());
            let detected = checked
                .as_ref()
                .filter(|c| c.problem.is_none())
                .and_then(|c| c.path.as_deref())
                .and_then(|p| std::path::Path::new(p).file_name())
                .map(|n| message("Detected: {name}", "name", &n.to_string_lossy()));
            let placeholder = detected.unwrap_or_else(|| tr("Detect").to_string());
            if self.placeholders[i] != placeholder {
                self.placeholders[i] = placeholder.clone();
                input.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
            }
            let line = match &checked {
                None => note("…", cx),
                Some(c) => match &c.problem {
                    Some(problem) => {
                        let shown = tr(problem).to_string();
                        let text = c.path.as_ref().map_or(shown.clone(), |path| format!("{shown}: {path}"));
                        note(text, cx).text_color(p.danger)
                    }
                    None => {
                        let path = c.path.as_ref().map(|p| format!(" ({p})")).unwrap_or_default();
                        note(format!("{}{path}", c.version.clone().unwrap_or_default()), cx)
                    }
                },
            };
            let key = *key;
            col = col.child(row(
                label,
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .debug_selector(move || format!("toolchain-{key}"))
                    .child(Input::new(input).small())
                    .child(line),
            ));
        }
        let about = if docker {
            "Configure, build and run happen in a container of the image, with the project folder mounted at the path it \
             has here. The tools are the image's own: leave a field empty to use the name it resolves."
        } else {
            "Empty fields are detected: from the MinGW toolset, else from PATH. The compilers and the build tool are \
             passed to CMake as CMAKE_C_COMPILER, CMAKE_CXX_COMPILER and CMAKE_MAKE_PROGRAM. The debugger is gdb, \
             lldb-dap or a path to either."
        };
        col.child(note(tr(about), cx)).into_any_element()
    }

    /// The image, connection and `docker run` options of a Docker toolchain.
    fn docker_fields(&self, t: &Json, col: Div, cx: &mut Context<Self>) -> Div {
        let chosen = text(t, "dockerConnection");
        let mut connections = vec![(String::new(), tr("Docker CLI default").to_string())];
        connections.extend(self.docker.iter().flatten().cloned());
        // A connection deleted in the Services window stays visible, so the field can be fixed.
        if self.docker.is_some() && !connections.iter().any(|(id, _)| *id == chosen) {
            connections.push((chosen.clone(), message("{name} (missing)", "name", &chosen)));
        }
        let shown = connections.iter().find(|(id, _)| *id == chosen).map_or(chosen.clone(), |(_, name)| name.clone());
        let view = cx.entity();
        let picker = Button::new("toolchain-docker-connection")
            .label(shown)
            .small()
            .outline()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for (id, name) in connections.clone() {
                    let view = view.clone();
                    let checked = id == chosen;
                    menu = menu.item(PopupMenuItem::new(name).checked(checked).on_click(move |_, _, cx| {
                        view.update(cx, |v, cx| v.update_toolchain(|t| t["dockerConnection"] = id.clone().into(), cx));
                    }));
                }
                menu
            });
        let hinted = |field: AnyElement, hint: &str| {
            div().flex().flex_col().items_start().gap_1().child(field).child(note(tr(hint), cx))
        };
        let user = Checkbox::new("toolchain-image-user")
            .checked(t["imageUser"].as_bool().unwrap_or(false))
            .label(tr("Run as the image's user, not the project folder's owner (Linux)"))
            .on_click(cx.listener(|this, on: &bool, _, cx| {
                let on = *on;
                this.update_toolchain(|t| t["imageUser"] = on.into(), cx)
            }));
        let options = div().w_full().child(Input::new(&self.inputs[3]).small()).into_any_element();
        col.child(row(
            "Image",
            div().debug_selector(|| "toolchain-image".into()).child(Input::new(&self.inputs[2]).small()),
        ))
        .child(row(
            "Docker connection",
            hinted(picker.into_any_element(), "Only daemons on this machine can mount the project."),
        ))
        .child(row("Run options", hinted(options, "Extra `docker run` options, such as --network host or a mount.")))
        .child(row("User", user))
    }

    /// For tests: what each tool of the selected toolchain resolves to, once checked.
    pub fn checked(&self) -> Option<&ToolchainCheck> {
        self.check.as_ref()?.1.as_ref()
    }
}

impl Render for ToolchainsView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn d_options_read_and_rewrite_cache_variables() {
        assert_eq!(cache_override("-DNAME=a=b"), Some(("NAME", "a=b")));
        assert_eq!(cache_override("-DNAME:BOOL=ON"), Some(("NAME", "ON")));
        assert_eq!(cache_override("-G"), None);
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            with_cache_value(&a(&["-DNAME=old", "-DOTHER=1"]), "NAME", "STRING", Some("new")),
            a(&["-DOTHER=1", "-DNAME:STRING=new"])
        );
        assert!(with_cache_value(&a(&["-DNAME:STRING=old"]), "NAME", "STRING", None).is_empty());
    }

    #[test]
    fn profiles_until_saved_are_clions_debug_and_copies_get_free_names() {
        let (list, saved) = saved_profiles(&Json::Null);
        assert!(!saved);
        assert_eq!(text(&list[0], "name"), "Debug");
        assert_eq!(default_build_dir("RelWithDebInfo"), "cmake-build-relwithdebinfo");
        assert_eq!(default_build_dir(""), "cmake-build-default");
        let preset = json!({"name": "ninja", "enabled": false, "preset": {"configure": "ninja"}, "x": 1});
        let copy = copy_of(&preset, &["ninja".into(), "ninja-copy".into()]);
        assert_eq!(copy, json!({"name": "ninja-copy2", "enabled": true, "x": 1}));
        assert_eq!(free_name("Default", &["Default".into(), "Default 2".into()]), "Default 3");
    }
}
