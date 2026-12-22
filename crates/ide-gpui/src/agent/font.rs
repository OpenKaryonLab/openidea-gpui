//! The text size and fonts of a conversation (`fontZoom.ts`): the chat font settings, and a zoom of the panel's own.

use super::AgentPanel;
use crate::theme::metrics;
use crate::viewopts::{DecreaseFontSize, IncreaseFontSize, ResetFontSize, stepped};
use gpui_kit::component::text::TextViewStyle;
use gpui_kit::*;

const MIN_SIZE: f32 = 6.;

fn family(name: &str, fallback: &str) -> Font {
    let mut font = font(name.to_owned());
    if !fallback.trim().is_empty() {
        font.fallbacks = Some(FontFallbacks::from_fonts(vec![fallback.trim().to_owned()]));
    }
    font
}

impl AgentPanel {
    /// The size of messages and of the composer's text.
    pub fn chat_size(&self) -> Pixels {
        let base =
            if self.display.chat_use_ui_font { metrics::fs_ui() } else { px(self.display.chat_font_size as f32) };
        (base + px(self.zoom as f32)).max(px(MIN_SIZE))
    }

    pub(super) fn chat_text(&self, element: Div) -> Div {
        let element = element.text_size(self.chat_size());
        let d = &self.display;
        if d.chat_use_ui_font { element } else { element.font(family(&d.chat_font_family, &d.chat_font_fallback)) }
    }

    /// Code blocks in replies.
    pub(super) fn reply_style(&self) -> TextViewStyle {
        let d = &self.display;
        let mut block = StyleRefinement::default();
        if d.code_use_default_font {
            if self.zoom != 0 {
                block = block.text_size((metrics::fs_small() + px(self.zoom as f32)).max(px(MIN_SIZE)));
            }
        } else {
            let size = (px(d.code_font_size as f32) + px(self.zoom as f32)).max(px(MIN_SIZE));
            block = block.text_size(size).font(family(&d.code_font_family, &d.code_font_fallback));
        }
        TextViewStyle::default().code_block(block)
    }

    /// Makes this conversation's text larger or smaller; 0 goes back to the size in the settings.
    pub fn zoom_text(&mut self, step: i32, cx: &mut Context<Self>) {
        let next = stepped(self.zoom, step);
        if next != self.zoom {
            self.zoom = next;
            self.rows.0 = None;
            cx.notify();
        }
    }

    /// The font size actions, for the panel instead of the editors while it has the focus.
    pub(super) fn zoomable(element: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        element
            .on_action(cx.listener(|this, _: &IncreaseFontSize, _, cx| this.zoom_text(1, cx)))
            .on_action(cx.listener(|this, _: &DecreaseFontSize, _, cx| this.zoom_text(-1, cx)))
            .on_action(cx.listener(|this, _: &ResetFontSize, _, cx| this.zoom_text(0, cx)))
    }
}
