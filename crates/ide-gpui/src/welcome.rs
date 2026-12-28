//! The view shown when no project is open: open a folder or pick a recent project.

use crate::backend::Backend;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_workspace::RecentProject;
use std::path::PathBuf;

pub enum WelcomeEvent {
    Browse,
    Remote,
    NewPythonProject,
    /// Clone Repository: Get from Version Control.
    Clone,
    Open(PathBuf),
    TrustedLocations,
    NewProject,
}

impl EventEmitter<WelcomeEvent> for Welcome {}

pub struct Welcome {
    backend: Backend,
    recent: Vec<RecentProject>,
}

impl Welcome {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let mut this = Self { backend, recent: Vec::new() };
        this.refresh(cx);
        this
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.recent = self.backend.recent.list_live();
        cx.notify();
    }
}

impl Render for Welcome {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let rows = self.recent.iter().enumerate().map(|(i, project)| {
            let path = project.path.to_path_buf();
            div()
                .id(("recent", i))
                .px_3()
                .h(px(40.))
                .flex()
                .flex_col()
                .justify_center()
                .rounded(metrics::TAB_RADIUS)
                .when(project.missing, |d| d.opacity(0.5))
                .when(!project.missing, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                .child(div().font_weight(FontWeight::MEDIUM).text_color(p.fg).child(project.name.clone()))
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(format!(
                    "{}{}",
                    path.display(),
                    project.branch.as_deref().map(|b| format!("  \u{2022} {b}")).unwrap_or_default()
                )))
                .when(!project.missing, |d| {
                    d.on_click(cx.listener(move |_, _, _, cx| cx.emit(WelcomeEvent::Open(path.clone()))))
                })
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(18.))
            .bg(p.island)
            .text_color(p.fg)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(crate::look::product_icon(px(24.)))
                    .child(
                        div()
                            .text_size(px(15.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.fg_strong)
                            .child(crate::commands::PRODUCT),
                    )
                    .child(
                        div()
                            .font_family(theme::CODE_FONT)
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_faint)
                            .child(env!("CARGO_PKG_VERSION")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        Button::new("welcome-new-project")
                            .debug_selector(|| "welcome-new-project".into())
                            .label("New Project\u{2026}")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(WelcomeEvent::NewProject))),
                    )
                    .child(
                        Button::new("open-folder")
                            .primary()
                            .label("Open\u{2026}")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(WelcomeEvent::Browse))),
                    )
                    .child(
                        Button::new("new-python-project")
                            .label("New Python Project\u{2026}")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(WelcomeEvent::NewPythonProject))),
                    )
                    .child(
                        Button::new("remote-development")
                            .debug_selector(|| "remote-development".into())
                            .label("Remote Development\u{2026}")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(WelcomeEvent::Remote))),
                    )
                    .child(
                        Button::new("clone-repository")
                            .label("Clone Repository\u{2026}")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(WelcomeEvent::Clone))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(10.))
                    .text_color(p.fg_faint)
                    .child("Open a folder")
                    .child(div().font_family(theme::CODE_FONT).text_size(metrics::fs_small()).child("\u{2318}O")),
            )
            .child(
                div()
                    .w(px(520.))
                    .max_h(px(320.))
                    .flex()
                    .flex_col()
                    .when(!self.recent.is_empty(), |d| {
                        d.child(div().text_color(p.fg_secondary).px_3().pb_1().child("Recent projects"))
                    })
                    .children(rows),
            )
            .child(
                div()
                    .id("welcome-trusted-locations")
                    .debug_selector(|| "welcome-trusted-locations".into())
                    .cursor_pointer()
                    .text_color(p.link)
                    .hover(|d| d.underline())
                    .child("Trusted Locations\u{2026}")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(WelcomeEvent::TrustedLocations))),
            )
    }
}
