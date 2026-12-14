//! LSP snippets: the text to insert and the tab stops in it, and the session that walks them.
//!
//! Nested placeholders are flattened into their parent's text, as the web editor does; choices take
//! their first entry; variables keep their default or vanish; transforms are dropped.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

/// The text of a snippet and its tab stops in visiting order (`$1`, `$2`, .., then `$0`). The first range of
/// a stop is the one the user edits, the others mirror it. A snippet with stops always ends in one.
#[derive(Debug, PartialEq, Default, Clone)]
pub struct Snippet {
    pub text: String,
    pub stops: Vec<Vec<Range<usize>>>,
}

pub fn parse(src: &str) -> Snippet {
    let mut defaults = HashMap::new();
    walk(src, &HashMap::new(), &mut defaults);
    let (text, found) = walk(src, &defaults, &mut HashMap::new());
    let mut by_number: BTreeMap<u32, Vec<Range<usize>>> = BTreeMap::new();
    for (n, range) in found {
        by_number.entry(n).or_default().push(range);
    }
    let final_stop = text.len()..text.len();
    let last = by_number.remove(&0).unwrap_or_else(|| vec![final_stop.clone()]);
    let mut stops: Vec<Vec<Range<usize>>> = by_number.into_values().collect();
    for ranges in &mut stops {
        if let Some(i) = ranges.iter().position(|r| !r.is_empty()) {
            ranges.swap(0, i);
        }
    }
    if !stops.is_empty() || last != [final_stop] {
        stops.push(last);
    }
    Snippet { text, stops }
}

type Chars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

struct Walk<'a> {
    out: String,
    found: Vec<(u32, Range<usize>)>,
    known: &'a HashMap<u32, String>,
    seen: &'a mut HashMap<u32, String>,
    depth: usize,
}

fn walk(
    src: &str,
    known: &HashMap<u32, String>,
    seen: &mut HashMap<u32, String>,
) -> (String, Vec<(u32, Range<usize>)>) {
    let mut w = Walk { out: String::new(), found: Vec::new(), known, seen, depth: 0 };
    expand(&mut src.chars().peekable(), &mut w, false);
    (w.out, w.found)
}

impl Walk<'_> {
    fn stop(&mut self, name: &str, start: usize) {
        let Ok(n) = name.parse::<u32>() else { return };
        if self.out.len() > start {
            self.seen.entry(n).or_insert_with(|| self.out[start..].to_string());
        }
        if self.depth == 0 {
            self.found.push((n, start..self.out.len()));
        }
    }

    /// A bare `$n`: the text the first placeholder of that number gave, if any.
    fn bare(&mut self, name: &str) {
        let start = self.out.len();
        if let Some(text) = name.parse::<u32>().ok().and_then(|n| self.known.get(&n)) {
            self.out.push_str(text);
        }
        self.stop(name, start);
    }
}

fn expand(chars: &mut Chars, w: &mut Walk, nested: bool) {
    while let Some(c) = chars.next() {
        match c {
            '}' if nested => return,
            '\\' => match chars.peek() {
                Some(&n) if matches!(n, '$' | '}' | '\\') => {
                    w.out.push(n);
                    chars.next();
                }
                _ => w.out.push('\\'),
            },
            '$' => dollar(chars, w),
            c => w.out.push(c),
        }
    }
}

fn word(chars: &mut Chars) -> String {
    let mut name = String::new();
    while let Some(c) = chars.next_if(|c| c.is_alphanumeric() || *c == '_') {
        name.push(c);
    }
    name
}

fn dollar(chars: &mut Chars, w: &mut Walk) {
    match chars.peek() {
        Some('{') => {
            chars.next();
            let name = word(chars);
            let start = w.out.len();
            match chars.next() {
                Some(':') => {
                    w.depth += 1;
                    expand(chars, w, true);
                    w.depth -= 1;
                    w.stop(&name, start);
                }
                Some('|') => {
                    let mut first = String::new();
                    let mut hit = None;
                    for c in chars.by_ref() {
                        if c == ',' || c == '|' {
                            hit = Some(c);
                            break;
                        }
                        first.push(c);
                    }
                    if hit == Some(',') {
                        for c in chars.by_ref() {
                            if c == '|' {
                                break;
                            }
                        }
                    }
                    chars.next_if_eq(&'}');
                    w.out.push_str(&first);
                    w.stop(&name, start);
                }
                Some('}') => w.bare(&name),
                _ => {}
            }
        }
        Some(c) if c.is_alphanumeric() || *c == '_' => {
            let name = word(chars);
            w.bare(&name);
        }
        _ => w.out.push('$'),
    }
}

/// A snippet as plain text: tab stops disappear, placeholders keep their default.
pub fn text(snippet: &str) -> String {
    parse(snippet).text
}

/// The tab stops of an inserted snippet that are being walked, as absolute byte ranges.
#[derive(Debug)]
pub struct Session {
    stops: Vec<Vec<Range<usize>>>,
    at: usize,
}

/// What an edit meant for a session.
#[derive(Debug, PartialEq)]
pub enum Edit {
    /// Inside the range with this index of the current stop.
    Inside(usize),
    /// Above every range: only shifted.
    Before,
    /// Somewhere else: the session is over.
    Outside,
}

fn shifted(r: &Range<usize>, start: usize, old_end: usize, new_end: usize) -> Range<usize> {
    if old_end <= r.start {
        r.start - old_end + new_end..r.end - old_end + new_end
    } else if start >= r.end {
        r.clone()
    } else {
        r.start.min(start)..r.end.max(old_end) - old_end + new_end
    }
}

impl Session {
    /// The session of `snippet` inserted at `base`; none when it has no stop to visit after the first.
    pub fn start(snippet: &Snippet, base: usize) -> Option<Self> {
        let stops = snippet.stops.iter().map(|s| s.iter().map(|r| r.start + base..r.end + base).collect()).collect();
        (snippet.stops.len() > 1).then_some(Self { stops, at: 0 })
    }

    pub fn current(&self) -> Range<usize> {
        self.stops[self.at][0].clone()
    }

    /// Whether the current stop is the last one: the session ends once it is reached.
    pub fn finished(&self) -> bool {
        self.at + 1 == self.stops.len()
    }

    pub fn go(&mut self, forward: bool) -> Range<usize> {
        self.at = if forward { (self.at + 1).min(self.stops.len() - 1) } else { self.at.saturating_sub(1) };
        self.current()
    }

    /// Moves every range through the replacement of `start..old_end` by text up to `new_end`.
    pub fn edit(&mut self, start: usize, old_end: usize, new_end: usize) -> Edit {
        let inside = self.stops[self.at].iter().position(|r| start >= r.start && old_end <= r.end);
        let above = self.stops.iter().flatten().all(|r| old_end <= r.start);
        for (i, ranges) in self.stops.iter_mut().enumerate() {
            for (j, r) in ranges.iter_mut().enumerate() {
                *r = match inside {
                    Some(k) if i == self.at && j == k => r.start..r.end - old_end + new_end,
                    _ => shifted(r, start, old_end, new_end),
                };
            }
        }
        match inside {
            Some(k) => Edit::Inside(k),
            None if above => Edit::Before,
            None => Edit::Outside,
        }
    }

    /// The replacements, highest first, that make the mirrors of the current stop read what its range `of` holds
    /// now; the session's ranges already account for them.
    pub fn mirror(&mut self, of: usize, read: impl Fn(Range<usize>) -> String) -> Vec<(Range<usize>, String)> {
        let text = read(self.stops[self.at][of].clone());
        let mut todo: Vec<Range<usize>> = (0..self.stops[self.at].len())
            .filter(|&j| j != of && read(self.stops[self.at][j].clone()) != text)
            .map(|j| self.stops[self.at][j].clone())
            .collect();
        todo.sort_by_key(|r| std::cmp::Reverse(r.start));
        for r in &todo {
            let new_end = r.start + text.len();
            for (i, ranges) in self.stops.iter_mut().enumerate() {
                for q in ranges.iter_mut() {
                    *q = if q == r && i == self.at { r.start..new_end } else { shifted(q, r.start, r.end, new_end) };
                }
            }
        }
        todo.into_iter().map(|r| (r, text.clone())).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_without_stops() {
        assert_eq!(text("foo($1, ${2:bar})$0"), "foo(, bar)");
        assert_eq!(text("${1|a,b|} and ${2:x ${3:y}}"), "a and x y");
        assert_eq!(text("\\$x $TM_FILENAME end \\\\"), "$x  end \\");
        assert_eq!(text("price: $"), "price: $");
        assert_eq!(parse("plain").stops, Vec::<Vec<Range<usize>>>::new());
    }

    #[test]
    fn stops_in_visiting_order_with_mirrors() {
        let s = parse("for ${2:i} in ${1:0..n} { $2 $0 }");
        assert_eq!(s.text, "for i in 0..n { i  }");
        assert_eq!(s.stops, vec![vec![9..13], vec![4..5, 16..17], vec![18..18]]);
        let s = parse("fn $1($1) {}");
        assert_eq!(s.stops.len(), 2);
        let s = parse("a ${1:x} b $1");
        assert_eq!(s.text, "a x b x");
        assert_eq!(s.stops, vec![vec![2..3, 6..7], vec![7..7]]);
    }

    #[test]
    fn a_snippet_without_zero_ends_after_its_text() {
        assert_eq!(parse("f(${1:a})").stops, vec![vec![2..3], vec![4..4]]);
        assert!(Session::start(&parse("only$0"), 0).is_none());
    }

    #[test]
    fn session_moves_and_mirrors() {
        let mut s = Session::start(&parse("${1:a}+${1:a}=${2:b}"), 10).unwrap();
        assert_eq!(s.current(), 10..11);
        assert!(!s.finished());
        assert_eq!(s.edit(10, 11, 13), Edit::Inside(0));
        let read = |r: Range<usize>| if r == (14..15) { "a".to_string() } else { "xyz".to_string() };
        let edits = s.mirror(0, read);
        assert_eq!(edits, vec![(14..15, "xyz".to_string())]);
        assert_eq!(s.stops[0], vec![10..13, 14..17]);
        assert_eq!(s.stops[1], vec![18..19]);
        assert_eq!(s.go(true), 18..19);
        assert_eq!(s.go(false), 10..13);
        assert_eq!(s.edit(0, 0, 5), Edit::Before);
        assert_eq!(s.current(), 15..18);
        assert_eq!(s.edit(100, 100, 101), Edit::Outside);
    }
}
