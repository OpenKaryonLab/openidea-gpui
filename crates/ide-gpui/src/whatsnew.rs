//! What's New (`features/whats-new`): the release notes of the running version in an editor tab, opened from
//! Help › What's New and once on the first start after an update.

use crate::backend::Backend;
use crate::theme::{self, metrics};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::*;
use ide_workspace::SettingsScope;

actions!(help, [WhatsNew, About]);

pub fn about(window: &mut Window, cx: &mut App) {
    use crate::locale::text;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::button::Button;

    window.open_dialog(cx, |d, _, _| {
        d.title(text("About KaryoForge"))
            .w(px(450.))
            .child(crate::look::product_icon(px(48.)))
            .child(div().child(crate::commands::version()))
            .child(div().child(text("Based on Pecnikas/openidea-gpui, derived from l0ng-ai/OpenIDEA.")))
            .child(div().child("Apache License 2.0"))
            .child(
                Button::new("about-repository")
                    .label(text("Source code and notices"))
                    .on_click(|_, _, cx| cx.open_url("https://github.com/OpenKaryon/karyoforge")),
            )
    });
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const NOTES: &str = include_str!("../notes/whats_new.md");

/// The key of the editor tab: one per version.
pub fn tab_key(version: &str) -> String {
    format!("whats-new:{version}")
}

/// The notes of `version` (its `## <version>` section), or every note when it has none.
pub fn notes_for(version: &str) -> &'static str {
    let heading = format!("## {version}");
    let Some(start) = NOTES.lines().position(|l| l.trim() == heading) else { return NOTES };
    let lines: Vec<&str> = NOTES.lines().collect();
    let end = lines[start + 1..].iter().position(|l| l.starts_with("## ")).map_or(lines.len(), |n| start + 1 + n);
    let (from, to) = (offset_of(&lines, start + 1), offset_of(&lines, end));
    NOTES[from..to].trim()
}

fn offset_of(lines: &[&str], index: usize) -> usize {
    lines[..index].iter().map(|l| l.len() + 1).sum::<usize>().min(NOTES.len())
}

/// Whether this start opens the page: the version changed since the last start, there was a last start, and
/// the page was not switched off.
pub fn show_on_start(last_run: &str, current: &str, enabled: bool) -> bool {
    enabled && !last_run.is_empty() && last_run != current
}

/// Records this start's version and tells whether the page opens (see [`show_on_start`]).
pub fn check_after_update(host: &ide_host::Host) -> bool {
    let general = host.global_settings.effective().general;
    if general.last_run_version == VERSION {
        return false;
    }
    host.global_settings.set(SettingsScope::Global, "general.lastRunVersion", serde_json::json!(VERSION)).ok();
    show_on_start(&general.last_run_version, VERSION, general.show_whats_new_after_update)
}

#[derive(Debug, PartialEq)]
pub enum Block<'a> {
    Heading(u8, &'a str),
    Bullet(&'a str),
    Text(&'a str),
}

/// The few markdown forms the notes use: `#` headings, `-` bullets and paragraphs.
pub fn blocks(text: &str) -> Vec<Block<'_>> {
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let t = l.trim();
            let hashes = t.chars().take_while(|c| *c == '#').count();
            if hashes > 0 && t[hashes..].starts_with(' ') {
                Block::Heading(hashes as u8, t[hashes..].trim())
            } else if let Some(rest) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
                Block::Bullet(rest)
            } else {
                Block::Text(t)
            }
        })
        .collect()
}

/// Text without the backticks of inline code.
fn plain(text: &str) -> String {
    text.replace('`', "")
}

pub struct WhatsNewPage {
    backend: Backend,
    version: String,
    show_after_update: bool,
}

impl WhatsNewPage {
    pub fn new(backend: Backend, version: String) -> Self {
        let show = backend.host.global_settings.effective().general.show_whats_new_after_update;
        Self { backend, version, show_after_update: show }
    }

    pub fn shows_after_update(&self) -> bool {
        self.show_after_update
    }

    pub fn set_show_after_update(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_after_update = show;
        let host = self.backend.host.clone();
        host.global_settings
            .set(SettingsScope::Global, "general.showWhatsNewAfterUpdate", serde_json::json!(show))
            .map_err(|e| tracing::warn!("cannot save the What's New setting: {e}"))
            .ok();
        cx.notify();
    }
}

impl Render for WhatsNewPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let body = blocks(notes_for(&self.version)).into_iter().map(|b| match b {
            Block::Heading(level, text) => div()
                .pt(if level <= 2 { px(14.) } else { px(10.) })
                .pb_1()
                .text_size(if level <= 2 { px(16.) } else { metrics::fs_ui() + px(1.) })
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg_strong)
                .child(plain(text)),
            Block::Bullet(text) => div()
                .flex()
                .flex_row()
                .gap_2()
                .pl_2()
                .child(div().text_color(p.fg_muted).child("\u{2022}"))
                .child(div().flex_1().text_color(p.fg).child(plain(text))),
            Block::Text(text) => div().py_1().text_color(p.fg).child(plain(text)),
        });
        div().id("whats-new").debug_selector(|| "whats-new".into()).size_full().overflow_y_scroll().bg(p.island).child(
            div()
                .max_w(px(720.))
                .mx_auto()
                .px(px(32.))
                .py(px(24.))
                .flex()
                .flex_col()
                .gap_1()
                .line_height(relative(1.5))
                .child(
                    div()
                        .text_size(px(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.fg_strong)
                        .child("What's New"),
                )
                .child(div().text_color(p.fg_secondary).child(format!("{} {}", crate::commands::PRODUCT, self.version)))
                .child(
                    div().pt_2().child(
                        Checkbox::new("whats-new-show")
                            .label("Show this page after an update")
                            .checked(self.show_after_update)
                            .on_click(
                                cx.listener(|this, checked: &bool, _, cx| this.set_show_after_update(*checked, cx)),
                            ),
                    ),
                )
                .children(body),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_notes_of_a_version_stop_at_the_next_version() {
        let notes = notes_for("0.1.1");
        assert!(notes.contains("own name"));
        assert!(!notes.contains("first standalone build"));
        assert!(notes_for("0.1.0").contains("first standalone build"));
        assert_eq!(notes_for("9.9.9"), NOTES, "an unknown version shows every note");
        assert!(!notes_for(VERSION).is_empty());
    }

    #[test]
    fn the_page_opens_once_after_an_update() {
        assert!(show_on_start("0.1.0", "0.1.1", true));
        assert!(!show_on_start("0.1.1", "0.1.1", true), "a later start of the same version");
        assert!(!show_on_start("", "0.1.1", true), "the first start has nothing to compare with");
        assert!(!show_on_start("0.1.0", "0.1.1", false), "switched off");
    }

    #[test]
    fn markdown_blocks() {
        assert_eq!(
            blocks("## 1\n\n### Title\n- one\nplain `x`\n"),
            [Block::Heading(2, "1"), Block::Heading(3, "Title"), Block::Bullet("one"), Block::Text("plain `x`")]
        );
    }
}
