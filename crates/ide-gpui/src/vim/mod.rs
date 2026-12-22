//! Vim mode, after IntelliJ's IdeaVim (web: `features/vim`): Tools › Vim turns it on for every editor, the mode
//! shows in the status bar and `~/.openideavimrc` / `~/.ideavimrc` mappings apply. It is an IDE-level option kept
//! in `vim.json` of the data folder, as the web keeps it in local storage.

pub mod actions;
pub mod engine;
pub mod objects;
pub mod rc;
pub mod text;

use crate::backend::Backend;
use crate::workspace::Workspace;
use engine::{Mode, Vim};
use gpui_kit::component::input::EditorState;
use gpui_kit::*;
use std::path::{Path, PathBuf};

actions!(vim, [ToggleVim, ReloadRc]);

#[derive(Default)]
struct State {
    on: bool,
    engine: Vim,
    rc: Option<PathBuf>,
    loaded: bool,
    focused: Option<WeakEntity<EditorState>>,
    _intercept: Option<Subscription>,
}

impl Global for State {}

struct RcHome(PathBuf);

impl Global for RcHome {}

/// Reads `.ideavimrc` from `home` instead of the user's home folder (tests).
pub fn set_rc_home(home: PathBuf, cx: &mut App) {
    cx.set_global(RcHome(home));
}

fn rc_home(cx: &App) -> Option<PathBuf> {
    cx.try_global::<RcHome>().map(|h| h.0.clone()).or_else(dirs::home_dir)
}

fn file(cx: &App) -> PathBuf {
    Backend::data_dir(cx).join("vim.json")
}

/// Starts listening to keys and reads whether Vim is on; once per app.
pub fn install(cx: &mut App) {
    if cx.has_global::<State>() {
        return;
    }
    let on = std::fs::read_to_string(file(cx))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|v| v.get("enabled")?.as_bool())
        .unwrap_or(false);
    let intercept = cx.intercept_keystrokes(on_key);
    cx.set_global(State { on, _intercept: Some(intercept), ..Default::default() });
    SHOWN_ON.set(on);
    if on && let Some(home) = rc_home(cx) {
        load_rc(&home, cx);
    }
}

thread_local! {
    static SHOWN_ON: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether Vim is on, for the menu check mark; UI thread only.
pub fn shown_on() -> bool {
    SHOWN_ON.get()
}

pub fn enabled(cx: &App) -> bool {
    cx.try_global::<State>().is_some_and(|s| s.on)
}

/// The mode for the status bar, `None` while Vim is off.
pub fn status(cx: &App) -> Option<String> {
    cx.try_global::<State>().filter(|s| s.on).map(|s| s.engine.status())
}

pub fn mode(cx: &App) -> Option<Mode> {
    cx.try_global::<State>().filter(|s| s.on).map(|s| s.engine.mode)
}

/// The rc file read last.
pub fn rc_path(cx: &App) -> Option<PathBuf> {
    cx.try_global::<State>().and_then(|s| s.rc.clone())
}

/// Reads the rc file of `home` and installs its mappings; how many lines were ignored.
pub fn load_rc(home: &Path, cx: &mut App) -> usize {
    install(cx);
    let found = rc::read(home);
    let parsed = found.as_ref().map(|(_, t)| rc::parse(t)).unwrap_or_default();
    // Only the command's name: the rest of a line may hold a token (`let g:token = …`).
    for (line, text) in &parsed.ignored {
        let command = text.split_whitespace().next().unwrap_or_default();
        let command: String = command.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
        tracing::info!("vimrc line {line} ignored: unsupported command {command:?}");
    }
    let state = cx.global_mut::<State>();
    state.engine.set_maps(parsed.maps);
    state.rc = found.map(|(p, _)| p);
    state.loaded = true;
    parsed.ignored.len()
}

/// Turns Vim on or off everywhere and remembers it.
pub fn set_enabled(on: bool, cx: &mut App) {
    install(cx);
    let load = on && !cx.global::<State>().loaded;
    let state = cx.global_mut::<State>();
    state.on = on;
    state.engine.reset();
    SHOWN_ON.set(on);
    let path = file(cx);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    if let Err(e) = std::fs::write(&path, serde_json::json!({ "enabled": on }).to_string()) {
        tracing::warn!("cannot save the Vim setting: {e}");
    }
    if load && let Some(home) = rc_home(cx) {
        load_rc(&home, cx);
    }
    cx.set_menus(crate::menus::menus());
    cx.refresh_windows();
}

/// The key as Vim names it; `None` for keys Vim leaves to the IDE (shortcuts with Cmd, Alt and most Ctrl keys).
pub fn key_name(k: &Keystroke) -> Option<String> {
    let m = &k.modifiers;
    if m.platform || m.alt || m.function {
        return None;
    }
    if m.control {
        return match k.key.as_str() {
            "r" => Some("<C-r>".into()),
            "c" => Some("<C-c>".into()),
            "[" => Some("<Esc>".into()),
            _ => None,
        };
    }
    Some(match k.key.as_str() {
        "escape" => "<Esc>".into(),
        "enter" => "<CR>".into(),
        "backspace" => "<BS>".into(),
        "left" => "<Left>".into(),
        "right" => "<Right>".into(),
        "up" => "<Up>".into(),
        "down" => "<Down>".into(),
        "space" => " ".into(),
        key => match &k.key_char {
            Some(c) if c.chars().count() == 1 => c.clone(),
            _ if key.chars().count() == 1 => {
                if m.shift {
                    key.to_uppercase()
                } else {
                    key.to_owned()
                }
            }
            _ => return None,
        },
    })
}

/// The name of a Ctrl or Alt key while Vim wants it: `<C-w>` and the key after it, and keys that are mapped.
fn chord(k: &Keystroke, vim: &Vim) -> Option<String> {
    let m = &k.modifiers;
    if m.platform || m.function || m.control == m.alt || k.key.chars().count() != 1 {
        return None;
    }
    let name = format!("<{}-{}>", if m.alt { "A" } else { "C" }, k.key.to_lowercase());
    let command = vim.mode != Mode::Insert && !vim.typing_command_line();
    let window = m.control && command && (name == "<C-w>" || vim.window_pending());
    (window || vim.mapped_key(&name)).then_some(name)
}

fn apply(out: &engine::Outcome, state: &Entity<EditorState>, window: &mut Window, cx: &mut App) {
    state.update(cx, |s, cx| {
        let after = out.selection.clone().map_or_else(Vec::new, |(r, rev)| vec![(r, rev)]);
        match &out.edit {
            Some((range, with)) => s.edit_atomic(&[(range.clone(), with.clone())], &after, window, cx),
            None => {
                if let Some((r, rev)) = out.selection.clone() {
                    s.set_selected_range_with_direction(r, rev, cx);
                }
            }
        }
    });
}

/// Writes the keys held for an Insert mode mapping into `state`.
fn flush(state: &Entity<EditorState>, window: &mut Window, cx: &mut App) {
    let (text, selection) = {
        let s = state.read(cx);
        (s.text().to_string(), s.selected_range())
    };
    if let Some(out) = cx.global_mut::<State>().engine.flush(&text, selection) {
        apply(&out, state, window, cx);
    }
}

fn on_key(event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
    if !enabled(cx) {
        return;
    }
    let Some(ws) = Workspace::of_window(window, cx) else { return };
    let Some(view) = ws.read(cx).active_editor(cx) else { return };
    if view.read(cx).rename_active() {
        return;
    }
    let state = view.read(cx).state.clone();
    if !state.read(cx).focus_handle(cx).is_focused(window) {
        return;
    }
    let weak = state.downgrade();
    if let Some(was) = cx.global_mut::<State>().focused.replace(weak.clone()).filter(|was| *was != weak) {
        if let Some(was) = was.upgrade() {
            flush(&was, window, cx);
        }
        cx.global_mut::<State>().engine.leave_editor();
    }
    let Some(key) = key_name(&event.keystroke).or_else(|| chord(&event.keystroke, &cx.global::<State>().engine)) else {
        flush(&state, window, cx);
        return;
    };
    let vim = &cx.global::<State>().engine;
    // Typing in Insert mode stays with the editor, unless it may start an Insert mode mapping.
    if vim.mode == Mode::Insert && key.chars().count() == 1 && !vim.has_insert_maps() {
        return;
    }
    let (text, selection, reversed) = {
        let s = state.read(cx);
        (std::rc::Rc::new(s.text().to_string()), s.selected_range(), s.is_selection_reversed())
    };
    let out = cx.global_mut::<State>().engine.key_shared(&key, text, selection, reversed);
    if !out.handled && out.edit.is_none() {
        return;
    }
    if out.handled {
        cx.stop_propagation();
    }
    apply(&out, &state, window, cx);
    if let Some((undo, times)) = out.history {
        for _ in 0..times.min(1000) {
            let action: Box<dyn Action> =
                if undo { Box::new(gpui_kit::base::input::Undo) } else { Box::new(gpui_kit::base::input::Redo) };
            window.dispatch_action(action, cx);
        }
        let state = state.clone();
        window.defer(cx, move |_, cx| {
            state.update(cx, |s, cx| {
                let text = s.text().to_string();
                let at = text::clamp_normal(&text, s.selected_range().start);
                s.set_selected_range(at..at, cx);
            })
        });
    }
    if let Some(id) = out.action {
        run_action(&id, &ws, window, cx);
    }
    let bar = ws.read(cx).status_bar().clone();
    bar.update(cx, |_, cx| cx.notify());
    view.update(cx, |_, cx| cx.notify());
}

/// Runs an IdeaVim action id (`SaveAll`, `GotoDeclaration`…), an action of the Keymap page by its id or an action of
/// this app by its name (`ide::Save`); or a window command or `:actionlist` of the engine.
fn run_action(id: &str, ws: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    if let Some(command) = id.strip_prefix(engine::WINDOW_COMMAND) {
        let mut chars = command.chars();
        let Some(key) = chars.next() else { return };
        let count = chars.as_str().parse().unwrap_or(1);
        return run_window_command(key, count, ws, window, cx);
    }
    if let Some(pattern) = id.strip_prefix(engine::ACTION_LIST) {
        return actions::show_list(ws, pattern, window, cx);
    }
    match actions::resolve(id, cx) {
        Some(action) => window.dispatch_action(action, cx),
        None => tracing::info!("vimrc: unknown action {id}"),
    }
}

fn run_window_command(key: char, count: usize, ws: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    let action: Box<dyn Action> = match key {
        'v' => Box::new(crate::workspace::SplitRight),
        's' => Box::new(crate::workspace::SplitDown),
        'c' => Box::new(crate::workspace::Unsplit),
        'o' => Box::new(crate::workspace::UnsplitAll),
        'q' => Box::new(crate::workspace::CloseTab),
        _ => {
            let editors = ws.read(cx).editors().clone();
            editors.update(cx, |a, cx| a.window_command(key, count, cx));
            return;
        }
    };
    window.dispatch_action(action, cx);
}

/// Draws the block caret of Normal mode over the character at the caret; nothing in other modes or while off.
pub fn tick(view: &mut crate::editor::DocView, cx: &mut Context<crate::editor::DocView>) {
    let block = (mode(cx) == Some(Mode::Normal))
        .then(|| {
            let s = view.state.read(cx);
            let at = s.selected_range().start;
            use gpui_kit::component::input::RopeExt as _;
            let next = s.text().char_at(at).filter(|c| *c != '\n').map(|c| at + c.len_utf8());
            next.filter(|_| s.selected_range().is_empty()).map(|end| at..end)
        })
        .flatten();
    if view.decor.vim_seen.as_ref() == Some(&block) {
        return;
    }
    let color = crate::theme::palette(cx).caret.opacity(0.35);
    let ranges = block.clone().map_or_else(Vec::new, |r| {
        vec![
            gpui_kit::component::input::RangeDecoration::new(r)
                .with_style(gpui_kit::component::input::RangeDecorationStyle::Fill)
                .with_color(color),
        ]
    });
    view.decor.vim_block.set(ranges, cx);
    view.decor.vim_seen = Some(block);
}

/// The block caret drawn now (tests).
pub fn block(view: &crate::editor::DocView, cx: &App) -> Vec<std::ops::Range<usize>> {
    view.decor.vim_block.get_ranges(cx)
}

impl Workspace {
    /// Tools › Vim.
    pub fn toggle_vim(&mut self, cx: &mut Context<Self>) {
        set_enabled(!enabled(cx), cx);
        let text = if enabled(cx) { "Vim mode on" } else { "Vim mode off" };
        self.notify(crate::prompt::Level::Info, text, cx);
    }

    /// Tools › Reload .ideavimrc.
    pub fn reload_vimrc(&mut self, cx: &mut Context<Self>) {
        let Some(home) = rc_home(cx) else { return };
        let ignored = load_rc(&home, cx);
        let text = match rc_path(cx) {
            Some(path) if ignored > 0 => format!("Vim: {} reloaded, {ignored} lines ignored", path.display()),
            Some(path) => format!("Vim: {} reloaded", path.display()),
            None => "Vim: no ~/.openideavimrc or ~/.ideavimrc".to_owned(),
        };
        self.notify(crate::prompt::Level::Info, text, cx);
    }
}
