use super::*;
use crate::theme;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Editor, Input};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;

fn button(id: &'static str, label: &'static str, busy: bool) -> Button {
    Button::new(id).small().label(label).disabled(busy).debug_selector(move || id.into())
}

impl RemoteWindow {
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
                    .child(div().text_lg().font_weight(FontWeight::MEDIUM).child("Connect over SSH"))
                    .child("Host")
                    .child(Input::new(&self.host).disabled(!ready))
                    .when(!self.hosts.is_empty(), |d| {
                        d.child(div().id("ssh-hosts").max_h(px(100.)).overflow_y_scroll().children(hosts))
                    })
                    .child(
                        Checkbox::new("ssh-password")
                            .label("Use password authentication")
                            .checked(self.password)
                            .on_click(cx.listener(move |this, on: &bool, window, cx| {
                                if ready {
                                    this.change_auth(*on, window, cx);
                                }
                            })),
                    )
                    .child(if self.password { "Password" } else { "Key passphrase (optional)" })
                    .child(Input::new(&self.secret).disabled(!ready))
                    .child("Remote folder")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.path).disabled(!ready)))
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

    fn workspace(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = *theme::palette(cx);
        let busy = self.busy || self.live.is_none();
        let rows = self.files.iter().enumerate().map(|(i, file)| {
            let path = ide_core::ipc_path::to_ipc(&file.path.0);
            let dir = file.kind == ide_vfs::EntryKind::Dir;
            let label = if dir { format!("▸  {}", file.name) } else { format!("   {}", file.name) };
            div()
                .id(("remote-file", i))
                .py_1()
                .px_2()
                .cursor_pointer()
                .child(label)
                .hover(|d| d.bg(palette.hover))
                .when(self.document.as_ref().is_some_and(|doc| doc.path == path), |d| d.bg(palette.selected))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if dir {
                        this.read_folder(path.clone(), window, cx);
                    } else {
                        this.read_document(path.clone(), window, cx);
                    }
                }))
        });
        let parent = self
            .live
            .as_ref()
            .filter(|live| self.folder != live.server.root)
            .and_then(|_| ide_ssh::sftp::parent(&self.folder))
            .map(String::from);
        let browser = div()
            .w(px(270.))
            .h_full()
            .flex()
            .flex_col()
            .bg(palette.island)
            .p_2()
            .gap_2()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(button("remote-up", "Up", busy || parent.is_none()).on_click(cx.listener(
                        move |this, _, window, cx| {
                            if let Some(folder) = &parent {
                                this.read_folder(folder.clone(), window, cx);
                            }
                        },
                    )))
                    .child(button("remote-refresh", "Refresh", busy).on_click(
                        cx.listener(|this, _, window, cx| this.read_folder(this.folder.clone(), window, cx)),
                    )),
            )
            .child(div().whitespace_normal().child(self.folder.clone()))
            .child(div().id("remote-tree").flex_1().min_h_0().overflow_y_scroll().children(rows));
        let mut editor = div().h_full().flex_1().min_w_0().flex().flex_col().bg(palette.island).p_2().gap_2();
        if let Some(doc) = &self.document {
            editor = editor
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(
                            button("remote-save", "Save", busy)
                                .primary()
                                .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                        )
                        .child(div().flex_1().truncate().child(doc.path.clone())),
                )
                .child(div().flex_1().min_h_0().child(Editor::new(&doc.editor).h(relative(1.)).bordered(false)));
        } else {
            editor = editor.items_center().justify_center().child("Select a file in the remote project.");
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().truncate().child(self.target.as_ref().map(Target::label).unwrap_or_default()))
                    .when(self.reauthenticate, |d| {
                        let password = matches!(&self.target, Some(Target::Ssh(ssh)) if ssh.uses_password());
                        d.child(if password { "Password" } else { "Key passphrase" })
                            .child(div().w(px(200.)).child(Input::new(&self.secret).disabled(self.busy)))
                    })
                    .when(self.live.is_none(), |d| {
                        d.child(
                            button(
                                "remote-reconnect",
                                "Reconnect",
                                self.busy || self.pending_key.is_some() || self.pending_trust.is_some(),
                            )
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| this.reconnect(window, cx))),
                        )
                    })
                    .child(
                        button("remote-ports", "Ports", busy)
                            .on_click(cx.listener(|this, _, window, cx| this.list_ports(window, cx))),
                    ),
            )
            .child(div().flex().gap_1().flex_1().min_h_0().child(browser).child(editor))
            .when(self.show_ports && self.live.is_some(), |d| d.child(self.ports_panel(cx)))
            .when(self.confirm_discard, |d| {
                d.child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child("This draft has unsaved changes.")
                        .child(button("remote-keep", "Keep Editing", false).on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_discard = false;
                            cx.notify();
                        })))
                        .child(button("remote-discard", "Discard Draft", self.busy).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.release_recovered(cx);
                                this.document = None;
                                this.confirm_discard = false;
                                cx.notify();
                            },
                        ))),
                )
            })
            .into_any_element()
    }

    fn ports_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut ports = self.ports.clone();
        if let Some(live) = &self.live {
            ports.extend(live.tunnels.keys().cloned());
        }
        let rows = ports.iter().cloned().enumerate().map(|(i, port)| {
            let tunnel = self.live.as_ref().and_then(|l| l.tunnels.get(&port));
            let label = tunnel.map_or_else(|| port.label(), |t| format!("{} → 127.0.0.1:{}", port.label(), t.port()));
            div().flex().items_center().gap_2().child(div().w(px(250.)).child(label)).child(
                Button::new(("forward-port", i))
                    .small()
                    .disabled(self.busy)
                    .label(if tunnel.is_some() { "Stop Forwarding" } else { "Forward" })
                    .on_click(cx.listener(move |this, _, window, cx| this.forward(port.clone(), window, cx))),
            )
        });
        div()
            .bg(theme::palette(cx).island)
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child("Listening ports")
                    .child(
                        button("ports-refresh", "Refresh", self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.list_ports(window, cx))),
                    )
                    .child(button("ports-hide", "Hide", false).on_click(cx.listener(|this, _, _, cx| {
                        this.show_ports = false;
                        cx.notify();
                    }))),
            )
            .child(div().id("remote-port-rows").max_h(px(140.)).overflow_y_scroll().children(rows))
            .into_any_element()
    }
}

impl Render for RemoteWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *theme::palette(cx);
        let project = if self.target.is_some() { self.workspace(cx) } else { self.credentials(cx) };
        div()
            .size_full()
            .bg(palette.frame)
            .text_color(palette.fg)
            .text_sm()
            .flex()
            .flex_col()
            .p_2()
            .gap_2()
            .key_context("Workspace")
            .on_action(cx.listener(|this, _: &crate::workspace::SaveAll, window, cx| this.save(window, cx)))
            .child(project)
            .child(div().whitespace_normal().child(self.status.clone()))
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
