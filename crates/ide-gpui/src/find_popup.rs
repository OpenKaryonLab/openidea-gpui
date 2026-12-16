//! The Find in Files dialog (Cmd+Shift+F, Replace in Files Cmd+Shift+R): a search panel in a modal
//! frame that searches while typing; "Open in Find Window" moves the search to the tool window.
//! Web source: `src/features/search/find/FindInFiles.tsx`.

use crate::backend::Backend;
use crate::lsp::Intel;
use crate::prompt::Overlay;
use crate::quick::QuickClose;
use crate::search::{PanelEvent, SearchPanel};
use crate::theme::{self, metrics};
use gpui_kit::component::button::Button;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::*;
use std::path::PathBuf;

actions!(find_popup, [ReplaceInFiles]);

pub enum PopupEvent {
    OpenInWindow,
}

pub struct FindPopup {
    panel: Entity<SearchPanel>,
    open: bool,
    pinned: bool,
    restore: Option<FocusHandle>,
    _subscription: Subscription,
}

impl EventEmitter<PopupEvent> for FindPopup {}

impl FindPopup {
    pub fn new(
        overlay: Entity<Overlay>,
        backend: Backend,
        intel: Entity<Intel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let panel = cx.new(|cx| {
            let mut p = SearchPanel::new(overlay, backend, intel, window, cx);
            p.set_popup(true);
            p
        });
        let subscription = cx.subscribe_in(&panel, window, |this, _, _: &PanelEvent, window, cx| {
            if !this.pinned {
                this.close(window, cx)
            }
        });
        Self { panel, open: false, pinned: false, restore: None, _subscription: subscription }
    }

    pub fn panel(&self) -> &Entity<SearchPanel> {
        &self.panel
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned
    }

    pub fn set_pinned(&mut self, pinned: bool, cx: &mut Context<Self>) {
        self.pinned = pinned;
        cx.notify();
    }

    pub fn show(
        &mut self,
        replacing: bool,
        active: Option<PathBuf>,
        open_files: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.restore = window.focused(cx).filter(|_| !self.open);
        self.open = true;
        self.panel.update(cx, |p, cx| {
            p.set_replacing(replacing);
            p.set_context(active, open_files);
            p.focus_query(cx);
        });
        cx.notify();
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        self.panel.update(cx, |p, _| p.cancel());
        if let Some(handle) = self.restore.take() {
            window.focus(&handle, cx);
        }
        cx.notify();
    }
}

impl Render for FindPopup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let p = *theme::palette(cx);
        div()
            .key_context("FindPopup")
            .on_action(cx.listener(|this, _: &QuickClose, window, cx| this.close(window, cx)))
            .absolute()
            .top(px(50.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                        if !this.pinned {
                            this.close(window, cx)
                        }
                    }))
                    .w(px(720.))
                    .h(px(620.))
                    .flex()
                    .flex_col()
                    .rounded(metrics::POPUP_RADIUS)
                    .border_1()
                    .border_color(p.border_popup)
                    .bg(p.popup)
                    .text_color(p.fg)
                    .shadow_lg()
                    .child(div().flex_1().min_h_0().child(self.panel.clone()))
                    .child(
                        div()
                            .p_1()
                            .flex()
                            .flex_row()
                            .gap_1()
                            .justify_end()
                            .child(
                                Button::new("pin-window")
                                    .ghost()
                                    .small()
                                    .selected(self.pinned)
                                    .label(crate::locale::text("Pin Window"))
                                    .on_click(cx.listener(|this, _, _, cx| this.set_pinned(!this.pinned, cx))),
                            )
                            .child(
                                Button::new("open-in-window")
                                    .small()
                                    .label(crate::locale::text("Open in Find Window"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close(window, cx);
                                        cx.emit(PopupEvent::OpenInWindow);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}
