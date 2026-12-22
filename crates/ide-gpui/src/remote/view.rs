use super::*;
use crate::theme;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;

fn button(id: &'static str, label: &'static str, busy: bool) -> Button {
    Button::new(id).small().label(locale::text(label)).disabled(busy).debug_selector(move || id.into())
}

fn field(id: &'static str, input: &Entity<InputState>, ready: bool) -> Div {
    div().debug_selector(move || id.into()).child(Input::new(input).disabled(!ready))
}

impl ConnectWindow {
    fn credentials(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = *theme::palette(cx);
        let ready = !self.busy && self.pending_key.is_none() && self.pending_trust.is_none();
        let hosts =
            self.hosts.iter().enumerate().map(|(i, name)| {
                let name = name.clone();
                div()
                    .id(("ssh-host", i))
                    .py_1()
                    .px_2()
                    .cursor_pointer()
                    .child(name.clone())
                    .hover(|d| d.bg(palette.hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if ready {
                            this.host.update(cx, |s, cx| s.set_value(name.clone(), window, cx));
                            this.password =
                                this.local.host.ssh.configs().iter().any(|c| {
                                    c.label() == name && c.auth == ide_core::remote_settings::SshAuth::Password
                                });
                            this.secret.update(cx, |s, cx| s.set_value("", window, cx));
                            this.folders.clear();
                            cx.notify();
                        }
                    }))
            });
        let folders = self.folders.iter().enumerate().map(|(i, name)| {
            let name = name.clone();
            div()
                .id(("ssh-folder", i))
                .py_1()
                .px_2()
                .cursor_pointer()
                .child(name.clone())
                .hover(|d| d.bg(palette.hover))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if ready {
                        this.path.update(cx, |s, cx| s.set_value(name.clone(), window, cx));
                    }
                }))
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id("remote-connect-dialog")
                    .max_h_full()
                    .overflow_y_scroll()
                    .p_5()
                    .bg(palette.island)
                    .rounded_lg()
                    .w(px(540.))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_lg().font_weight(FontWeight::MEDIUM).child(locale::text("Connect over SSH")))
                    .child(locale::text("Host"))
                    .child(field("remote-host", &self.host, ready))
                    .when(!self.hosts.is_empty(), |d| {
                        d.child(div().id("ssh-hosts").max_h(px(100.)).overflow_y_scroll().children(hosts))
                    })
                    .child(
                        div().debug_selector(|| "ssh-password".into()).child(
                            Checkbox::new("ssh-password")
                                .label(locale::text("Use password authentication"))
                                .checked(self.password)
                                .on_click(cx.listener(move |this, on: &bool, window, cx| {
                                    if ready {
                                        this.change_auth(*on, window, cx);
                                    }
                                })),
                        ),
                    )
                    .child(locale::text(if self.password { "Password" } else { "Key passphrase (optional)" }))
                    .child(field("remote-secret", &self.secret, ready))
                    .child(locale::text("Remote folder"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(field("remote-path", &self.path, ready).flex_1())
                            .child(
                                button("remote-browse", "Browse", !ready).on_click(
                                    cx.listener(|this, _, window, cx| this.begin(Action::Browse, window, cx)),
                                ),
                            ),
                    )
                    .when(!self.folders.is_empty(), |d| {
                        d.child(div().id("ssh-folders").max_h(px(130.)).overflow_y_scroll().children(folders))
                    })
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .justify_end()
                            .child(
                                button("remote-test", "Test Connection", !ready)
                                    .on_click(cx.listener(|this, _, window, cx| this.begin(Action::Test, window, cx))),
                            )
                            .child(
                                button("remote-connect", "Connect", !ready).primary().on_click(
                                    cx.listener(|this, _, window, cx| this.begin(Action::Connect, window, cx)),
                                ),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for ConnectWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *theme::palette(cx);
        let form = if self.container { div().flex_1().into_any_element() } else { self.credentials(cx) };
        div()
            .size_full()
            .bg(palette.frame)
            .text_color(palette.fg)
            .text_sm()
            .flex()
            .flex_col()
            .p_2()
            .gap_2()
            .key_context("RemoteConnect")
            .child(form)
            .child(div().debug_selector(|| "remote-status".into()).whitespace_normal().child(self.status.clone()))
            .when_some(self.failed.clone(), |d, target| {
                d.child(div().flex().child(button("remote-retry", "Try Again", self.busy).on_click(
                    cx.listener(move |this, _, window, cx| this.attempt(target.clone(), Action::Connect, window, cx)),
                )))
            })
            .when(self.pending_key.is_some(), |d| {
                d.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button("reject-key", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
                            this.pending_key = None;
                            this.status.clear();
                            cx.notify();
                        })))
                        .child(
                            button("accept-key", "Trust Host Key and Retry", false)
                                .on_click(cx.listener(|this, _, window, cx| this.trust_key(window, cx))),
                        ),
                )
            })
            .when(self.pending_trust.is_some(), |d| {
                d.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            button("reject-remote", "Cancel", false)
                                .on_click(cx.listener(|this, _, window, cx| this.trust_project(false, window, cx))),
                        )
                        .child(
                            button("accept-remote", "Trust and Open", false)
                                .on_click(cx.listener(|this, _, window, cx| this.trust_project(true, window, cx))),
                        ),
                )
            })
    }
}
