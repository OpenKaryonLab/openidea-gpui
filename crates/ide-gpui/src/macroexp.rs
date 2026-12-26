//! Expand Macro Recursively (Rust): rust-analyzer's expansion of the macro call or derive at the caret, shown in a
//! popup below it with the code coloured, Copy and Open in Scratch File. The close button, Escape or a move of the
//! caret closes it; a place without a macro says so instead.

use crate::editor::DocView;
use crate::prompt::Level;
use crate::syntax::LineStyles;
use crate::theme;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::*;
use ide_lsp::types::ExpandedMacro;
use std::path::PathBuf;

/// The expansion on screen.
pub struct Shown {
    pub name: String,
    pub text: String,
    styles: Vec<LineStyles>,
    /// The text length and caret it was asked at: anything else closes it.
    at: (usize, usize),
}

#[derive(Default)]
pub struct MacroPopup {
    pub shown: Option<Shown>,
}

impl MacroPopup {
    pub fn close(&mut self) -> bool {
        self.shown.take().is_some()
    }
}

/// The popup's title, as rust-analyzer's own clients write it.
pub fn title(name: &str) -> String {
    format!("Recursive expansion of {name} macro")
}

/// The scratch file's name for a macro: `vec!` → `vec`.
pub fn scratch_stem(name: &str) -> String {
    let stem: String = name.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect();
    let stem = stem.trim_matches('_');
    if stem.is_empty() { "macro".into() } else { stem.into() }
}

/// Asks rust-analyzer for the expansion at the caret.
pub fn expand(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    let at = {
        let s = view.state.read(cx);
        (s.text().len(), s.cursor())
    };
    view.ask(
        |host, w, id, doc, pos| async move { ide_host::ops::lsp::lsp_expand_macro(&host, &w, id, doc, pos).await },
        move |this, found: Option<ExpandedMacro>, _, cx| {
            let Some(found) = found else {
                this.macros.close();
                return this.say(Level::Info, "No macro to expand at the caret".into(), cx);
            };
            let lines: Vec<String> = found.expansion.lines().map(str::to_owned).collect();
            let styles = crate::syntax::line_styles("rust", &lines, cx);
            this.macros.shown = Some(Shown { name: found.name, text: found.expansion, styles, at });
            cx.notify();
        },
        window,
        cx,
    );
}

/// Copy: the expansion goes to the clipboard.
pub fn copy(view: &DocView, cx: &mut App) {
    if let Some(shown) = &view.macros.shown {
        cx.write_to_clipboard(ClipboardItem::new_string(shown.text.clone()));
    }
}

/// Open in Scratch File: the expansion becomes a new `.rs` scratch file, opened in an editor.
pub fn open_in_scratch(view: &mut DocView, cx: &mut Context<DocView>) {
    let Some(shown) = view.macros.shown.take() else { return };
    cx.notify();
    let stem = scratch_stem(&shown.name);
    let text = format!("// {}\n\n{}\n", title(&shown.name), shown.text.trim_end());
    let intel = view.intel.clone();
    let task = view.backend.call(cx, move |host, w| async move {
        let dir = ide_host::ops::fs::fs_scratches_dir(&host).await?.into_path_buf();
        let mut last = None;
        for n in 1..100 {
            let name = if n == 1 { format!("expanded_{stem}.rs") } else { format!("expanded_{stem}_{n}.rs") };
            let path = dir.join(name);
            if path.exists() {
                continue;
            }
            let bytes = ide_core::IpcBytes(text.clone().into_bytes());
            match ide_host::ops::fs::fs_create_file_bytes(&host, &w, path.clone(), bytes).await {
                Ok(()) => return Ok(path),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| ide_core::IdeError::invalid("No free scratch file name")))
    });
    cx.spawn(async move |this, cx| {
        let result: ide_core::IdeResult<PathBuf> = task.await;
        this.update(cx, |this, cx| match result {
            Ok(path) => intel.update(cx, |i, cx| i.open(path, None, cx)),
            Err(e) => this.say(Level::Error, e.message, cx),
        })
        .ok();
    })
    .detach();
}

/// The popup below the caret it was asked at; a caret moved or a text edited since closes it.
pub fn view(view: &mut DocView, cx: &mut Context<DocView>) -> Option<AnyElement> {
    let now = {
        let s = view.state.read(cx);
        (s.text().len(), s.cursor())
    };
    if view.macros.shown.as_ref().is_some_and(|s| s.at != now) {
        view.macros.close();
    }
    let shown = view.macros.shown.as_ref()?;
    let p = theme::palette(cx);
    let caret = view.state.read(cx).range_to_bounds(&(shown.at.1..shown.at.1))?;
    let lines = shown.text.lines().enumerate().map(|(n, l)| {
        let styles = shown.styles.get(n).cloned().unwrap_or_default();
        div().child(StyledText::new(l.to_owned()).with_highlights(styles))
    });
    let header = div()
        .flex()
        .items_center()
        .gap_2()
        .pb_1()
        .mb_1()
        .border_b_1()
        .border_color(p.border)
        .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(title(&shown.name)))
        .child(
            div().debug_selector(|| "macro-copy".into()).child(
                Button::new("macro-copy")
                    .ghost()
                    .xsmall()
                    .label("Copy")
                    .on_click(cx.listener(|this, _, _, cx| copy(this, cx))),
            ),
        )
        .child(
            div().debug_selector(|| "macro-scratch".into()).child(
                Button::new("macro-scratch")
                    .ghost()
                    .xsmall()
                    .label("Open in Scratch File")
                    .on_click(cx.listener(|this, _, _, cx| open_in_scratch(this, cx))),
            ),
        )
        .child(
            div()
                .id("macro-close")
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::metrics::control_radius())
                .hover(|d| d.bg(p.toolbar_hover))
                .tooltip(theme::tooltip("Close"))
                .child(crate::icons::icon("close", px(12.), cx))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.macros.close();
                    cx.notify();
                })),
        );
    let panel = div()
        .id("macro-expansion")
        .debug_selector(|| "macro-expansion".into())
        .w(px(560.))
        .max_h(px(360.))
        .flex()
        .flex_col()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(p.border_popup)
        .bg(p.popup)
        .text_color(p.fg)
        .text_size(px(13.))
        .occlude()
        .child(header)
        .child(
            div()
                .id("macro-expansion-code")
                .flex_1()
                .min_h_0()
                .overflow_scroll()
                .font_family(theme::CODE_FONT)
                .text_size(px(12.))
                .whitespace_nowrap()
                .children(lines),
        );
    Some(
        deferred(
            anchored()
                .position(point(caret.origin.x, caret.origin.y + caret.size.height + px(4.)))
                .anchor(Anchor::TopLeft)
                .snap_to_window_with_margin(px(8.))
                .child(panel),
        )
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{scratch_stem, title};

    #[test]
    fn the_title_and_the_scratch_file_name_the_macro() {
        assert_eq!(title("vec!"), "Recursive expansion of vec! macro");
        assert_eq!(scratch_stem("vec!"), "vec");
        assert_eq!(scratch_stem("Debug"), "Debug");
        assert_eq!(scratch_stem("!"), "macro");
    }
}
