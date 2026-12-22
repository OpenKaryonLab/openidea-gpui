//! Sync Output: what the build tool printed during the last reload, below the tree of the Maven and Gradle windows.

use crate::icons;
use crate::theme::{self, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use std::collections::VecDeque;
use std::ops::Range;

/// Lines kept; the oldest go first.
pub const MAX_LINES: usize = 10_000;

pub struct SyncOutput {
    lines: VecDeque<SharedString>,
    open: bool,
    scroll: UniformListScrollHandle,
}

impl SyncOutput {
    pub fn new() -> Self {
        Self { lines: VecDeque::new(), open: false, scroll: UniformListScrollHandle::new() }
    }

    pub fn lines(&self) -> Vec<String> {
        self.lines.iter().map(|l| l.to_string()).collect()
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Another reload starts.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.lines.clear();
        cx.notify();
    }

    pub fn push(&mut self, line: String, cx: &mut Context<Self>) {
        let line = ide_core::output_encoding::strip_ansi(&line);
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line.into());
        self.scroll.scroll_to_item(self.lines.len() - 1, ScrollStrategy::Bottom);
        cx.notify();
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        cx.notify();
    }
}

impl Default for SyncOutput {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for SyncOutput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div();
        }
        let p = *theme::palette(cx);
        let button = |id: &'static str, icon: &'static str, tip: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.toolbar_hover))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip))
        };
        let header = div()
            .flex_none()
            .h(px(28.))
            .pl_2()
            .pr_1()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .child(div().flex_1().text_color(p.fg_muted).child("Sync Output"))
            .child(button("sync-output-copy", "copy", "Copy Output").on_click(cx.listener(|this, _, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(this.lines().join("\n")));
            })))
            .child(button("sync-output-hide", "close", "Hide").on_click(cx.listener(|this, _, _, cx| this.toggle(cx))));
        let list = uniform_list(
            "sync-output-lines",
            self.lines.len(),
            cx.processor(|this, range: Range<usize>, _, _| {
                range
                    .filter_map(|i| this.lines.get(i))
                    .map(|line| div().px_2().whitespace_nowrap().child(line.clone()))
                    .collect::<Vec<_>>()
            }),
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0();
        div()
            .debug_selector(|| "sync-output".into())
            .flex_none()
            .h(px(200.))
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(metrics::fs_small())
                    .child(list),
            )
    }
}
