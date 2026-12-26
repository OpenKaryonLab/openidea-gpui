//! Both diffs use the same original. Each original line has one row, and insertions
//! between two original lines occupy as many extra rows as the longer insertion.
use super::*;

#[derive(Clone, Copy, Default)]
struct SideLine {
    number: Option<usize>,
    changed: bool,
    start: bool,
}

#[derive(Default)]
struct Slot {
    line: SideLine,
    before: Vec<SideLine>,
}

fn align(len: usize, hunks: Vec<Hunk>) -> Vec<Slot> {
    let mut slots: Vec<Slot> = (0..=len).map(|_| Slot::default()).collect();
    let (mut i, mut j) = (0, 0);
    for Hunk { old, new } in hunks {
        while i < old.start {
            slots[i].line.number = Some(j);
            i += 1;
            j += 1;
        }
        for k in 0..old.len().max(new.len()) {
            let line = SideLine { number: (k < new.len()).then_some(new.start + k), changed: true, start: k == 0 };
            if k < old.len() {
                slots[old.start + k].line = line;
            } else {
                slots[old.end].before.push(line);
            }
        }
        (i, j) = (old.end, new.end);
    }
    for slot in &mut slots[i..len] {
        slot.line.number = Some(j);
        j += 1;
    }
    slots
}

pub(crate) struct ThreeWay {
    names: [String; 3],
    texts: [Vec<String>; 3],
    rows: Vec<[SideLine; 3]>,
    pub(super) changes: Vec<usize>,
    current: Option<usize>,
}

impl ThreeWay {
    pub(crate) fn new(names: [String; 3], text: [String; 3]) -> Self {
        let len = text[1].split_inclusive('\n').count();
        let left = align(len, hunk_ranges(&text[1], &text[0], super::Ignore::None));
        let right = align(len, hunk_ranges(&text[1], &text[2], super::Ignore::None));
        let mut rows = Vec::new();
        let mut changes = Vec::new();
        let mut push = |l: SideLine, number: Option<usize>, r: SideLine| {
            if l.start || r.start {
                changes.push(rows.len());
            }
            rows.push([l, SideLine { number, changed: l.changed || r.changed, start: false }, r]);
        };
        for (i, (l, r)) in left.into_iter().zip(right).enumerate() {
            for k in 0..l.before.len().max(r.before.len()) {
                push(l.before.get(k).copied().unwrap_or_default(), None, r.before.get(k).copied().unwrap_or_default());
            }
            if i < len {
                push(l.line, Some(i), r.line);
            }
        }
        let texts = text.map(|s| s.lines().map(str::to_owned).collect());
        Self { names, texts, rows, changes, current: None }
    }

    pub(super) fn navigate(&mut self, next: bool) -> Option<usize> {
        let count = self.changes.len();
        if count == 0 {
            return None;
        }
        let at = if next {
            self.current.map_or(0, |i| (i + 1) % count)
        } else {
            self.current.unwrap_or(0).checked_sub(1).unwrap_or(count - 1)
        };
        self.current = Some(at);
        Some(self.changes[at])
    }
}

impl DiffTab {
    pub(crate) fn three_files(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        path: PathBuf,
        three: ThreeWay,
        cx: &mut Context<Self>,
    ) -> Self {
        let names = (three.names[0].clone(), three.names[2].clone());
        Self::build(git, workspace, vec![ChainFile { path, old: None }], 0, Some(names), false, None, Some(three), cx)
    }

    pub fn three_way_changes(&self) -> Option<(usize, Option<usize>)> {
        let t = self.three.as_ref()?;
        Some((t.changes.len(), t.current))
    }

    pub(super) fn render_three(&self, t: &ThreeWay, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let count = t.changes.len();
        let progress = match t.current {
            Some(i) => format!("{} / {count}", i + 1),
            None if count == 0 => "No differences".to_owned(),
            None => format!("{count} differences"),
        };
        let list = uniform_list(
            "diff-three",
            t.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let t = this.three.as_ref().unwrap();
                let p = *theme::palette(cx);
                let (font, _) = theme::code_font();
                let (size, height) = (crate::viewopts::code_size(), crate::viewopts::code_line_height());
                range
                    .filter_map(|i| Some((i, t.rows.get(i)?)))
                    .map(|(i, row)| {
                        let selected = t.current.map(|k| t.changes[k]) == Some(i);
                        div()
                            .w_full()
                            .h(height)
                            .flex()
                            .flex_row()
                            .font_family(font.clone())
                            .text_size(size)
                            .when(selected, |d| d.bg(p.selected))
                            .children(row.iter().enumerate().map(|(k, line)| {
                                let color = if k == 1 { p.diff_deleted_stripe } else { p.diff_inserted_stripe };
                                let text = line.number.and_then(|n| t.texts[k].get(n)).cloned().unwrap_or_default();
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .border_r_1()
                                    .border_color(p.border)
                                    .when(line.changed, |d| d.bg(color.opacity(0.20)))
                                    .child(
                                        div()
                                            .w(px(48.))
                                            .flex_none()
                                            .text_right()
                                            .text_color(p.fg_muted)
                                            .child(line.number.map(|n| (n + 1).to_string()).unwrap_or_default()),
                                    )
                                    .child(
                                        div()
                                            .id(("three-cell", 3 * i + k))
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_x_scroll()
                                            .whitespace_nowrap()
                                            .child(div().flex_none().whitespace_nowrap().child(text)),
                                    )
                            }))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.three_scroll)
        .flex_1()
        .min_h_0();
        div()
            .size_full()
            .key_context("DiffTab")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &NextChange, _, cx| this.next_change(cx)))
            .on_action(cx.listener(|this, _: &PreviousChange, _, cx| this.previous_change(cx)))
            .flex()
            .flex_col()
            .bg(theme::code_background(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(30.))
                    .px_2()
                    .gap_1()
                    .text_size(metrics::fs_small())
                    .child(self.action("diff-previous", "arrow-up", "Previous Difference", cx, Self::previous_change))
                    .child(self.action("diff-next", "arrow-down", "Next Difference", cx, Self::next_change))
                    .child(progress),
            )
            .child(div().flex().flex_row().border_b_1().border_color(p.border).children(
                ["Left", "Original", "Right"].into_iter().zip(&t.names).map(|(label, name)| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .px_2()
                        .py_1()
                        .text_color(p.fg_muted)
                        .child(format!("{label} · {name}"))
                }),
            ))
            .child(list)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    #[test]
    fn aligns_insertions_deletions_and_changes_on_both_sides() {
        let mut t =
            ThreeWay::new(Default::default(), ["before\na\nb\nc\n".into(), "a\nb\nc\n".into(), "a\nc\nafter\n".into()]);
        assert_eq!(t.changes, [0, 2, 4]);
        assert_eq!(t.rows[0][1].number, None);
        assert_eq!(t.rows[2][2].number, None);
        assert_eq!(t.rows[3][1].number, Some(2));
        assert_eq!(t.navigate(true), Some(0));
        assert_eq!(t.navigate(true), Some(2));
        assert_eq!(t.navigate(false), Some(0));
        assert_eq!(t.navigate(false), Some(4));
    }
}
