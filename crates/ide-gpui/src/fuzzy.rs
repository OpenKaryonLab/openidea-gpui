//! Port of CodeMirror's completion `FuzzyMatcher` (autocomplete 6.20): the web filters and ranks with it.

use std::ops::Range;

const NOT_FULL: i32 = -100;
const CASE_FOLD: i32 = -200;
const BY_WORD: i32 = -100;
const NOT_START: i32 = -700;
const GAP: i32 = -1100;

#[derive(Debug, PartialEq)]
pub struct Match {
    pub score: i32,
    /// Matched spans, in characters of the word.
    pub ranges: Vec<Range<usize>>,
}

fn fold(c: char) -> char {
    let upper = c.to_uppercase().next().unwrap_or(c);
    if upper != c { upper } else { c.to_lowercase().next().unwrap_or(c) }
}

#[derive(PartialEq)]
enum Kind {
    NonWord,
    Upper,
    Lower,
}

fn kind(c: char) -> Kind {
    if c.is_ascii_digit() || c.is_ascii_lowercase() {
        Kind::Lower
    } else if c.is_ascii_uppercase() || (!c.is_ascii() && c.to_lowercase().next() != Some(c)) {
        Kind::Upper
    } else if !c.is_ascii() && c.to_uppercase().next() != Some(c) {
        Kind::Lower
    } else {
        Kind::NonWord
    }
}

fn spans(positions: &[usize]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for &p in positions {
        match out.last_mut() {
            Some(last) if last.end == p => last.end = p + 1,
            _ => out.push(p..p + 1),
        }
    }
    out
}

pub fn fuzzy(pattern: &str, word: &str) -> Option<Match> {
    let chars: Vec<char> = pattern.chars().collect();
    let w: Vec<char> = word.chars().collect();
    let ret = |score: i32, ranges: Vec<Range<usize>>| Some(Match { score, ranges });
    let single_span = |score, range| ret(score, std::iter::once(range).collect());
    let result = |score: i32, positions: &[usize]| ret(score - w.len() as i32, spans(positions));
    let len = chars.len();
    if len == 0 {
        return ret(NOT_FULL, vec![]);
    }
    if w.len() < len {
        return None;
    }
    let folded: Vec<char> = chars.iter().map(|&c| fold(c)).collect();
    if len == 1 {
        let mut score = if w.len() == 1 { 0 } else { NOT_FULL };
        if w[0] == chars[0] {
        } else if w[0] == folded[0] {
            score += CASE_FOLD;
        } else {
            return None;
        }
        return single_span(score, 0..1);
    }
    let direct = w.windows(len).position(|win| win == chars.as_slice());
    if direct == Some(0) {
        return single_span(if w.len() == len { 0 } else { NOT_FULL }, 0..len);
    }
    let mut any = Vec::new();
    if direct.is_none() {
        for (i, &next) in w.iter().enumerate().take(200) {
            if any.len() >= len {
                break;
            }
            if next == chars[any.len()] || next == folded[any.len()] {
                any.push(i);
            }
        }
        if any.len() < len {
            return None;
        }
    }
    let (mut by_word, mut by_word_folded, mut word_adjacent) = (Vec::new(), false, true);
    let (mut adjacent_to, mut adjacent_start, mut adjacent_end) = (0, None, 0);
    let has_lower = w.iter().any(|c| c.is_ascii_lowercase());
    let mut prev = Kind::NonWord;
    for (i, &next) in w.iter().enumerate().take(200) {
        if by_word.len() >= len {
            break;
        }
        if direct.is_none() && adjacent_to < len {
            if next == chars[adjacent_to] || next == folded[adjacent_to] {
                if adjacent_to == 0 {
                    adjacent_start = Some(i);
                }
                adjacent_end = i + 1;
                adjacent_to += 1;
            } else {
                adjacent_to = 0;
            }
        }
        let k = kind(next);
        if i == 0 || (k == Kind::Upper && has_lower) || (prev == Kind::NonWord && k != Kind::NonWord) {
            let at = by_word.len();
            if chars[at] == next {
                by_word.push(i);
            } else if folded[at] == next {
                by_word_folded = true;
                by_word.push(i);
            } else if !by_word.is_empty() {
                word_adjacent = false;
            }
        }
        prev = k;
    }
    let by_word_full = by_word.len() == len;
    let word_penalty = BY_WORD + if by_word_folded { CASE_FOLD } else { 0 };
    if by_word_full && by_word[0] == 0 && word_adjacent {
        return result(word_penalty, &by_word);
    }
    if adjacent_to == len && adjacent_start == Some(0) {
        let tail = if adjacent_end == w.len() { 0 } else { NOT_FULL };
        return single_span(CASE_FOLD - w.len() as i32 + tail, 0..adjacent_end);
    }
    if let Some(d) = direct {
        return single_span(NOT_START - w.len() as i32, d..d + len);
    }
    if adjacent_to == len {
        let start = adjacent_start.unwrap_or(0);
        return single_span(CASE_FOLD + NOT_START - w.len() as i32, start..adjacent_end);
    }
    if by_word_full {
        return result(word_penalty + NOT_START + if word_adjacent { 0 } else { GAP }, &by_word);
    }
    if len == 2 {
        return None;
    }
    result((if any[0] != 0 { NOT_START } else { 0 }) + CASE_FOLD + GAP, &any)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(p: &str, w: &str) -> Option<i32> {
        fuzzy(p, w).map(|m| m.score)
    }

    #[test]
    fn prefix_beats_subsequence_and_unrelated_words_drop() {
        assert!(score("hel", "helper").unwrap() > score("hel", "shell").unwrap());
        assert!(score("hel", "helper").unwrap() > score("hel", "h_e_l").unwrap());
        assert_eq!(score("hel", "None"), None);
        assert_eq!(score("hel", "Ok"), None);
        assert!(score("hel", "channel").is_some());
        assert!(score("hel", "helper").unwrap() > score("hel", "channel").unwrap());
        assert!(score("hel", "xhelp").unwrap() > score("hel", "channel").unwrap());
        assert_eq!(score("he", "channel"), None);
        assert_eq!(fuzzy("hel", "helper").unwrap().ranges, vec![0..3]);
        assert_eq!(fuzzy("hp", "help_pad").unwrap().ranges, vec![0..1, 5..6]);
    }
}
