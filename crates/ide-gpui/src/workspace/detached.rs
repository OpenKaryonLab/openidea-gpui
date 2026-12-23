//! The Terminal is rendered by exactly one window. Its PTY, tabs, scrollback and subscriptions
//! remain owned by the project. A normal top-level platform window minimizes independently.
use super::*;

struct DetachedTerminal {
    panel: Entity<TermPanel>,
}

impl Render for DetachedTerminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *theme::palette(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.frame)
            .text_color(palette.fg)
            .text_sm()
            .key_context("Workspace")
            .on_action(cx.listener(|_, _: &crate::menus::DockTerminal, window, _| window.remove_window()))
            .on_action(cx.listener(|this, _: &crate::menus::ViewTerminal, window, cx| {
                focus(&this.panel, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py_1()
                    .child(crate::locale::text("Terminal"))
                    .child(
                        Button::new("terminal-dock")
                            .small()
                            .label(crate::locale::text("Dock Terminal"))
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.panel.clone()))
    }
}

fn focus(panel: &Entity<TermPanel>, window: &mut Window, cx: &mut App) {
    if let Some(view) = panel.read(cx).active_view() {
        window.focus(&view.focus_handle(cx), cx);
    }
}

impl Workspace {
    pub fn detached_terminal(&self) -> Option<AnyWindowHandle> {
        self.detached_terminal
    }

    pub(super) fn watch_terminal(&mut self, owner: AnyWindowHandle, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        self._subscriptions.push(cx.on_window_closed(move |cx, closed| {
            let this = this.clone();
            cx.defer(move |cx| {
                if owner.window_id() == closed {
                    this.update(cx, |w, cx| w.close_detached_terminal(cx)).ok();
                } else if this
                    .read_with(cx, |w, _| w.detached_terminal.is_some_and(|h| h.window_id() == closed))
                    .unwrap_or(false)
                {
                    Workspace::update_in_window(&this, cx, |w, window, cx| {
                        w.detached_terminal = None;
                        window.activate_window();
                        w.open_tool(ToolId::Terminal, window, cx);
                    });
                }
            });
        }));
    }

    pub(super) fn focus_detached_terminal(&self, tool: ToolId, cx: &mut App) -> bool {
        let Some(handle) = self.detached_terminal.filter(|_| tool == ToolId::Terminal) else { return false };
        let panel = self.term.clone();
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    focus(&panel, window, cx);
                })
                .ok();
        });
        true
    }

    pub fn detach_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_detached_terminal(ToolId::Terminal, cx) {
            return;
        }
        let Some(project) = self.project.as_ref() else { return };
        let root = project.root.clone();
        if self.bottom == Some(ToolId::Terminal) {
            self.bottom = None;
        }
        if self.maximized == Some(ToolId::Terminal) {
            self.maximized = None;
        }
        self.options_menu = None;
        self.schedule_session_save(cx);
        window.focus(&self.focus, cx);
        let (this, panel) = (cx.weak_entity(), self.term.clone());
        // A first render can read its workspace to start the initial tab. Release the workspace
        // borrow first. Recheck the owner in case a second request arrived in this frame.
        window.defer(cx, move |window, cx| {
            if !this
                .read_with(cx, |w, _| w.detached_terminal.is_none() && w.project().is_some_and(|p| p.root == root))
                .unwrap_or(false)
            {
                return;
            }
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(100.), px(100.)),
                    size(px(960.), px(580.)),
                ))),
                app_id: cfg!(target_os = "linux").then(|| crate::backend::IDENTITY.to_string()),
                ..Default::default()
            };
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title(&format!("Terminal — {}", root.display()));
                focus(&panel, window, cx);
                cx.new(|_| DetachedTerminal { panel })
            });
            this.update(cx, |w, cx| {
                match opened {
                    Ok((handle, _)) => {
                        w.detached_terminal = Some(handle);
                        if w.bottom == Some(ToolId::Terminal) {
                            w.bottom = None;
                        }
                    }
                    Err(e) => {
                        w.open_tool(ToolId::Terminal, window, cx);
                        w.notify(Level::Error, format!("Cannot detach Terminal. {e}"), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// Called by the project window. Closing the child from the platform or its Dock button
    /// instead runs watch_terminal. Both paths restore focus to the same terminal.
    pub fn dock_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_detached_terminal(cx);
        self.open_tool(ToolId::Terminal, window, cx);
    }

    pub(super) fn close_detached_terminal(&mut self, cx: &mut App) {
        if let Some(handle) = self.detached_terminal.take() {
            handle.update(cx, |_, window, _| window.remove_window()).ok();
        }
    }

    pub(crate) fn in_terminal_window(
        &self,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut TermPanel, &mut Window, &mut Context<TermPanel>) + 'static,
    ) {
        let panel = self.term.clone();
        if let Some(handle) = self.detached_terminal {
            cx.defer(move |cx| {
                handle.update(cx, |_, window, cx| panel.update(cx, |t, cx| f(t, window, cx))).ok();
            });
        } else {
            window.defer(cx, move |window, cx| panel.update(cx, |t, cx| f(t, window, cx)));
        }
    }
}
