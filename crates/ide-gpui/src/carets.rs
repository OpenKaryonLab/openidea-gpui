//! Caret gestures of the web editor: column mode blocks (`cm/columnMode.ts`, `visibleColumn.ts`) and unselect occurrence
//! (`cm/editing.ts`), as pure functions over the text and the selections.

use crate::actions::Sel;

const WIDE: [(u32, u32); 24] = [
    (0x1100, 0x115f),
    (0x2329, 0x232a),
    (0x2e80, 0x303e),
    (0x3041, 0x33ff),
    (0x3400, 0x4dbf),
    (0x4e00, 0x9fff),
    (0xa000, 0xa4cf),
    (0xa960, 0xa97f),
    (0xac00, 0xd7a3),
    (0xf900, 0xfaff),
    (0xfe10, 0xfe19),
    (0xfe30, 0xfe6f),
    (0xff00, 0xff60),
    (0xffe0, 0xffe6),
    (0x16fe0, 0x16fe4),
    (0x17000, 0x18cff),
    (0x1aff0, 0x1b2ff),
    (0x1f200, 0x1f202),
    (0x1f210, 0x1f23b),
    (0x1f300, 0x1f64f),
    (0x1f680, 0x1f6ff),
    (0x1f900, 0x1f9ff),
    (0x20000, 0x2fffd),
    (0x30000, 0x3fffd),
];

/// Columns a character takes: wide characters 2, combining marks 0, everything else 1 (a tab is handled by the caller).
fn char_width(c: char) -> usize {
    let cp = c as u32;
    if cp < 0x300 {
        1
    } else if (0x300..0x370).contains(&cp) || cp == 0x200b || cp == 0x200d || (0xfe00..0xfe10).contains(&cp) {
        0
    } else if WIDE.iter().any(|(a, b)| (*a..=*b).contains(&cp)) {
        2
    } else {
        1
    }
}

/// The visible column after each character boundary of `line` (index 0 is column 0), tabs run to the next stop.
fn columns(line: &str, tab: usize) -> Vec<usize> {
    let mut out = vec![0];
    let mut col = 0;
    for c in line.chars() {
        col += if c == '\t' { tab - col % tab } else { char_width(c) };
        out.push(col);
    }
    out
}

/// The visible column at byte `at` of `line`.
pub fn visible_col(line: &str, at: usize, tab: usize) -> usize {
    let n = line[..at.min(line.len())].chars().count();
    columns(line, tab)[n]
}

/// The byte offset in `line` at visible column `col`; inside a wide character or a tab the nearer side wins (a tie goes after),
/// past the end the line length.
pub fn offset_at_col(line: &str, col: usize, tab: usize) -> usize {
    let cols = columns(line, tab);
    let mut best = None;
    for (i, c) in cols.iter().enumerate() {
        if *c >= col {
            let before = i.checked_sub(1).filter(|_| *c > col && col - cols[i - 1] < *c - col);
            best = Some(before.unwrap_or(i));
            break;
        }
    }
    let n = best.unwrap_or(cols.len() - 1);
    line.char_indices().nth(n).map_or(line.len(), |(b, _)| b)
}

fn step_col(line: &str, col: usize, d: isize, tab: usize) -> usize {
    let cols = columns(line, tab);
    let width = *cols.last().unwrap_or(&0);
    if d > 0 {
        cols.iter().copied().find(|c| *c > col).unwrap_or(col + 1)
    } else if d < 0 {
        if col > width { col - 1 } else { cols.iter().copied().rev().find(|c| *c < col).unwrap_or(0) }
    } else {
        col
    }
}

fn line_starts(t: &str) -> Vec<usize> {
    std::iter::once(0).chain(t.match_indices('\n').map(|(i, _)| i + 1)).collect()
}

fn line_text<'a>(t: &'a str, starts: &[usize], n: usize) -> &'a str {
    let a = starts[n];
    let b = starts.get(n + 1).map_or(t.len(), |s| s - 1);
    &t[a..b]
}

/// A block between two visible columns of two lines (line numbers count from 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    pub anchor_line: usize,
    pub anchor_col: usize,
    pub head_line: usize,
    pub head_col: usize,
}

/// One selection per line from the anchor column to the head column; the head line comes first (it is the active one).
pub fn block_sels(t: &str, b: Block, tab: usize) -> Vec<Sel> {
    let starts = line_starts(t);
    let (lo, hi) = (b.anchor_line.min(b.head_line), b.anchor_line.max(b.head_line));
    let mut out: Vec<Sel> = (lo..=hi)
        .map(|n| {
            let line = line_text(t, &starts, n);
            Sel {
                anchor: starts[n] + offset_at_col(line, b.anchor_col, tab),
                head: starts[n] + offset_at_col(line, b.head_col, tab),
            }
        })
        .collect();
    if b.head_line != lo {
        out.rotate_right(1);
    }
    out
}

/// shift-arrow in column mode: the block that was extended last (or the main selection) with its head moved by a line or a column.
pub fn extend_block(t: &str, tab: usize, last: Option<Block>, main: Sel, d_line: isize, d_col: isize) -> Block {
    let starts = line_starts(t);
    let at = |off: usize| {
        let n = starts.partition_point(|s| *s <= off) - 1;
        (n, visible_col(line_text(t, &starts, n), off - starts[n], tab))
    };
    let b = last.unwrap_or_else(|| {
        let ((anchor_line, anchor_col), (head_line, head_col)) = (at(main.anchor), at(main.head));
        Block { anchor_line, anchor_col, head_line, head_col }
    });
    let head_line = b.head_line.saturating_add_signed(d_line).min(starts.len() - 1);
    let head_col = step_col(line_text(t, &starts, b.head_line), b.head_col, d_col, tab);
    Block { head_line, head_col, ..b }
}

/// Unselect occurrence: drops the active selection, the closest one before it (else the last) becomes active; a single
/// selection collapses to its caret.
pub fn unselect(sels: &[Sel]) -> Option<Vec<Sel>> {
    let (main, rest) = sels.split_first()?;
    if rest.is_empty() {
        return (!main.range().is_empty()).then(|| vec![Sel::caret(main.head)]);
    }
    let mut rest = rest.to_vec();
    rest.sort_by_key(|s| s.range().start);
    let at = rest.iter().rposition(|s| s.range().start < main.range().start).unwrap_or(rest.len() - 1);
    let active = rest.remove(at);
    rest.insert(0, active);
    Some(rest)
}

/// The double Alt chord: Alt pressed, released and pressed again within [`Chord::WINDOW`] arms it until Alt is released.
#[derive(Default)]
pub struct Chord {
    down: bool,
    released: Option<std::time::Instant>,
    armed: bool,
}

impl Chord {
    pub const WINDOW: std::time::Duration = std::time::Duration::from_millis(500);

    pub fn modifiers(&mut self, alt: bool, now: std::time::Instant) {
        if alt == self.down {
            return;
        }
        self.down = alt;
        if alt {
            self.armed = self.released.is_some_and(|at| now.duration_since(at) < Self::WINDOW);
        } else {
            self.armed = false;
            self.released = Some(now);
        }
    }

    pub fn armed(&self) -> bool {
        self.armed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(a: usize, h: usize) -> Sel {
        Sel { anchor: a, head: h }
    }

    #[test]
    fn columns_expand_tabs_and_wide_characters() {
        assert_eq!(visible_col("\tab", 1, 4), 4);
        assert_eq!(visible_col("a\tb", 2, 4), 4);
        assert_eq!(visible_col("\u{4e2d}a", 3, 4), 2);
        assert_eq!(offset_at_col("\u{4e2d}a", 1, 4), 3);
        assert_eq!(offset_at_col("ab", 9, 4), 2);
    }

    #[test]
    fn block_has_one_selection_per_line_and_the_head_line_first() {
        let t = "abcd\nab\nabcd";
        let down = block_sels(t, Block { anchor_line: 0, anchor_col: 1, head_line: 2, head_col: 3 }, 4);
        assert_eq!(down, vec![s(9, 11), s(1, 3), s(6, 7)]);
        let up = block_sels(t, Block { anchor_line: 2, anchor_col: 1, head_line: 0, head_col: 3 }, 4);
        assert_eq!(up, vec![s(1, 3), s(6, 7), s(9, 11)]);
    }

    #[test]
    fn shift_arrows_extend_the_block_from_the_main_selection() {
        let t = "abcd\nabcd\nabcd";
        let b = extend_block(t, 4, None, s(1, 1), 1, 0);
        assert_eq!(b, Block { anchor_line: 0, anchor_col: 1, head_line: 1, head_col: 1 });
        let b = extend_block(t, 4, Some(b), s(0, 0), 0, 1);
        assert_eq!(b.head_col, 2);
        assert_eq!(block_sels(t, b, 4), vec![s(6, 7), s(1, 2)]);
    }

    #[test]
    fn two_quick_alt_presses_arm_the_chord() {
        use std::time::{Duration, Instant};
        let (mut c, t0) = (Chord::default(), Instant::now());
        c.modifiers(true, t0);
        assert!(!c.armed());
        c.modifiers(false, t0 + Duration::from_millis(50));
        c.modifiers(true, t0 + Duration::from_millis(120));
        assert!(c.armed());
        c.modifiers(false, t0 + Duration::from_millis(900));
        c.modifiers(true, t0 + Duration::from_millis(2000));
        assert!(!c.armed());
    }

    #[test]
    fn unselect_drops_the_active_one() {
        assert_eq!(unselect(&[s(8, 9), s(0, 1), s(4, 5)]), Some(vec![s(4, 5), s(0, 1)]));
        assert_eq!(unselect(&[s(0, 1), s(4, 5)]), Some(vec![s(4, 5)]));
        assert_eq!(unselect(&[s(2, 4)]), Some(vec![s(4, 4)]));
        assert_eq!(unselect(&[s(2, 2)]), None);
    }
}
