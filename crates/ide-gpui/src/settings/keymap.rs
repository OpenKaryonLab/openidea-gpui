//! Settings › Keymap (web: `features/settings/keymap/KeymapPage.tsx`): the actions with their
//! shortcuts, a filter by name or shortcut, a shortcut recorder with a conflict prompt, and Reset to
//! Default. Changes are stored as `keymapOverrides` (action id → shortcuts in the web's spelling,
//! `Meta+Shift+O`), the same table the web version reads, and applied to the live key bindings.

use super::{Draft, Opt, PageScope, PageSpec, Section};
use crate::keymap::keymap_actions;
use crate::plugins::ui::{self, RunCommand};
use crate::quicklists;
use crate::theme::{self, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::settings::QuickList;
use serde_json::Value as Json;
use std::collections::BTreeMap;
use std::rc::Rc;

/// The settings key of the overrides.
pub const KEY: &str = "keymapOverrides";

type Overrides = BTreeMap<String, Vec<String>>;

const MACRO_PREFIX: &str = "macros.play.";

/// The built-in catalogue has static names. User macros have persistent numeric IDs and editable labels.
struct KeymapAction {
    id: String,
    label: String,
    group: &'static str,
    action: Box<dyn Action>,
}

fn translated_label(entry: &KeymapAction) -> SharedString {
    if entry.id.starts_with(quicklists::PREFIX) || entry.id.starts_with(ui::ACTION_PREFIX) {
        return entry.label.clone().into();
    }
    if entry.id.starts_with(MACRO_PREFIX)
        && let Some(name) = entry.label.strip_prefix("Play Macro · ")
    {
        return format!("{} · {name}", crate::locale::text("Play Macro")).into();
    }
    crate::locale::text(&entry.label)
}

fn macro_entry(id: u64, title: &str) -> KeymapAction {
    KeymapAction {
        id: format!("{MACRO_PREFIX}{id}"),
        label: format!("Play Macro · {title}"),
        group: "Macros",
        action: Box::new(crate::recorder::NamedMacro { id, delete: false }),
    }
}

fn quick_list_entry(id: &str, name: &str) -> KeymapAction {
    KeymapAction {
        id: format!("{}{id}", quicklists::PREFIX),
        label: name.to_owned(),
        group: "Quick Lists",
        action: Box::new(quicklists::ShowQuickList { id: id.to_owned() }),
    }
}

/// A command of a plugin: `plugin.<plugin>.<command>`.
fn plugin_entry(plugin: &str, command: &str, title: String) -> KeymapAction {
    let run = RunCommand { plugin: plugin.to_owned(), command: command.to_owned(), ..Default::default() };
    KeymapAction { id: ui::action_id(plugin, command), label: title, group: "Plugins", action: Box::new(run) }
}

fn plugin_entries(cx: &App) -> Vec<KeymapAction> {
    let commands = ui::all_commands(cx).into_iter().filter(|c| !c.decl.hidden);
    commands.map(|c| plugin_entry(&c.plugin, &c.decl.id, c.title())).collect()
}

/// The shortcuts plugins declare for `entries`, below everyone else's: one that an action of the app, the user or an
/// earlier plugin has is left out.
fn plugin_defaults(entries: &[KeymapAction], overrides: &Overrides, own: &[KeymapAction], cx: &App) -> Overrides {
    let state = cx.try_global::<State>();
    let known: std::collections::BTreeSet<_> = own.iter().map(|e| e.action.name()).collect();
    let mut taken: Vec<String> = own.iter().flat_map(|e| keys_of(e, overrides, &Overrides::new(), cx)).collect();
    taken.extend(overrides.iter().filter(|(id, _)| id.starts_with(ui::ACTION_PREFIX)).flat_map(|(_, k)| k.clone()));
    let others = state.map(|s| s.defaults.as_slice()).unwrap_or_default();
    taken.extend(others.iter().filter(|b| !known.contains(b.action().name())).map(binding_to_web));
    let mut out = Overrides::new();
    for (id, key) in ui::shortcuts(cx) {
        if entries.iter().any(|e| e.id == id) {
            let keys = out.entry(id).or_default();
            if !taken.iter().any(|t| same_keys(t, &key)) {
                taken.push(key.clone());
                keys.push(key);
            }
        }
    }
    out
}

fn binding_to_web(b: &KeyBinding) -> String {
    b.keystrokes().iter().map(|k| keystroke_to_web(k.inner())).collect::<Vec<_>>().join(" ")
}

fn entries(macros: &[(u64, String)], lists: &[QuickList]) -> Vec<KeymapAction> {
    keymap_actions()
        .into_iter()
        .map(|a| KeymapAction { id: a.id.into(), label: a.label.into(), group: a.group, action: a.action })
        .chain(macros.iter().map(|(id, title)| macro_entry(*id, title)))
        .chain(lists.iter().map(|l| quick_list_entry(&l.id, &l.name)))
        .collect()
}

/// The default bindings of `keymap::bind`, and the overrides now in force.
#[derive(Default)]
struct State {
    defaults: Vec<KeyBinding>,
    applied: Overrides,
    /// What the live plugins' commands have by default.
    plugins: Overrides,
    /// Every plugin command bound so far, by its id, to unbind one whose plugin is gone.
    bound: BTreeMap<String, RunCommand>,
}

impl Global for State {}

/// Remembers the default bindings, before `keymap::bind` installs them.
pub fn set_defaults(defaults: &[KeyBinding], cx: &mut App) {
    cx.default_global::<State>().defaults = defaults.to_vec();
}

/// The keymaps to choose from: the settings value, and the name shown. The first is the app's own table.
#[cfg(not(target_os = "macos"))]
pub const PRESETS: &[(&str, &str)] = &[
    ("intellij-windows", "Default"),
    (IDEA_WINDOWS, "IntelliJ IDEA (Windows and Linux)"),
    ("vscode-windows", "VS Code"),
    ("eclipse-windows", "Eclipse"),
    ("netbeans-windows", "NetBeans"),
    ("visualstudio-windows", "Visual Studio"),
    ("resharper-windows", "ReSharper"),
];
#[cfg(target_os = "macos")]
pub const PRESETS: &[(&str, &str)] = &[
    ("intellij-macos", "Default"),
    ("intellij-classic-macos", "IntelliJ IDEA Classic"),
    ("vscode-macos", "VS Code"),
    ("eclipse-macos", "Eclipse"),
    ("netbeans-macos", "NetBeans"),
    ("visualstudio-macos", "Visual Studio"),
    ("resharper-macos", "ReSharper"),
];

/// IDEA's Ctrl-based keymap. `intellij-windows`, the settings default off macOS, has always meant the app's own table.
const IDEA_WINDOWS: &str = "idea-windows";

/// A bundled keymap: the shortcuts by action id, on top of those of `parent`.
#[derive(serde::Deserialize)]
struct Preset {
    #[serde(default)]
    parent: Option<String>,
    keys: Overrides,
}

/// The shortcuts of the bundled keymap `id`; `None` for the app's own table (also for an unknown id).
fn preset(id: &str) -> Option<Overrides> {
    static ALL: std::sync::LazyLock<BTreeMap<String, Preset>> =
        std::sync::LazyLock::new(|| serde_json::from_str(include_str!("../../data/keymaps.json")).unwrap_or_default());
    fn table(id: &str) -> Option<Overrides> {
        let preset = ALL.get(id)?;
        let mut keys = preset.parent.as_deref().and_then(table).unwrap_or_default();
        keys.extend(preset.keys.clone());
        Some(keys)
    }
    match id {
        "intellij-macos" | "intellij-windows" => None,
        IDEA_WINDOWS => table("intellij-windows"),
        _ => table(id),
    }
}

/// What the keymap `id` changes in the app's own table. An action the preset does not know keeps its default
/// shortcuts, except those the preset gives to another action.
fn preset_overrides(id: &str, cx: &App) -> Overrides {
    let Some(table) = preset(id) else { return Overrides::new() };
    let entries = entries(&[], &[]);
    let taken: Vec<&String> = entries.iter().filter_map(|e| table.get(&e.id)).flatten().collect();
    entries
        .iter()
        .filter_map(|entry| {
            let defaults = default_keys(entry, cx);
            let keys = match table.get(&entry.id) {
                Some(keys) => keys.clone(),
                None => defaults.iter().filter(|k| !taken.iter().any(|t| same_keys(t, k))).cloned().collect(),
            };
            (keys != defaults).then(|| (entry.id.clone(), keys))
        })
        .collect()
}

/// What the chosen keymap changes in the app's own table, and that with the user's shortcuts on top.
fn saved_overrides(cx: &App) -> (Overrides, Overrides) {
    let Some(s) = crate::backend::Backend::settings(cx) else { return Default::default() };
    let custom = s.custom_keymaps.get(&s.keymap);
    let base = preset_overrides(custom.map_or(&s.keymap, |c| &c.parent), cx);
    let mut overrides = base.clone();
    overrides.extend(migrate(match custom {
        Some(custom) => custom.overrides.clone(),
        None => s.keymap_overrides,
    }));
    (base, overrides)
}

/// Action ids an earlier build stored overrides under, and the id they have now.
const RENAMED: &[(&str, &str)] = &[("view.zoomReset", "view.resetZoom")];

/// `overrides` with those of a renamed action under its id now (an override saved under the new id wins).
fn migrate(mut overrides: Overrides) -> Overrides {
    for (old, new) in RENAMED {
        if let Some(keys) = overrides.remove(*old) {
            overrides.entry((*new).to_owned()).or_insert(keys);
        }
    }
    overrides
}

/// The settings whose Apply goes through [`rebase`].
pub const REBASED_KEYS: [&str; 2] = [KEY, "customKeymaps"];

/// `mine`, an edit of `key` made from `base` (what the window read), applied to `stored` (what the settings hold now):
/// only the actions this window changed are written, so another window's Apply in between keeps its shortcuts.
pub fn rebase(key: &str, base: &Json, mine: &Json, stored: &Json) -> Json {
    if key == KEY {
        let (base, mine) = (parse(base), parse(mine));
        let mut out = parse(stored);
        for id in base.keys().chain(mine.keys()) {
            if base.get(id) != mine.get(id) {
                match mine.get(id) {
                    Some(keys) => out.insert(id.clone(), keys.clone()),
                    None => out.remove(id),
                };
            }
        }
        return serde_json::to_value(out).unwrap_or_default();
    }
    let (Some(base), Some(mine)) = (base.as_object(), mine.as_object()) else { return mine.clone() };
    let mut out = stored.as_object().cloned().unwrap_or_default();
    for id in base.keys().chain(mine.keys()) {
        let (before, after) = (base.get(id), mine.get(id));
        if before == after {
            continue;
        }
        let Some(after) = after else {
            out.remove(id);
            continue;
        };
        let mut keymap = after.clone();
        if let (Some(before), Some(now)) = (before, out.get(id)) {
            keymap["overrides"] = rebase(KEY, &before["overrides"], &after["overrides"], &now["overrides"]);
        }
        out.insert(id.clone(), keymap);
    }
    Json::Object(out)
}

/// Brings the live key bindings in line with the saved overrides (after Apply or a hand edit).
pub fn sync(cx: &mut App) {
    let (base, overrides) = saved_overrides(cx);
    apply_over(&base, &overrides, cx);
}

/// The overrides as JSON (`keymapOverrides`).
fn parse(value: &Json) -> Overrides {
    migrate(serde_json::from_value(value.clone()).unwrap_or_default())
}

/// Rebinds the actions whose override changed since the last call: their present keys are unbound
/// (`Unbind`, which only disables bindings added before it) and the new keys, or the defaults, bound
/// in the contexts the defaults use.
pub fn apply(overrides: &Overrides, cx: &mut App) {
    apply_over(&Overrides::new(), overrides, cx)
}

/// [`apply`] for the shortcuts of a bundled keymap `base` and the user's: a focused terminal keeps the shell's keys
/// the bundled keymap takes (Ctrl+C, Ctrl+R), while a shortcut the user chose works there too.
fn apply_over(base: &Overrides, overrides: &Overrides, cx: &mut App) {
    let macros = crate::recorder::names(cx);
    let lists = quicklists::lists(cx);
    let mut active_overrides = overrides.clone();
    // A deleted macro must immediately stop consuming its key. Its ID is never reused.
    active_overrides.retain(|name, _| {
        name.strip_prefix(MACRO_PREFIX).is_none_or(|key| macros.iter().any(|(id, _)| id.to_string() == key))
            && name.strip_prefix(quicklists::PREFIX).is_none_or(|key| lists.iter().any(|l| l.id == key))
    });
    let plugins = plugin_entries(cx);
    let defaults = plugin_defaults(&plugins, &active_overrides, &entries(&macros, &lists), cx);
    active_overrides.retain(|id, _| !id.starts_with(ui::ACTION_PREFIX) || plugins.iter().any(|e| e.id == *id));
    for (id, keys) in &defaults {
        active_overrides.entry(id.clone()).or_insert_with(|| keys.clone());
    }
    let state = cx.default_global::<State>();
    state.plugins = defaults;
    for e in &plugins {
        if let Some(run) = e.action.as_any().downcast_ref::<RunCommand>() {
            state.bound.insert(e.id.clone(), run.clone());
        }
    }
    let overrides = &active_overrides;
    let state = cx.default_global::<State>();
    if &state.applied == overrides {
        return;
    }
    let previous = std::mem::replace(&mut state.applied, overrides.clone());
    let defaults = state.defaults.clone();
    let os = cx.platform_info().os;
    let mut bindings = Vec::new();
    let mut shell = std::collections::BTreeSet::new();
    let removed = previous.keys().filter_map(|key| {
        let id = key.strip_prefix(MACRO_PREFIX)?.parse::<u64>().ok()?;
        (!macros.iter().any(|(n, _)| *n == id)).then(|| macro_entry(id, ""))
    });
    let dropped = previous.keys().filter_map(|key| {
        let id = key.strip_prefix(quicklists::PREFIX)?;
        lists.iter().all(|l| l.id != id).then(|| quick_list_entry(id, ""))
    });
    let gone = previous.keys().filter(|id| !plugins.iter().any(|e| e.id == **id)).filter_map(|id| {
        let run = cx.global::<State>().bound.get(id)?;
        Some(plugin_entry(&run.plugin, &run.command, String::new()))
    });
    let gone: Vec<_> = gone.collect();
    for entry in entries(&macros, &lists).into_iter().chain(plugins).chain(gone).chain(removed).chain(dropped) {
        if previous.get(&entry.id) == overrides.get(&entry.id) {
            continue;
        }
        let name = entry.action.name();
        let protos: Vec<&KeyBinding> = defaults.iter().filter(|b| b.action().name() == name).collect();
        let mut contexts: Vec<Option<Rc<KeyBindingContextPredicate>>> = Vec::new();
        for proto in &protos {
            if !contexts.iter().any(|c| c.as_deref().map(|p| p.to_string()) == proto.predicate().map(|p| p.to_string()))
            {
                contexts.push(proto.predicate());
            }
        }
        if contexts.is_empty() {
            let context = if entry.id.starts_with(MACRO_PREFIX) { crate::keymap::EDITOR } else { "Workspace" };
            contexts.push(KeyBindingContextPredicate::parse(context).ok().map(Rc::new));
        }
        let active: Vec<KeyBinding> =
            cx.key_bindings().borrow().bindings_for_action(entry.action.as_ref()).cloned().collect();
        for binding in active {
            let keys = strokes(&binding, os);
            if let Ok(unbind) =
                KeyBinding::load(&keys, Box::new(Unbind(name.into())), binding.predicate(), false, None, cx)
            {
                bindings.push(unbind);
            }
        }
        match overrides.get(&entry.id) {
            Some(keys) => {
                for key in keys.iter().filter_map(|k| web_to_gpui(k)).flat_map(|k| shifted(&k).into_iter().chain([k])) {
                    if base.get(&entry.id) == Some(keys) && belongs_to_shell(&key) {
                        shell.insert(key.clone());
                    }
                    for context in &contexts {
                        if let Ok(b) =
                            KeyBinding::load(&key, entry.action.boxed_clone(), context.clone(), false, None, cx)
                        {
                            bindings.push(b);
                        }
                    }
                }
            }
            None => bindings.extend(protos.into_iter().cloned()),
        }
    }
    let terminal = KeyBindingContextPredicate::parse("Terminal").ok().map(Rc::new);
    bindings.extend(
        shell
            .iter()
            .filter_map(|key| KeyBinding::load(key, Box::new(NoAction), terminal.clone(), false, None, cx).ok()),
    );
    cx.bind_keys(bindings);
}

/// Ctrl or Alt with one key: control characters, word moves and Meta keys of the shell in a focused terminal.
fn belongs_to_shell(key: &str) -> bool {
    let Some(rest) = key.strip_prefix("ctrl-").or_else(|| key.strip_prefix("alt-")) else { return false };
    let letter = rest.chars().count() == 1 && !rest.chars().all(|c| c.is_ascii_digit());
    letter || matches!(rest, "left" | "right" | "up" | "down" | "space" | "backspace" | "delete" | "home" | "end")
}

/// The other spelling of a shortcut with Shift and a punctuation key: platforms deliver it as the character it types
/// (`ctrl-shift-/` arrives as `ctrl-?` on a US layout).
fn shifted(key: &str) -> Option<String> {
    let (rest, last) = key.rsplit_once("shift-")?;
    let typed = match last {
        "/" => "?",
        "[" => "{",
        "]" => "}",
        "\\" => "|",
        "'" => "\"",
        "," => "<",
        "." => ">",
        "`" => "~",
        "=" => "+",
        "-" => "_",
        _ => return None,
    };
    Some(format!("{rest}{typed}"))
}

fn strokes(binding: &KeyBinding, os: OperatingSystem) -> String {
    binding.keystrokes().iter().map(|k| k.inner().unparse(os)).collect::<Vec<_>>().join(" ")
}

/// The default shortcuts of an action, in the web's spelling.
fn default_keys(entry: &KeymapAction, cx: &App) -> Vec<String> {
    if entry.id.starts_with(ui::ACTION_PREFIX) {
        return cx.try_global::<State>().and_then(|s| s.plugins.get(&entry.id).cloned()).unwrap_or_default();
    }
    let name = entry.action.name();
    let mut keys: Vec<String> = Vec::new();
    for b in cx.try_global::<State>().map(|s| s.defaults.as_slice()).unwrap_or_default() {
        if b.action().name() == name {
            let key = binding_to_web(b);
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
    }
    keys
}

/// The shortcuts of `entry` in the keymap `base` changes the app's own table by.
fn base_keys(entry: &KeymapAction, base: &Overrides, cx: &App) -> Vec<String> {
    base.get(&entry.id).cloned().unwrap_or_else(|| default_keys(entry, cx))
}

/// The shortcuts of `entry` under `overrides` of the keymap `base`.
fn keys_of(entry: &KeymapAction, overrides: &Overrides, base: &Overrides, cx: &App) -> Vec<String> {
    overrides.get(&entry.id).cloned().unwrap_or_else(|| base_keys(entry, base, cx))
}

/// `cmd-shift-o` → `Meta+Shift+O`.
pub fn keystroke_to_web(k: &Keystroke) -> String {
    let m = &k.modifiers;
    let mut parts: Vec<String> = Vec::new();
    for (on, name) in [(m.control, "Ctrl"), (m.platform, "Meta"), (m.alt, "Alt"), (m.shift, "Shift")] {
        if on {
            parts.push(name.into());
        }
    }
    let key = match k.key.as_str() {
        "up" => "Up".into(),
        "down" => "Down".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        "enter" => "Enter".into(),
        "escape" => "Escape".into(),
        "backspace" => "Backspace".into(),
        "delete" => "Delete".into(),
        "tab" => "Tab".into(),
        "space" => "Space".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        "insert" => "Insert".into(),
        f if f.len() > 1 && f.starts_with('f') && f[1..].chars().all(|c| c.is_ascii_digit()) => f.to_uppercase(),
        other => other.to_uppercase(),
    };
    parts.push(key);
    parts.join("+")
}

/// `Meta+Shift+O` (chords space-separated) → `cmd-shift-o`; `None` for mouse buttons, gestures and
/// double presses, which have no key binding here.
pub fn web_to_gpui(web: &str) -> Option<String> {
    let strokes: Option<Vec<String>> = web.split_whitespace().map(stroke_to_gpui).collect();
    strokes.filter(|s| !s.is_empty()).map(|s| s.join(" "))
}

fn stroke_to_gpui(stroke: &str) -> Option<String> {
    // `Meta+-` and `Meta++`: the last `+` that is not the key itself separates the key.
    let (mods, key) = match stroke.strip_suffix("++") {
        Some(rest) => (rest, "+"),
        None => match stroke.rsplit_once('+') {
            Some((m, "")) => (m, "+"),
            Some((m, k)) => (m, k),
            None => ("", stroke),
        },
    };
    let mut out: Vec<&str> = Vec::new();
    for m in mods.split('+').filter(|m| !m.is_empty()) {
        out.push(match m {
            "Meta" | "Cmd" => "cmd",
            "Ctrl" => "ctrl",
            "Alt" => "alt",
            "Shift" => "shift",
            _ => return None,
        });
    }
    let key = match key {
        k if k.starts_with("Button") || k.starts_with("Swipe") || k.starts_with("Wheel") => return None,
        "Up" | "Down" | "Left" | "Right" | "Enter" | "Escape" | "Backspace" | "Delete" | "Tab" | "Space" | "Home"
        | "End" | "Insert" => key.to_lowercase(),
        "PageUp" => "pageup".into(),
        "PageDown" => "pagedown".into(),
        "Shift" | "Alt" | "Ctrl" | "Meta" => return None,
        k => k.to_lowercase(),
    };
    let mut text = out.join("-");
    if !text.is_empty() {
        text.push('-');
    }
    text.push_str(&key);
    Some(text)
}

/// Two shortcuts in the web's spelling are the same keys, whatever the modifier order.
pub fn same_keys(a: &str, b: &str) -> bool {
    let norm = |s: &str| -> Option<Vec<Keystroke>> {
        web_to_gpui(s)?.split_whitespace().map(|k| Keystroke::parse_with_os(k, OperatingSystem::Mac).ok()).collect()
    };
    match (norm(a), norm(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

/// How a shortcut is shown: `⌘⇧O` on macOS, `Ctrl+Shift+O` elsewhere.
pub fn display(web: &str) -> String {
    if !cfg!(target_os = "macos") {
        return web.replace("Meta+", "Super+");
    }
    web.split_whitespace()
        .map(|stroke| {
            let Some(g) = stroke_to_gpui(stroke) else { return stroke.to_owned() };
            let Ok(k) = Keystroke::parse_with_os(&g, OperatingSystem::Mac) else { return stroke.to_owned() };
            k.display(OperatingSystem::Mac).to_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The Keymap page.
pub(super) fn page(cx: &App) -> PageSpec {
    let presets = PRESETS.iter().map(|(id, name)| ((*id).into(), (*name).into()));
    let custom = crate::backend::Backend::settings(cx).map(|s| s.custom_keymaps).unwrap_or_default();
    let custom = custom.into_iter().map(|(id, keymap)| (id.into(), keymap.name.into()));
    PageSpec::new("keymap", super::groups::KEYMAP, "Keymap")
        .keywords(&["shortcut", "key binding", "hotkey", "keyboard"])
        .section(Section::plain(vec![Opt::select_owned("keymap", "Keymap", presets.chain(custom).collect())]))
        .section(Section::plain(vec![Opt::custom(
            "Shortcuts",
            &["assign shortcut", "reset to default", "conflict"],
            |draft, _, window, cx| {
                let view = window.use_keyed_state("settings-keymap-view", cx, |window, cx| {
                    KeymapView::new(draft.clone(), window, cx)
                });
                view.into_any_element()
            },
        )]))
}

/// A shortcut that is already assigned elsewhere, waiting for the user's choice.
struct Conflict {
    action: String,
    key: String,
    others: Vec<String>,
}

pub struct KeymapView {
    draft: Entity<Draft>,
    filter: Entity<InputState>,
    actions: Vec<KeymapAction>,
    /// The action whose new shortcut is being recorded.
    recording: Option<String>,
    conflict: Option<Conflict>,
    recorder: FocusHandle,
    _subs: Vec<Subscription>,
}

impl KeymapView {
    pub fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::locale::text("Filter by name or shortcut")));
        let me = cx.entity().downgrade();
        let intercept = cx.intercept_keystrokes(move |event, window, cx| {
            let Some(me) = me.upgrade() else { return };
            if me.read(cx).recording.is_none() || !me.read(cx).recorder.is_focused(window) {
                return;
            }
            if event.keystroke.is_modifier_key() {
                return;
            }
            cx.stop_propagation();
            me.update(cx, |v, cx| v.recorded(&event.keystroke, window, cx));
        });
        let subs = vec![
            cx.observe(&draft, |_, _, cx| cx.notify()),
            cx.subscribe(&filter, |_, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify();
                }
            }),
            intercept,
        ];
        Self {
            draft,
            filter,
            actions: entries(&crate::recorder::names(cx), &quicklists::lists(cx))
                .into_iter()
                .chain(plugin_entries(cx))
                .collect(),
            recording: None,
            conflict: None,
            recorder: cx.focus_handle(),
            _subs: subs,
        }
    }

    /// The overrides the dialog holds now (applied or not).
    pub fn overrides(&self, cx: &App) -> Overrides {
        let draft = self.draft.read(cx);
        match self.custom(cx) {
            Some((_, custom)) => parse(&custom["overrides"]),
            None => parse(&draft.get(KEY, PageScope::Global)),
        }
    }

    /// The user keymap the settings select, with its id: its overrides replace `keymapOverrides`.
    fn custom(&self, cx: &App) -> Option<(String, Json)> {
        let draft = self.draft.read(cx);
        let id = draft.get("keymap", PageScope::Global).as_str()?.to_owned();
        let custom = draft.get("customKeymaps", PageScope::Global).get(&id)?.clone();
        custom.is_object().then_some((id, custom))
    }

    /// What the keymap chosen in the dialog changes in the app's own table.
    fn base(&self, cx: &App) -> Overrides {
        let chosen = self.draft.read(cx).get("keymap", PageScope::Global);
        let custom = self.custom(cx);
        let parent = custom.as_ref().and_then(|(_, c)| c["parent"].as_str());
        preset_overrides(parent.or(chosen.as_str()).unwrap_or_default(), cx)
    }

    /// The shortcuts of the action `id` in the keymap the dialog shows.
    pub fn keys(&self, id: &str, cx: &App) -> Vec<String> {
        self.entry(id).map(|e| keys_of(e, &self.overrides(cx), &self.base(cx), cx)).unwrap_or_default()
    }

    fn entry(&self, id: &str) -> Option<&KeymapAction> {
        self.actions.iter().find(|a| a.id == id)
    }

    fn set_keys(&self, overrides: &mut Overrides, id: &str, keys: Vec<String>, cx: &App) {
        let Some(entry) = self.entry(id) else { return };
        if keys == base_keys(entry, &self.base(cx), cx) {
            overrides.remove(id);
        } else {
            overrides.insert(id.to_owned(), keys);
        }
    }

    fn store(&self, overrides: Overrides, cx: &mut Context<Self>) {
        let value = serde_json::to_value(overrides).unwrap_or_default();
        if let Some((id, mut custom)) = self.custom(cx) {
            custom["overrides"] = value;
            let mut all = self.draft.read(cx).get("customKeymaps", PageScope::Global);
            all[&id] = custom;
            self.draft.update(cx, |d, cx| d.set("customKeymaps", all, PageScope::Global, cx));
        } else {
            self.draft.update(cx, |d, cx| d.set(KEY, value, PageScope::Global, cx));
        }
    }

    /// Starts recording a shortcut for `id`.
    pub fn record(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.recording = Some(id.to_owned());
        self.conflict = None;
        window.focus(&self.recorder, cx);
        cx.notify();
    }

    /// A key was pressed while recording: Escape cancels, anything else is the new shortcut.
    pub fn recorded(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.recording.take() else { return };
        cx.notify();
        if keystroke.key == "escape" && keystroke.modifiers == Modifiers::none() {
            return;
        }
        let key = keystroke_to_web(keystroke);
        self.assign(&id, key, window, cx);
    }

    /// Adds `key` to `id`, or asks first when other actions use it.
    pub fn assign(&mut self, id: &str, key: String, _: &mut Window, cx: &mut Context<Self>) {
        let overrides = self.overrides(cx);
        let base = self.base(cx);
        let others: Vec<String> = self
            .actions
            .iter()
            .filter(|a| a.id != id && keys_of(a, &overrides, &base, cx).iter().any(|k| same_keys(k, &key)))
            .map(|a| a.id.clone())
            .collect();
        if others.is_empty() {
            self.add_key(id, &key, &[], cx);
        } else {
            self.conflict = Some(Conflict { action: id.to_owned(), key, others });
            cx.notify();
        }
    }

    fn add_key(&mut self, id: &str, key: &str, remove_from: &[String], cx: &mut Context<Self>) {
        let mut overrides = self.overrides(cx);
        let base = self.base(cx);
        for other in remove_from {
            if let Some(entry) = self.entry(other) {
                let keys = keys_of(entry, &overrides, &base, cx).into_iter().filter(|k| !same_keys(k, key)).collect();
                self.set_keys(&mut overrides, other, keys, cx);
            }
        }
        if let Some(entry) = self.entry(id) {
            let mut keys = keys_of(entry, &overrides, &base, cx);
            if !keys.iter().any(|k| same_keys(k, key)) {
                keys.push(key.to_owned());
            }
            self.set_keys(&mut overrides, id, keys, cx);
        }
        self.conflict = None;
        self.store(overrides, cx);
    }

    /// The conflict prompt's choice: `Some(true)` removes the shortcut from the other actions,
    /// `Some(false)` leaves it there too, `None` cancels.
    pub fn resolve(&mut self, remove: Option<bool>, cx: &mut Context<Self>) {
        let Some(c) = self.conflict.take() else { return };
        match remove {
            Some(true) => self.add_key(&c.action, &c.key, &c.others, cx),
            Some(false) => self.add_key(&c.action, &c.key, &[], cx),
            None => cx.notify(),
        }
    }

    pub fn has_conflict(&self) -> bool {
        self.conflict.is_some()
    }

    /// Removes the shortcut `key` from `id`.
    pub fn remove_key(&mut self, id: &str, key: &str, cx: &mut Context<Self>) {
        let mut overrides = self.overrides(cx);
        let base = self.base(cx);
        if let Some(entry) = self.entry(id) {
            let keys = keys_of(entry, &overrides, &base, cx).into_iter().filter(|k| k != key).collect();
            self.set_keys(&mut overrides, id, keys, cx);
        }
        self.store(overrides, cx);
    }

    /// Reset to Default of one action.
    pub fn reset(&mut self, id: &str, cx: &mut Context<Self>) {
        let mut overrides = self.overrides(cx);
        overrides.remove(id);
        self.store(overrides, cx);
    }

    fn matches(entry: &KeymapAction, keys: &[String], query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let q = query.to_lowercase();
        entry.label.to_lowercase().contains(&q)
            || translated_label(entry).to_lowercase().contains(&q)
            || crate::locale::text(entry.group).to_lowercase().contains(&q)
            || entry.id.to_lowercase().contains(&q)
            || entry.group.to_lowercase().contains(&q)
            || keys
                .iter()
                .any(|k| k.to_lowercase().contains(&q) || display(k).to_lowercase().contains(&q) || same_keys(k, query))
    }

    fn row(&self, entry: &KeymapAction, keys: Vec<String>, modified: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let p = theme::palette(cx);
        let id = &entry.id;
        let row_id = format!("keymap-row-{id}");
        let add = id.clone();
        let reset = id.clone();
        let recording = self.recording.as_ref() == Some(id);
        let chips = keys.into_iter().enumerate().map(|(i, key)| {
            let id = id.clone();
            let label = display(&key);
            div()
                .flex()
                .items_center()
                .gap_1()
                .px_1()
                .rounded_sm()
                .bg(theme.secondary)
                .text_size(metrics::fs_small())
                .child(label.clone())
                .child(
                    Button::new(SharedString::from(format!("keymap-remove-{id}-{i}")))
                        .icon(gpui_kit::component::IconName::Close)
                        .xsmall()
                        .ghost()
                        .tooltip(crate::locale::message("Remove {shortcut}", "shortcut", &label))
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_key(&id, &key, cx))),
                )
        });
        div()
            .id(SharedString::from(format!("keymap-row-{id}")))
            .debug_selector(move || row_id.clone())
            .flex()
            .items_center()
            .gap_2()
            .py_0p5()
            .child(
                div()
                    .w(px(240.))
                    .flex_none()
                    .truncate()
                    .when(modified, |d| d.text_color(p.accent))
                    .child(translated_label(entry))
                    .child(
                        div()
                            .text_size(metrics::fs_tiny())
                            .text_color(theme.muted_foreground)
                            .child(crate::locale::text(entry.group)),
                    ),
            )
            .child(div().flex().flex_1().flex_wrap().gap_1().children(chips).when(recording, |d| {
                d.child(
                    div()
                        .track_focus(&self.recorder)
                        .px_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(theme.ring)
                        .text_size(metrics::fs_small())
                        .child(crate::locale::text("Press a shortcut\u{2026}")),
                )
            }))
            .child(
                Button::new(SharedString::from(format!("keymap-add-{id}")))
                    .label(crate::locale::text("Add Shortcut"))
                    .xsmall()
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| this.record(&add, window, cx))),
            )
            .child(
                Button::new(SharedString::from(format!("keymap-reset-{id}")))
                    .label(crate::locale::text("Reset"))
                    .xsmall()
                    .ghost()
                    .disabled(!modified)
                    .on_click(cx.listener(move |this, _, _, cx| this.reset(&reset, cx))),
            )
            .into_any_element()
    }

    fn conflict_prompt(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = self.conflict.as_ref()?;
        let theme = cx.theme();
        let names: Vec<SharedString> = c.others.iter().filter_map(|o| self.entry(o)).map(translated_label).collect();
        let me = self.entry(&c.action).map(translated_label).unwrap_or_default();
        Some(
            div()
                .debug_selector(|| "keymap-conflict".into())
                .flex()
                .flex_col()
                .gap_2()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(theme.warning)
                .child(crate::locale::messages(
                    "The shortcut {shortcut} is already assigned to {actions}. Assign it to {action} as well, or remove it from the other actions?",
                    &[
                        ("shortcut", display(&c.key).as_str()),
                        ("actions", names.iter().map(|n| n.as_ref()).collect::<Vec<_>>().join(", ").as_str()),
                        ("action", me.as_ref()),
                    ],
                ))
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("keymap-conflict-remove")
                                .label(crate::locale::text("Remove"))
                                .small()
                                .primary()
                                .on_click(cx.listener(|this, _, _, cx| this.resolve(Some(true), cx))),
                        )
                        .child(
                            Button::new("keymap-conflict-leave")
                                .label(crate::locale::text("Leave"))
                                .small()
                                .on_click(cx.listener(|this, _, _, cx| this.resolve(Some(false), cx))),
                        )
                        .child(
                            Button::new("keymap-conflict-cancel")
                                .label(crate::locale::text("Cancel"))
                                .small()
                                .ghost()
                                .on_click(cx.listener(|this, _, _, cx| this.resolve(None, cx))),
                        ),
                )
                .into_any_element(),
        )
    }
}

impl Render for KeymapView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let overrides = self.overrides(cx);
        let base = self.base(cx);
        let query = self.filter.read(cx).value().trim().to_owned();
        let rows: Vec<(usize, Vec<String>, bool)> = self
            .actions
            .iter()
            .enumerate()
            .filter_map(|(i, a)| {
                let keys = keys_of(a, &overrides, &base, cx);
                Self::matches(a, &keys, &query).then(|| (i, keys, overrides.contains_key(&a.id)))
            })
            .collect();
        let count = rows.len();
        let rows: Vec<AnyElement> = rows
            .into_iter()
            .map(|(i, keys, modified)| {
                let entry = KeymapAction {
                    id: self.actions[i].id.clone(),
                    label: self.actions[i].label.clone(),
                    group: self.actions[i].group,
                    action: self.actions[i].action.boxed_clone(),
                };
                self.row(&entry, keys, modified, cx)
            })
            .collect();
        let conflict = self.conflict_prompt(cx);
        div().flex().flex_col().gap_2().w_full().child(Input::new(&self.filter).small()).children(conflict).child(
            div()
                .id("keymap-rows")
                .flex()
                .flex_col()
                .max_h(px(420.))
                .overflow_y_scroll()
                .children(rows)
                .when(count == 0, |d| d.child(crate::locale::text("No actions match the filter"))),
        )
    }
}
