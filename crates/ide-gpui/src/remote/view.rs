use super::*;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::component::select::Select;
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
            .id("remote-connect-dialog")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.fg_strong)
                    .child(locale::text(if self.wsl { "Open a WSL Folder" } else { "Connect over SSH" })),
            )
            .when(self.distros.is_some(), |d| {
                d.child(
                    div().debug_selector(|| "remote-through".into()).child(
                        RadioGroup::horizontal("remote-through")
                            .child(Radio::new("remote-through-ssh").label("SSH"))
                            .child(Radio::new("remote-through-wsl").label("WSL"))
                            .selected_index(Some(usize::from(self.wsl)))
                            .disabled(!ready)
                            .on_click(
                                cx.listener(|this, ix: &usize, window, cx| this.choose_wsl(*ix == 1, window, cx)),
                            ),
                    ),
                )
            })
            .map(|d| match self.distros.as_ref().filter(|_| self.wsl) {
                Some(distros) => d.child(locale::text("WSL distribution")).child(
                    div().debug_selector(|| "remote-distro".into()).child(Select::new(distros).disabled(!ready)),
                ),
                None => d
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
                    .child(field("remote-secret", &self.secret, ready)),
            })
            .child(locale::text("Remote folder"))
            .child(
                div().flex().items_center().gap_2().child(field("remote-path", &self.path, ready).flex_1()).child(
                    button("remote-browse", "Browse", !ready)
                        .on_click(cx.listener(|this, _, window, cx| this.begin(Action::Browse, window, cx))),
                ),
            )
            .when(!self.folders.is_empty(), |d| {
                d.child(
                    div()
                        .id("ssh-folders")
                        .debug_selector(|| "remote-folders".into())
                        .max_h(px(130.))
                        .overflow_y_scroll()
                        .children(folders),
                )
            })
            .into_any_element()
    }
}

impl Render for ConnectWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *theme::palette(cx);
        let form = if self.container {
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.fg_strong)
                .child(locale::text("Reopen in Container"))
                .into_any_element()
        } else {
            self.credentials(cx)
        };
        let footer: Vec<Button> = if self.pending_key.is_some() {
            vec![
                button("reject-key", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
                    this.pending_key = None;
                    this.status.clear();
                    cx.notify();
                })),
                button("accept-key", "Trust Host Key and Retry", false)
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.trust_key(window, cx))),
            ]
        } else if self.pending_trust.is_some() {
            vec![
                button("reject-remote", "Cancel", false)
                    .on_click(cx.listener(|this, _, window, cx| this.trust_project(false, window, cx))),
                button("accept-remote", "Trust and Open", false)
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.trust_project(true, window, cx))),
            ]
        } else if self.pending_rebuild.is_some() {
            vec![
                button("remote-open-existing", "Open Existing Container", false)
                    .on_click(cx.listener(|this, _, window, cx| this.rebuild(false, window, cx))),
                button("remote-rebuild", "Rebuild", false)
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.rebuild(true, window, cx))),
            ]
        } else if let Some(target) = self.failed.clone() {
            vec![button("remote-retry", "Try Again", self.busy).primary().on_click(
                cx.listener(move |this, _, window, cx| this.attempt(target.clone(), Action::Connect, window, cx)),
            )]
        } else if self.container {
            Vec::new()
        } else {
            let mut footer = vec![
                button("remote-test", "Test Connection", self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.begin(Action::Test, window, cx))),
                button("remote-connect", "Connect", self.busy)
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.begin(Action::Connect, window, cx))),
            ];
            if self.wsl {
                footer.remove(0);
            }
            footer
        };
        div()
            .size_full()
            .bg(palette.dialog)
            .text_color(palette.fg)
            .text_size(metrics::fs_ui())
            .flex()
            .flex_col()
            .p_5()
            .gap_3()
            .key_context("RemoteConnect")
            .capture_key_down(|event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    window.remove_window();
                }
            })
            .child(form)
            .when(!self.status.is_empty(), |d| {
                d.child(
                    div()
                        .id("remote-status")
                        .debug_selector(|| "remote-status".into())
                        .flex_none()
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .whitespace_normal()
                        .child(self.status.clone()),
                )
            })
            .when(self.container, |d| d.child(div().flex_1()))
            .child(div().flex_none().flex().justify_end().gap_2().children(footer))
    }
}
