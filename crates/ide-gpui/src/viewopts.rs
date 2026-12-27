//! View options of the editors: soft wrap, whitespace, editor font size, and the inline blame and code vision
//! switches.

use crate::theme::metrics;
use crate::workspace::Workspace;
use gpui_kit::component::input::{EditorState, WrappingIndent};
use gpui_kit::{App, Context, Entity, EntityId, Global, Pixels, Window, actions, px};
use ide_core::settings::Settings;
use std::collections::{HashMap, HashSet};
use std::path::Path;

actions!(
    viewopts,
    [
        IncreaseFontSize,
        DecreaseFontSize,
        ResetFontSize,
        ZoomIdeIn,
        ZoomIdeOut,
        ZoomIdeReset,
        ToggleSoftWrap,
        ToggleWhitespaces,
        ToggleInlineBlame,
        ToggleCodeVision,
        ToggleInlayHints
    ]
);

const MIN_ZOOM: i32 = -6;
const MAX_ZOOM: i32 = 36;

/// The most lines `editor.general.verticalScrollOffset` keeps around the caret.
pub const MAX_SCROLL_OFFSET: u32 = 100;

thread_local! {
    static ZOOM: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
    static CHECKS: std::cell::Cell<[bool; 4]> = const { std::cell::Cell::new([false; 4]) };
}

/// Editors whose soft wrap / whitespace the user set from the View menu; settings no longer move them.
#[derive(Default)]
struct Touched {
    wrap: HashSet<EntityId>,
    whitespace: HashSet<EntityId>,
    /// What each editor shows now: soft wrap, whitespace.
    shown: HashMap<EntityId, [bool; 2]>,
}

impl Global for Touched {}

/// The zoom after `step` more points; 0 resets.
pub fn stepped(current: i32, step: i32) -> i32 {
    if step == 0 { 0 } else { (current + step).clamp(MIN_ZOOM, MAX_ZOOM) }
}

/// The IDE zoom steps of the web (`ZOOM_STEPS` in `appearanceRuntime.ts`), in percent.
const IDE_ZOOM_STEPS: [u32; 13] = [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300];

/// The IDE zoom after one step up (`direction` > 0) or down; 0 resets.
pub fn next_ide_zoom(current: u32, direction: i32) -> u32 {
    match direction {
        0 => 100,
        d if d > 0 => IDE_ZOOM_STEPS.iter().copied().find(|&z| z > current).unwrap_or(current),
        _ => IDE_ZOOM_STEPS.iter().rev().copied().find(|&z| z < current).unwrap_or(current),
    }
}

/// Code font size with the editor zoom applied; UI thread only. The IDE zoom scales the whole window.
pub fn code_size() -> Pixels {
    px(zoomed_size(f32::from(metrics::fs_code()), ZOOM.get()))
}

const MIN_CODE_SIZE: f32 = 6.;

fn zoomed_size(base: f32, zoom: i32) -> f32 {
    (base + zoom as f32).max(MIN_CODE_SIZE)
}

fn line_height_for(size: f32, base: f32, height: f32) -> f32 {
    (height * size / base).round().max((size * 1.2).ceil())
}

/// The editor zoom in points over the default size; UI thread only.
pub fn editor_zoom() -> i32 {
    ZOOM.get()
}

pub fn set_editor_zoom(zoom: i32) {
    ZOOM.set(zoom.clamp(MIN_ZOOM, MAX_ZOOM));
}

/// Rows grow with the font, rounded to whole pixels.
pub fn code_line_height() -> Pixels {
    let base = f32::from(metrics::fs_code()).max(MIN_CODE_SIZE);
    px(line_height_for(f32::from(code_size()), base, crate::theme::code_line_height()))
}

/// Wrapped continuation lines keep the indent of the first line when `editor.general.softWrapIndent` is on.
pub fn wrap_indent(settings: &Settings) -> WrappingIndent {
    if settings.editor.general.soft_wrap_indent { WrappingIndent::Same } else { WrappingIndent::None }
}

/// Settings changed: editors the user did not toggle take wrap and whitespace from them again.
pub fn reapply(
    state: &Entity<EditorState>,
    path: &Path,
    plain: bool,
    settings: &Settings,
    window: &mut Window,
    cx: &mut App,
) {
    let id = state.entity_id();
    let touched = cx.default_global::<Touched>();
    let (wrap, whitespace) = (touched.wrap.contains(&id), touched.whitespace.contains(&id));
    let shown = touched.shown.entry(id).or_default();
    if !wrap {
        shown[0] = !plain && soft_wrap(settings, path);
    }
    if !whitespace {
        shown[1] = settings.editor.show_whitespace;
    }
    let [on_wrap, on_whitespace] = *shown;
    state.update(cx, |s, cx| {
        s.set_soft_wrap(on_wrap, window, cx);
        s.set_show_whitespaces(on_whitespace, window, cx);
        s.set_wrapping_indent(wrap_indent(settings), window, cx);
        let offset = settings.editor.general.vertical_scroll_offset.min(MAX_SCROLL_OFFSET) as usize;
        s.set_cursor_surrounding_lines((offset > 0).then_some(offset), window, cx);
        s.set_fold_end_arrows(settings.editor.folding.show_bottom_arrows, cx);
    });
}

/// Soft wrap and whitespace of an editor that has its own settings for them.
pub fn own(state: &Entity<EditorState>, on: [bool; 2], window: &mut Window, cx: &mut App) {
    let (id, touched) = (state.entity_id(), cx.default_global::<Touched>());
    touched.wrap.insert(id);
    touched.whitespace.insert(id);
    touched.shown.insert(id, on);
    state.update(cx, |s, cx| {
        s.set_soft_wrap(on[0], window, cx);
        s.set_show_whitespaces(on[1], window, cx);
    });
}

/// Soft wrap and whitespace of the editor, as last applied.
pub fn shown(state: &Entity<EditorState>, cx: &mut App) -> [bool; 2] {
    cx.default_global::<Touched>().shown.get(&state.entity_id()).copied().unwrap_or_default()
}

/// Keeps the View and Git menu check marks in step with the focused editor: soft wrap, whitespace, inline blame,
/// code vision.
pub fn sync_menu(checks: [bool; 4], cx: &mut App) {
    if CHECKS.replace(checks) != checks {
        cx.set_menus(crate::menus::menus());
    }
}

pub fn checks() -> [bool; 4] {
    CHECKS.get()
}

/// `*` and `?` match, case does not matter, as the web's file patterns do.
fn glob(pattern: &[char], name: &[char]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some(('*', rest)) => (0..=name.len()).any(|n| glob(rest, &name[n..])),
        Some((c, rest)) => {
            name.split_first().is_some_and(|(n, tail)| (*c == '?' || c.eq_ignore_ascii_case(n)) && glob(rest, tail))
        }
    }
}

/// Whether the file name matches one of the `;` or `,` separated patterns.
pub fn matches_patterns(patterns: &str, name: &str) -> bool {
    let name: Vec<char> = name.chars().collect();
    patterns
        .split([';', ','])
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .any(|p| glob(&p.chars().collect::<Vec<_>>(), &name))
}

/// Soft wrap of a new editor: `editor.softWrap` and the file patterns, as the web does.
pub fn soft_wrap(settings: &Settings, path: &Path) -> bool {
    let files = &settings.editor.general.soft_wrap_files;
    let name = path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
    settings.editor.soft_wrap && matches_patterns(if files.is_empty() { "*" } else { files }, &name)
}

/// What a settings file (TOML, nested or dotted keys) sets the dotted `key` to itself.
fn value_at(text: &str, key: &str) -> Option<toml::Value> {
    let table = text.parse::<toml::Table>().ok()?;
    let (path, last) = key.rsplit_once('.').unwrap_or(("", key));
    let mut at = &table;
    for k in path.split('.').filter(|k| !k.is_empty()) {
        at = at.get(k)?.as_table()?;
    }
    at.get(last).cloned()
}

/// Whether a settings file sets the boolean at the dotted `key` itself.
fn sets_bool(text: &str, key: &str) -> bool {
    value_at(text, key).is_some_and(|v| v.is_bool())
}

/// The layer that sets the effective setting `key`, as `sets` tells of a file: the project's, else the user's.
fn layer(backend: &crate::backend::Backend, sets: impl Fn(&str) -> bool) -> ide_workspace::SettingsScope {
    use ide_workspace::SettingsScope::{Global, Project};
    let project = backend.host.project(&backend.window).ok();
    let text = project.and_then(|p| std::fs::read_to_string(p.settings.file(Project)?).ok());
    if text.is_some_and(|t| sets(&t)) { Project } else { Global }
}

/// The layer a view's own option writes the setting `key` to: the project's when that sets it, else the user's.
pub fn layer_of(backend: &crate::backend::Backend, key: &str) -> ide_workspace::SettingsScope {
    layer(backend, |text| value_at(text, key).is_some())
}

impl Workspace {
    /// The layer that sets the effective boolean setting `key`: the project's, else the user's.
    fn scope_of(&self, key: &str) -> ide_workspace::SettingsScope {
        layer(self.backend(), |text| sets_bool(text, key))
    }
}

impl Workspace {
    /// View › Appearance › Zoom IDE: stores `appearance.zoom` as the web does.
    pub fn zoom_ide(&mut self, direction: i32, window: &mut Window, cx: &mut Context<Self>) {
        let mut setting = cx.global::<crate::theme::Setting>().clone();
        setting.zoom = next_ide_zoom(setting.zoom, direction);
        let zoom = setting.zoom.to_string();
        crate::theme::set_setting(setting, window.appearance() == gpui_kit::WindowAppearance::Dark, cx);
        crate::theme::store(self.backend(), cx, move |host, w| async move {
            use ide_workspace::SettingsScope::Global;
            ide_host::ops::project::settings_set(&host, &w, Global, "appearance.zoom".into(), zoom).map(drop)
        });
        crate::theme::apply_zoom(window);
        cx.refresh_windows();
    }

    pub fn zoom_editors(&mut self, step: i32, cx: &mut Context<Self>) {
        ZOOM.set(stepped(ZOOM.get(), step));
        cx.refresh_windows();
    }

    pub fn toggle_soft_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.active_editor(cx) {
            let state = view.read(cx).state.clone();
            let touched = cx.default_global::<Touched>();
            touched.wrap.insert(state.entity_id());
            let on = {
                let shown = touched.shown.entry(state.entity_id()).or_default();
                shown[0] = !shown[0];
                shown[0]
            };
            state.update(cx, |s, cx| s.set_soft_wrap(on, window, cx));
            cx.notify();
        }
    }

    pub fn toggle_whitespaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(view) = self.active_editor(cx) {
            let state = view.read(cx).state.clone();
            let touched = cx.default_global::<Touched>();
            touched.whitespace.insert(state.entity_id());
            let on = {
                let shown = touched.shown.entry(state.entity_id()).or_default();
                shown[1] = !shown[1];
                shown[1]
            };
            state.update(cx, |s, cx| s.set_show_whitespaces(on, window, cx));
            cx.notify();
        }
    }

    /// View › Code Vision: flips the effective `editor.inlay.codeVision` in the layer that sets it (the project's,
    /// else the user's); editors follow the settings event.
    pub fn toggle_code_vision(&mut self, cx: &mut Context<Self>) {
        let (host, window) = (&self.backend().host, &self.backend().window);
        let on = !crate::backend::effective_settings(host, window).editor.inlay.code_vision;
        let scope = self.scope_of("editor.inlay.codeVision");
        self.backend()
            .call(cx, move |host, w| async move {
                ide_host::ops::project::settings_set(&host, &w, scope, "editor.inlay.codeVision".into(), on.to_string())
                    .map(drop)
            })
            .detach();
    }

    /// Toggle Inlay Hints Globally: flips the effective `editor.inlayHints`, as `toggle_code_vision` does its setting.
    pub fn toggle_inlay_hints(&mut self, cx: &mut Context<Self>) {
        let (host, window) = (&self.backend().host, &self.backend().window);
        let on = !ide_host::ops::project::settings_get(host, window).editor.inlay_hints;
        let scope = self.scope_of("editor.inlayHints");
        self.backend()
            .call(cx, move |host, w| async move {
                ide_host::ops::project::settings_set(&host, &w, scope, "editor.inlayHints".into(), on.to_string())
                    .map(drop)
            })
            .detach();
    }

    /// Flips the effective `vcs.git.inlineBlame` in the layer that sets it (the project's, else the user's); editors follow the settings event.
    pub fn toggle_inline_blame(&mut self, cx: &mut Context<Self>) {
        let (host, window) = (&self.backend().host, &self.backend().window);
        let on = !crate::backend::effective_settings(host, window).vcs.git.inline_blame;
        let scope = self.scope_of("vcs.git.inlineBlame");
        self.backend()
            .call(cx, move |host, w| async move {
                ide_host::ops::project::settings_set(&host, &w, scope, "vcs.git.inlineBlame".into(), on.to_string())
                    .map(drop)
            })
            .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ide_zoom_walks_the_web_steps_and_stops_at_the_ends() {
        assert_eq!(next_ide_zoom(100, 1), 110);
        assert_eq!(next_ide_zoom(100, -1), 90);
        assert_eq!(next_ide_zoom(300, 1), 300);
        assert_eq!(next_ide_zoom(50, -1), 50);
        assert_eq!(next_ide_zoom(120, 1), 125);
        assert_eq!(next_ide_zoom(175, 0), 100);
    }

    #[test]
    fn default_patterns_wrap_prose_only() {
        let files = "*.md; *.txt; *.rst; *.adoc";
        assert!(matches_patterns(files, "README.md"));
        assert!(matches_patterns(files, "notes.TXT"));
        assert!(!matches_patterns(files, "main.rs"));
        assert!(!matches_patterns(files, "md"));
        assert!(matches_patterns("a?c.*,x", "abc.rs"));
        assert!(!matches_patterns("", "a.md"));
    }

    #[test]
    fn inline_blame_is_found_by_its_exact_key() {
        assert!(sets_bool("[vcs.git]\ninlineBlame = false\n", "vcs.git.inlineBlame"));
        assert!(sets_bool("vcs.git.inlineBlame = true\n", "vcs.git.inlineBlame"));
        assert!(!sets_bool("[vcs.git]\ninlineBlameClickable = true\n", "vcs.git.inlineBlame"));
        assert!(!sets_bool("not toml [", "vcs.git.inlineBlame"));
    }

    #[test]
    fn fractional_editor_sizes_survive_zoom_without_changing_the_base_row_height() {
        let base = 13.333;
        assert_eq!(zoomed_size(base, 0), base);
        assert_eq!(zoomed_size(base, 1), base + 1.);
        assert_eq!(zoomed_size(base, -1), base - 1.);
        assert_eq!(line_height_for(zoomed_size(base, 0), base, 22.), 22.);
        assert_eq!(line_height_for(zoomed_size(base, 1), base, 22.), 24.);
    }

    #[test]
    fn rows_follow_the_effective_font_size_and_never_collapse() {
        assert_eq!(line_height_for(13., 13., 22.), 22.);
        assert!(line_height_for(48., 48., 22.) > 48.);
        assert_eq!(line_height_for(15., 15., 19.), 19.);
        assert_eq!(line_height_for(13., 13., 19.), 19.);
        assert_eq!(line_height_for(26., 13., 19.), 38.);
        assert_eq!(zoomed_size(6., -6), MIN_CODE_SIZE);
        assert!(line_height_for(zoomed_size(6., -6), 13., 22.) >= 10.);
    }

    #[test]
    fn zoom_is_clamped_and_resets() {
        assert_eq!(stepped(0, 1), 1);
        assert_eq!(stepped(MAX_ZOOM, 1), MAX_ZOOM);
        assert_eq!(stepped(MIN_ZOOM, -1), MIN_ZOOM);
        assert_eq!(stepped(5, 0), 0);
    }

    #[test]
    fn soft_wrap_follows_settings_and_name() {
        let mut s = Settings::default();
        assert!(!soft_wrap(&s, Path::new("/p/a.rs")));
        assert!(soft_wrap(&s, Path::new("/p/a.md")));
        s.editor.soft_wrap = false;
        assert!(!soft_wrap(&s, Path::new("/p/a.md")));
    }
}
