//! The Ports tool window: what listens on the project's machine and what of it this machine reaches.

use super::session::RemoteSession;
use crate::icons;
use crate::locale;
use crate::theme::{self, metrics};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::time::Duration;

/// How often the list is read again while the tool window shows.
const REFRESH: Duration = Duration::from_secs(3);

pub struct PortsPanel {
    session: Option<Entity<RemoteSession>>,
    focus: FocusHandle,
    /// The next reading, scheduled by a render: a hidden tool window asks nothing.
    refresh: Option<Task<()>>,
    subscription: Option<Subscription>,
}

impl PortsPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self { session: None, focus: cx.focus_handle(), refresh: None, subscription: None }
    }

    pub fn set_session(&mut self, session: Entity<RemoteSession>, cx: &mut Context<Self>) {
        self.subscription = Some(cx.observe(&session, |_, _, cx| cx.notify()));
        self.session = Some(session);
        cx.notify();
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone().filter(|_| self.refresh.is_none()) else { return };
        cx.defer(move |cx| session.update(cx, |s, cx| s.list_ports(cx)));
        self.refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REFRESH).await;
            this.update(cx, |this, cx| {
                this.refresh = None;
                cx.notify();
            })
            .ok();
        }));
    }
}

impl Focusable for PortsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PortsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.schedule(cx);
        let p = *theme::palette(cx);
        let panel = div()
            .id("ports-panel")
            .key_context("PortsPanel")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .text_color(p.fg);
        let centered = |text: &str| {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .px_2()
                .text_color(p.fg_muted)
                .child(locale::text(text))
        };
        let Some(session) = self.session.clone() else {
            return panel.child(centered("Ports are listed for a project opened over SSH or in a dev container."));
        };
        let state = session.read(cx);
        if !state.is_connected() {
            return panel.child(centered("Not connected"));
        }
        let (ports, error) = (state.ports(), state.ports_error().map(str::to_owned));
        let host = state.label();
        let empty = ports.is_empty() && error.is_none();
        let rows: Vec<AnyElement> = ports
            .into_iter()
            .map(|row| {
                let label = row.port.label();
                let id = |what: &str| SharedString::from(format!("port-{what}-{label}"));
                let button = |what: &'static str, text: &str| {
                    let selector = id(what);
                    Button::new(id(what)).small().label(locale::text(text)).debug_selector(move || selector.to_string())
                };
                let (port, target) = (row.port.clone(), session.clone());
                let action = match row.local {
                    Some(_) => button("stop", "Stop Forwarding").on_click(move |_, _, cx| {
                        target.update(cx, |s, cx| s.stop_forwarding(&port, cx));
                    }),
                    None => button("forward", "Forward Port").on_click(move |_, _, cx| {
                        target.update(cx, |s, cx| s.forward(port.clone(), cx));
                    }),
                };
                let selector = id("row");
                div()
                    .id(id("row"))
                    .debug_selector(move || selector.to_string())
                    .min_h(px(28.))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .hover(|d| d.bg(p.hover))
                    .child(div().w(px(120.)).flex_none().truncate().child(label.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(match row.local {
                        Some(local) => format!("127.0.0.1:{local}"),
                        None if row.listening => locale::text("Not forwarded").to_string(),
                        None => locale::text("Closed").to_string(),
                    }))
                    .when_some(row.local, |d, local| {
                        d.child(
                            button("open", "Open in Browser")
                                .on_click(move |_, _, cx| cx.open_url(&format!("http://127.0.0.1:{local}"))),
                        )
                    })
                    .child(action)
                    .into_any_element()
            })
            .collect();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(locale::message(
                "Ports open on {host}",
                "host",
                &host,
            )))
            .child(
                div()
                    .id("ports-refresh")
                    .debug_selector(|| "ports-refresh".into())
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(metrics::control_radius())
                    .hover(|d| d.bg(p.toolbar_hover))
                    .tooltip(theme::tooltip("Refresh"))
                    .child(icons::icon("refresh", px(16.), cx))
                    .on_click(move |_, _, cx| session.update(cx, |s, cx| s.list_ports(cx))),
            );
        panel
            .child(header)
            .when_some(error, |d, e| d.child(div().px_2().py_1().text_color(p.danger).child(e)))
            .when(empty, |d| d.child(centered("No open ports")))
            .child(
                div()
                    .id("ports-rows")
                    .debug_selector(|| "ports-rows".into())
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
    }
}
