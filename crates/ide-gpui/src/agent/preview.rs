//! The lines an edit changed, under its row in the conversation (`EditPreview.tsx`): a few of them around the first
//! change, more on request, each opening the file where it is.

use super::{AgentPanel, AgentPanelEvent};
use crate::syntax::LineStyles;
use crate::theme::{self, metrics};
use crate::{icons, locale};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{AgentChange, AgentChangesView, AgentDiffPreview};
use ide_core::IpcPath;
use ide_host::ops;
use ide_vcs::ChangeKind;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// How many lines show until "Show more".
const VISIBLE_LINES: usize = 7;

/// One line of the preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// `+`, `-` or a space.
    pub prefix: char,
    pub text: String,
    /// The 1-based line it has: in the old text for a removed line, in the new one otherwise.
    pub number: u32,
    /// The 1-based line of the new text it opens.
    pub target: u32,
    pub hunk: usize,
}

/// A preview's lines and their colours, kept while the conversation is drawn again.
pub(super) struct Parsed {
    patch: String,
    dark: bool,
    lines: Vec<Line>,
    styles: Vec<LineStyles>,
}

/// The first lines of a hunk header's two ranges: `@@ -3,2 +4,3 @@` gives `(3, 4)`.
fn hunk_start(header: &str) -> Option<(u32, u32)> {
    let (old, new) = header.strip_prefix("@@ -")?.split_once(" +")?;
    let first = |range: &str| range.split([',', ' ']).next()?.parse().ok();
    Some((first(old)?, first(new)?))
}

pub fn parse(patch: &str) -> Vec<Line> {
    let (mut old, mut new, mut hunks) = (0, 0, 0);
    let mut lines = Vec::new();
    for line in patch.lines() {
        if let Some(start) = hunk_start(line) {
            (old, new) = start;
            hunks += 1;
            continue;
        }
        let mut chars = line.chars();
        let prefix = chars.next().unwrap_or(' ');
        lines.push(Line {
            prefix,
            text: chars.as_str().to_owned(),
            number: if prefix == '-' { old } else { new },
            target: new.max(1),
            hunk: hunks,
        });
        old += u32::from(prefix != '+');
        new += u32::from(prefix != '-');
    }
    lines
}

/// The lines shown while folded: from the one before the first change.
pub fn folded(lines: &[Line]) -> std::ops::Range<usize> {
    let changed = lines.iter().position(|l| l.prefix != ' ').unwrap_or(0);
    let start = changed.saturating_sub(1).min(lines.len().saturating_sub(VISIBLE_LINES));
    start..(start + VISIBLE_LINES).min(lines.len())
}

/// The 1-based line of `text` that `at` is on, for a preview of a replaced fragment, whose numbers are its own: where
/// the fragment is now, when it is there once.
pub fn fragment_line(text: &str, lines: &[Line], at: &Line) -> Option<u32> {
    let after: Vec<&Line> = lines.iter().filter(|l| l.hunk == at.hunk && l.prefix != '-').collect();
    let needle = after.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n");
    if needle.trim().is_empty() {
        return None;
    }
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let start = text.find(&needle)?;
    let next = start + text[start..].chars().next().map_or(1, char::len_utf8);
    if text[next..].contains(&needle) {
        return None;
    }
    let first = text[..start].matches('\n').count() as u32 + 1;
    Some(first + at.target.saturating_sub(after[0].target).min(after.len() as u32 - 1))
}

impl AgentPanel {
    fn parsed(&mut self, key: (usize, usize), path: &Path, patch: &str, cx: &App) -> Rc<Parsed> {
        let dark = theme::is_dark(cx);
        let key = (self.selected.clone().unwrap_or_default(), key.0, key.1);
        if let Some(parsed) = self.previews.get(&key).filter(|p| p.dark == dark && p.patch == patch) {
            return parsed.clone();
        }
        let lines = parse(patch);
        let lang = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
        let texts: Vec<String> = lines.iter().map(|l| l.text.clone()).collect();
        let styles = crate::syntax::line_styles(&lang, &texts, cx);
        let parsed = Rc::new(Parsed { patch: patch.to_owned(), dark, lines, styles });
        self.previews.insert(key, parsed.clone());
        parsed
    }

    /// The changed lines of diff `j` of tool call `index`; `deleted` when the call removed the file.
    pub(super) fn edit_preview(
        &mut self,
        (index, j): (usize, usize),
        path: &Path,
        preview: &AgentDiffPreview,
        deleted: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let parsed = self.parsed((index, j), path, &preview.patch, cx);
        let key = (self.selected.clone().unwrap_or_default(), index, j);
        let open = self.previews_open.contains(&key);
        let numbered = preview.numbered;
        let shown = if open { 0..parsed.lines.len() } else { folded(&parsed.lines) };
        let widest = parsed.lines[shown.clone()].iter().map(|l| l.number).max().unwrap_or(0).to_string().len();
        let from = shown.start;
        let rows = shown.map(|n| {
            let line = &parsed.lines[n];
            let selector = format!("agent-preview-{index}-{j}-{n}");
            let gap = n > from && parsed.lines[n - 1].hunk != line.hunk;
            let text = if line.text.is_empty() { " ".to_owned() } else { line.text.clone() };
            let styles = if line.text.is_empty() { Vec::new() } else { parsed.styles[n].clone() };
            let tip = if deleted {
                locale::text("Open Diff").to_string()
            } else if numbered {
                locale::message("Open at line {line}", "line", &line.target.to_string())
            } else {
                locale::text("Open").to_string()
            };
            let (target, at, parsed) = (path.to_owned(), n, parsed.clone());
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex()
                .flex_row()
                .gap_1()
                .px_1()
                .min_w_full()
                .cursor_pointer()
                .whitespace_nowrap()
                .when(gap, |d| d.border_t_1().border_dashed().border_color(p.border))
                .map(|d| match line.prefix {
                    '+' => d.bg(p.diff_inserted_stripe.opacity(0.18)),
                    '-' => d.bg(p.diff_deleted_stripe.opacity(0.18)),
                    _ => d,
                })
                .hover(|d| d.text_color(p.fg_strong))
                .when(numbered, |d| {
                    d.child(div().flex_none().text_color(p.fg_muted).child(format!("{:>widest$}", line.number)))
                })
                .child(
                    div()
                        .flex_none()
                        .text_color(match line.prefix {
                            '+' => p.success,
                            '-' => p.danger,
                            _ => p.fg_muted,
                        })
                        .child(line.prefix.to_string()),
                )
                .child(StyledText::new(text).with_highlights(styles))
                .tooltip(theme::tooltip(tip))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if deleted {
                        let file = AgentChange {
                            path: IpcPath(target.clone()),
                            rel_path: String::new(),
                            kind: ChangeKind::Deleted,
                            added: 0,
                            removed: 0,
                            old_path: None,
                            repo: None,
                        };
                        this.open_file_diff(&file, AgentChangesView::SinceStart, cx)
                    } else {
                        this.open_preview_line(target.clone(), &parsed.lines, at, numbered, cx)
                    }
                }))
        });
        let rows: Vec<_> = rows.collect();
        let more = parsed.lines.len() > VISIBLE_LINES;
        let toggle = format!("agent-preview-more-{index}-{j}");
        div()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.border)
            .overflow_hidden()
            .text_size(metrics::fs_small())
            .child(
                div()
                    .id(SharedString::from(format!("agent-preview-{index}-{j}")))
                    .overflow_x_scroll()
                    .font_family(theme::CODE_FONT)
                    .text_color(p.fg_secondary)
                    .child(div().flex().flex_col().min_w_full().children(rows)),
            )
            .when(more || preview.truncated, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_1()
                        .border_t_1()
                        .border_color(p.border)
                        .text_color(p.fg_muted)
                        .when(more, |d| {
                            d.child(
                                div()
                                    .id(SharedString::from(toggle.clone()))
                                    .debug_selector(move || toggle)
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .cursor_pointer()
                                    .text_color(p.link)
                                    .child(icons::icon(if open { "chevron-up" } else { "chevron-down" }, px(12.), cx))
                                    .child(locale::text(if open { "Show less" } else { "Show more" }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !this.previews_open.remove(&key) {
                                            this.previews_open.insert(key.clone());
                                        }
                                        this.dirty.push(index);
                                        cx.notify();
                                    })),
                            )
                        })
                        .when(preview.truncated, |d| d.child(locale::text("Preview truncated"))),
                )
            })
            .into_any_element()
    }

    /// Opens the file at preview line `at`: a fragment is looked up in the file as it is now.
    fn open_preview_line(&mut self, path: PathBuf, lines: &[Line], at: usize, numbered: bool, cx: &mut Context<Self>) {
        let line = lines[at].clone();
        if numbered {
            cx.emit(AgentPanelEvent::OpenFile { path, line: Some(line.target), column: None });
            return;
        }
        let (lines, read) = (lines.to_vec(), path.clone());
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            Ok(ops::fs::fs_read_text(&host, &w, read).await.ok().and_then(|text| fragment_line(&text, &lines, &line)))
        });
        self.after(
            call,
            move |_, line, cx| cx.emit(AgentPanelEvent::OpenFile { path: path.clone(), line, column: None }),
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn lines_know_their_numbers_and_what_they_open() {
        let lines = parse("@@ -3,2 +3,3 @@\n keep\n-old\n+new\n+more\n@@ -20,1 +21,1 @@\n-a\n+b\n");
        let seen: Vec<_> = lines.iter().map(|l| (l.prefix, l.text.as_str(), l.number, l.target, l.hunk)).collect();
        assert_eq!(
            seen,
            [
                (' ', "keep", 3, 3, 1),
                ('-', "old", 4, 4, 1),
                ('+', "new", 4, 4, 1),
                ('+', "more", 5, 5, 1),
                ('-', "a", 20, 21, 2),
                ('+', "b", 21, 21, 2),
            ]
        );
    }

    #[test]
    fn a_folded_preview_starts_just_before_the_first_change() {
        let context = " c\n".repeat(5);
        let lines = parse(&format!("@@ -1,9 +1,9 @@\n{context}-a\n+b\n{}", " d\n".repeat(8)));
        assert_eq!(folded(&lines), 4..11);
        assert_eq!(folded(&parse("@@ -1 +1 @@\n-a\n+b\n")), 0..2);
        assert_eq!(folded(&[]), 0..0);
    }

    #[test]
    fn a_fragment_is_found_only_where_it_is_unique() {
        let lines = parse("@@ -1,2 +1,2 @@\n one\n-two\n+TWO\n");
        assert_eq!(fragment_line("zero\r\none\r\nTWO\r\n", &lines, &lines[2]), Some(3));
        assert_eq!(fragment_line("zero\none\nTWO\n", &lines, &lines[0]), Some(2));
        assert_eq!(fragment_line("one\nTWO\none\nTWO\n", &lines, &lines[2]), None);
        assert_eq!(fragment_line("gone", &lines, &lines[2]), None);
    }
}
