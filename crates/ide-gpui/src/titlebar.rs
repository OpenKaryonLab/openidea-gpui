//! Title bar widgets as the web ones: the project widget (initials avatar, name, popup) and the
//! popup frame shared with the branch and run widgets.

use crate::backend::Backend;
use crate::icons;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use ide_workspace::recent::RecentProject;
use std::path::PathBuf;

const COLORS: [(u32, u32); 9] = [
    (0xe08855, 0xe9806f),
    (0xb08b14, 0xbb7f19),
    (0xa1a359, 0x87aa59),
    (0x3b92b8, 0x6183ec),
    (0x3574f0, 0x7a64f0),
    (0xc84d8f, 0xa956cf),
    (0x955ae0, 0xa84de0),
    (0x24a394, 0x279ccd),
    (0x5fad65, 0x3d968b),
];
const RECENT_SHOWN: usize = 8;
/// Room for the traffic lights that the transparent title bar leaves to the system, in OS points (the lights keep their size under the IDE zoom).
const LIGHTS: Pixels = px(80.);

pub fn window_options(bounds: Bounds<Pixels>) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: None,
        tabbing_identifier: crate::wintabs::tabbing_identifier(),
        #[cfg(target_os = "linux")]
        window_decorations: Some(WindowDecorations::Client),
        // Wayland app id and X11 WM_CLASS: desktops match the window to the desktop entry of that name.
        app_id: cfg!(target_os = "linux").then(|| crate::backend::IDENTITY.to_string()),
        ..gpui_kit::component::TitleBar::window_options()
    }
}

/// The two colours of a project's avatar gradient.
pub fn project_colors(name: &str) -> (Hsla, Hsla) {
    let (a, b) = COLORS[color_slot(name)];
    (rgb(a).into(), rgb(b).into())
}

/// The one bar of a window: draggable, zooms on double click, and leaves room for the traffic lights
/// except in full screen, where there are none. The project colour washes in from the left.
pub fn bar(window: &Window, project: Option<&str>, cx: &App) -> gpui_kit::component::TitleBar {
    let lights = if cfg!(target_os = "macos") && !window.is_fullscreen() { LIGHTS / window.ui_zoom() } else { px(0.) };
    gpui_kit::component::TitleBar::new()
        .w_full()
        .h(metrics::titlebar())
        .pl(lights)
        .pr(px(0.))
        .border_b_0()
        .bg(crate::look::title_background(cx.global::<theme::Setting>(), project, theme::palette(cx)))
}

/// IDEA's avatar initials (`projectInitials` of the web version).
pub fn initials(name: &str) -> String {
    let text = name.trim();
    let camel = {
        let word: String =
            text.chars().skip_while(|c| !c.is_alphabetic()).take_while(|c| c.is_alphanumeric()).collect();
        let mut chars = word.chars();
        match chars.next() {
            None => String::new(),
            Some(first) => {
                let capital = chars.find(|c| c.to_lowercase().next() != Some(*c));
                first.to_uppercase().chain(capital.map(|c| c.to_uppercase().next().unwrap_or(c))).collect()
            }
        }
    };
    if camel.chars().count() == 2 {
        return camel;
    }
    for separators in [&[' '][..], &[','], &['-'], &['_'], &['.'], &['`', '\'', '"']] {
        let words: Vec<&str> = text.split(|c| separators.contains(&c)).filter(|w| !w.is_empty()).collect();
        if let (Some(first), Some(last)) = (words.first(), words.last())
            && words.len() >= 2
        {
            let letter = |w: &str| w.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
            return letter(first) + &letter(last);
        }
    }
    if camel.is_empty() { "?".into() } else { camel }
}

/// The 0-based colour slot of a project name (`projectColorIndex`).
pub fn color_slot(name: &str) -> usize {
    let hash = name.encode_utf16().fold(0i32, |h, c| h.wrapping_mul(31).wrapping_add(i32::from(c)));
    (hash.unsigned_abs() % COLORS.len() as u32) as usize
}

/// A popup under (or above) its button.
pub fn popup_frame(id: &'static str, up: bool, width: Pixels, cx: &App) -> Stateful<Div> {
    popup_surface(id, width, cx)
        .absolute()
        .when(up, |d| d.bottom(metrics::statusbar()).right_0())
        .when(!up, |d| d.top(metrics::toolbar_widget()).left_0())
}

pub(crate) fn popup_surface(id: &'static str, width: Pixels, cx: &App) -> Stateful<Div> {
    let p = theme::palette(cx);
    div()
        .id(id)
        .key_context("TitlePopup")
        .w(width)
        .max_h(px(360.))
        .overflow_y_scroll()
        .occlude()
        .flex()
        .flex_col()
        .p(px(4.))
        .rounded(metrics::POPUP_RADIUS)
        .border_1()
        .border_color(p.border_popup)
        .bg(p.popup)
        .shadow(theme::popup_shadow(theme::is_dark(cx)))
        .text_color(p.fg)
        .text_size(metrics::fs_ui())
}

/// A row of a popup: icon, text, optional detail.
pub fn popup_row(
    id: impl Into<ElementId>,
    icon: Option<&str>,
    text: String,
    detail: Option<String>,
    cx: &App,
) -> Stateful<Div> {
    let p = theme::palette(cx);
    div()
        .id(id)
        .h(px(28.))
        .px(px(8.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .rounded(metrics::control_radius())
        .cursor_pointer()
        .hover(|d| d.bg(p.hover))
        .children(icon.map(|i| icons::icon(i, metrics::ICON, cx)))
        .child(div().flex_1().truncate().child(text))
        .children(detail.map(|d| div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(d)))
}

pub fn popup_rule(cx: &App) -> Div {
    div().h(px(1.)).mx(px(4.)).my(px(4.)).bg(theme::palette(cx).border)
}

/// The avatar of a project: its colour gradient behind the initials.
pub fn avatar(name: &str, size: Pixels, cx: &App) -> Div {
    let p = theme::palette(cx);
    let (a, b) = COLORS[color_slot(name)];
    div()
        .size(size)
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .bg(linear_gradient(135., linear_color_stop(rgb(a), 0.), linear_color_stop(rgb(b), 1.)))
        .text_color(p.on_accent)
        .text_size(metrics::fs_tiny())
        .font_weight(FontWeight::SEMIBOLD)
        .child(initials(name))
}

pub struct ProjectWidget {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    open: bool,
    recent: Vec<RecentProject>,
}

impl ProjectWidget {
    pub fn new(workspace: WeakEntity<Workspace>, backend: Backend) -> Self {
        Self { workspace, backend, open: false, recent: Vec::new() }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        if self.open {
            self.recent = self.backend.recent.list_live();
        }
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }

    fn act(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
    ) {
        self.open = false;
        cx.notify();
        let ws = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            ws.update(cx, |w, cx| run(w, window, cx)).ok();
        });
    }

    fn open_recent(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.act(window, cx, move |w, window, cx| w.open_project(path, None, window, cx));
    }
}

/// The name of a recent project; its path when another one has the same name.
fn recent_label(all: &[RecentProject], r: &RecentProject) -> String {
    if all.iter().filter(|o| o.name == r.name).count() < 2 {
        return r.name.clone();
    }
    let path = r.path.to_path_buf();
    match dirs::home_dir().and_then(|home| Some(path.strip_prefix(home).ok()?.to_path_buf())) {
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

impl Render for ProjectWidget {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let Some((name, root)) = self
            .workspace
            .read_with(cx, |w, _| w.project().map(|p| (p.name.clone(), p.root.display().to_string())))
            .ok()
            .flatten()
        else {
            return div().into_any_element();
        };
        let current = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        let rows: Vec<_> = self
            .recent
            .iter()
            .filter(|r| !r.missing && Some(r.path.to_path_buf()) != current)
            .take(RECENT_SHOWN)
            .enumerate()
            .map(|(i, r)| {
                let path = r.path.to_path_buf();
                popup_row(("project-recent", i), None, recent_label(&self.recent, r), r.branch.clone(), cx)
                    .on_click(cx.listener(move |this, _, window, cx| this.open_recent(path.clone(), window, cx)))
            })
            .collect();
        let has_recent = !rows.is_empty();
        div()
            .relative()
            .child(
                div()
                    .id("project-widget")
                    .debug_selector(|| "project-widget".into())
                    .h(metrics::toolbar_widget())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .rounded(metrics::toolbar_button_radius())
                    .cursor_pointer()
                    .when(self.open, |d| d.bg(p.toolbar_hover))
                    .hover(|d| d.bg(p.toolbar_hover))
                    .child(avatar(&name, px(20.), cx))
                    .child(div().font_weight(FontWeight::MEDIUM).child(name))
                    .child(icons::icon_tinted("chevron-down", px(12.), Some(p.fg_muted), cx))
                    .tooltip(theme::tooltip(root))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
            )
            .when(self.open, |d| {
                d.child(deferred(
                    popup_frame("project-popup", false, px(280.), cx)
                        .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
                        .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, _, cx| this.close(cx)))
                        .children(rows)
                        .when(has_recent, |d| d.child(popup_rule(cx)))
                        .child(popup_row("project-open", Some("folder"), "Open\u{2026}".into(), None, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.act(window, cx, |w, window, cx| w.browse(window, cx))
                            }),
                        ))
                        .child(
                            popup_row("project-new-window", Some("plus"), "New Window".into(), None, cx)
                                .debug_selector(|| "project-new-window".into())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.act(window, cx, |_, window, cx| {
                                        window.defer(cx, |_, cx| {
                                            Workspace::open_new(None, cx);
                                        })
                                    })
                                })),
                        )
                        .child(popup_rule(cx))
                        .child(popup_row("project-close", Some("close"), "Close Project".into(), None, cx).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.act(window, cx, |w, window, cx| w.close_window(window, cx))
                            }),
                        )),
                ))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn initials_follow_the_web_rules() {
        assert_eq!(initials("py-demo"), "PD");
        assert_eq!(initials("MyProject"), "MP");
        assert_eq!(initials("idea"), "I");
        assert_eq!(initials("  "), "?");
    }

    #[test]
    fn the_colour_slot_is_stable_and_in_range() {
        assert_eq!(color_slot("a"), (97 % 9) as usize);
        assert!(color_slot("some long project name") < 9);
    }
}
