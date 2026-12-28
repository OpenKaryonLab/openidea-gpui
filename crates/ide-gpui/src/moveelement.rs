//! Move Element Left / Right: swaps the element at the caret with its neighbour in the enclosing comma-separated list,
//! such as call arguments, parameters, and entries of array and object literals.

use crate::actions::{Out, Sel};
use crate::literals::{Kind, literal_at};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::Node;

const OPEN: &str = "([{";
const CLOSE: &str = ")]}";
/// Longer lists are not scanned.
const MAX_SCAN: usize = 20_000;

struct Lists<'t> {
    text: &'t str,
    root: Option<Node<'t>>,
    /// The comment the caret is in: a list there is searched for too.
    comment: Option<usize>,
}

fn closer(open: u8) -> u8 {
    CLOSE.as_bytes()[OPEN.bytes().position(|c| c == open).unwrap_or(0)]
}

impl<'t> Lists<'t> {
    fn new(text: &'t str, root: Option<Node<'t>>, at: usize) -> Self {
        let comment = root.and_then(|r| literal_at(r, at)).filter(|(_, kind)| *kind == Kind::Comment);
        Self { text, root, comment: comment.map(|(node, _)| node.id()) }
    }

    /// The end of the string or comment around the character at `at`.
    fn literal_end(&self, at: usize) -> Option<usize> {
        let (node, _) = literal_at(self.root?, at)?;
        (self.comment != Some(node.id())).then(|| node.end_byte())
    }

    fn bracket(&self, at: usize) -> Option<(u8, bool)> {
        let c = self.text.as_bytes()[at];
        let opens = OPEN.as_bytes().contains(&c);
        ((opens || CLOSE.as_bytes().contains(&c)) && self.literal_end(at).is_none()).then_some((c, opens))
    }

    /// The offsets of the innermost brackets around `pos`.
    fn around(&self, pos: usize) -> Option<Range<usize>> {
        let mut stack = Vec::new();
        for p in (pos.saturating_sub(MAX_SCAN)..pos).rev() {
            let Some((c, opens)) = self.bracket(p) else { continue };
            if !opens {
                stack.push(c);
            } else if let Some(close) = stack.pop() {
                if close != closer(c) {
                    return None;
                }
            } else if let Some(end) = self.closing(p, c).filter(|end| *end >= pos) {
                return Some(p..end);
            }
        }
        None
    }

    fn closing(&self, open: usize, c: u8) -> Option<usize> {
        let mut depth = 0;
        for p in open + 1..self.text.len().min(open + MAX_SCAN) {
            match self.bracket(p) {
                Some((b, true)) if b == c => depth += 1,
                Some((b, false)) if b == closer(c) && depth == 0 => return Some(p),
                Some((b, false)) if b == closer(c) => depth -= 1,
                _ => {}
            }
        }
        None
    }

    /// The end of the type arguments (`<String, Integer>`) or of the JSX element that `<` at `at` opens; `None` for a
    /// comparison. The text has the last word, as `a < b, c > (d)` is also read as a generic call: type arguments have
    /// no space inside their brackets, start with no number, hold no spaced operator, and no operand follows them.
    fn angle_end(&self, at: usize, to: usize) -> Option<usize> {
        static OPERATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s(?:&&|\|\||[-+*/%])\s|[ \t]$").unwrap());
        let mut node = self.root.and_then(|r| r.descendant_for_byte_range(at, at + 1));
        let parsed = node.and_then(|n| n.parent()).is_some_and(|p| p.parent().is_some());
        let (mut typed, mut element) = (false, None);
        while let Some(n) = node.filter(|n| n.start_byte() == at && n.parent().is_some()) {
            if n.kind().starts_with("jsx_") && n.end_byte() > at + 1 && n.end_byte() <= to {
                element = Some(n.end_byte());
            }
            typed |= n.end_byte() > at + 1 && self.text[..n.end_byte()].ends_with('>');
            node = n.parent();
        }
        if element.is_some() {
            return element;
        }
        let before = self.text[..at].chars().next_back();
        if !(if parsed { typed } else { before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '>')) }) {
            return None;
        }
        let text = &self.text[at..to];
        let bytes = text.as_bytes();
        if bytes.get(1).is_some_and(|c| matches!(c, b' ' | b'\t' | b'<' | b'=') || c.is_ascii_digit()) {
            return None;
        }
        let mut open = Vec::new();
        for (i, &c) in bytes.iter().enumerate() {
            match c {
                b'<' | b'(' | b'[' => open.push(c),
                b')' | b']' => {
                    if open.pop().is_none_or(|o| o == b'<' || closer(o) != c) {
                        return None;
                    }
                }
                // `->` and `=>` belong to a function type.
                b'>' if !matches!(bytes[i - 1], b'-' | b'=') => {
                    if open.pop() != Some(b'<') {
                        return None;
                    }
                    if open.is_empty() {
                        let next = text[i + 1..].chars().next();
                        let ends = next.is_none_or(|c| c.is_whitespace() || "),.?:[(&*]".contains(c));
                        return (ends && !OPERATOR.is_match(&text[..i])).then_some(at + i + 1);
                    }
                }
                b';' | b'{' | b'}' | b'"' if !parsed => return None,
                _ => {}
            }
        }
        None
    }

    /// The elements between `from` and `to`, without the blanks around them.
    fn elements(&self, from: usize, to: usize) -> Vec<Range<usize>> {
        let mut out = Vec::new();
        let mut push = |r: Range<usize>| {
            let raw = &self.text[r.clone()];
            let start = r.start + raw.len() - raw.trim_start().len();
            let element = start..start + raw.trim().len();
            if !element.is_empty() {
                out.push(element);
            }
        };
        let (mut start, mut depth, mut quote, mut i) = (from, 0, None, from);
        while i < to {
            let c = self.text.as_bytes()[i];
            i += 1;
            if let Some(q) = quote {
                if c == b'\\' {
                    i += 1;
                } else if c == q {
                    quote = None;
                }
                continue;
            }
            if !b"\"'`,<()[]{}/#-$@".contains(&c) {
                continue;
            }
            if let Some(end) = self.literal_end(i - 1) {
                i = end.max(i);
                continue;
            }
            match c {
                b'"' | b'\'' | b'`' if !self.lifetime(i - 1) => quote = Some(c),
                b'<' => i = self.angle_end(i - 1, to).unwrap_or(i),
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b',' if depth == 0 => {
                    push(start..i - 1);
                    start = i;
                }
                _ => {}
            }
        }
        push(start..to);
        out
    }

    /// Whether the quote at `at` starts a Rust lifetime (`'a`).
    fn lifetime(&self, at: usize) -> bool {
        let node = self.root.and_then(|r| r.descendant_for_byte_range(at, at + 1));
        node.is_some_and(|n| n.kind() == "lifetime" || n.parent().is_some_and(|p| p.kind() == "lifetime"))
    }
}

/// Swaps the element at the caret with the next (`right`) or the previous one; the caret stays in it.
pub fn swap(text: &str, sels: &[Sel], right: bool, root: Option<Node>) -> Option<Out> {
    let [Sel { head: pos, .. }] = *sels else { return None };
    let lists = Lists::new(text, root, pos);
    // The innermost list with more than one element: in `f(g(x), y)` at `x`, `g(x)` moves.
    let (mut items, mut at) = (Vec::new(), pos);
    for _ in 0..16 {
        let list = lists.around(at)?;
        items = lists.elements(list.start + 1, list.end);
        if items.len() > 1 {
            break;
        }
        at = list.start;
    }
    // The last element that starts at or before the caret.
    let i = items.iter().rposition(|r| r.start <= pos).unwrap_or(0);
    let j = if right { i + 1 } else { i.checked_sub(1)? };
    let (item, other) = (items.get(i)?.clone(), items.get(j)?.clone());
    let start = if right { other.end - item.len() } else { other.start };
    let caret = start + pos.saturating_sub(item.start).min(item.len());
    let mut edits = vec![(item.clone(), text[other.clone()].to_owned()), (other, text[item].to_owned())];
    edits.sort_by_key(|(r, _)| r.start);
    Some(Out { edits, sels: vec![Sel::caret(caret)] })
}

#[cfg(test)]
mod tests {
    use super::{Sel, swap};

    fn moved(language: &str, marked: &str, right: bool) -> String {
        let at = marked.find('|').unwrap();
        let mut text = marked.replacen('|', "", 1);
        let sels = [Sel::caret(at)];
        let out = crate::smartkeys::parsed(language, &text, |root| Some(swap(&text, &sels, right, Some(root))))
            .unwrap_or_else(|| swap(&text, &sels, right, None));
        let Some(out) = out else { return marked.to_owned() };
        out.edits.iter().rev().for_each(|(r, new)| text.replace_range(r.clone(), new));
        text.insert(out.sels[0].head, '|');
        text
    }

    #[test]
    fn an_element_changes_places_with_its_neighbour() {
        for (right, from, to) in [
            (true, "f(a|lpha, b)", "f(b, a|lpha)"),
            (false, "f(alpha, b|eta)", "f(b|eta, alpha)"),
            (true, "f(g(|x), y)", "f(y, g(|x))"),
            (false, "f(\"a, b\", [1, 2], |c)", "f(\"a, b\", |c, [1, 2])"),
            (true, "f(a, |b)", "f(a, |b)"),
            (false, "[\n  one,\n  |two,\n]", "[\n  |two,\n  one,\n]"),
            (false, "x=[é, |ü]", "x=[|ü, é]"),
        ] {
            for language in ["plaintext", "javascript"] {
                assert_eq!(moved(language, from, right), to, "{language}");
            }
        }
    }

    #[test]
    fn type_arguments_and_literals_stay_whole() {
        for (language, from, to) in [
            (
                "java",
                "class A { void f(Map<String, List<Integer>> m, int |x) {} }",
                "class A { void f(int |x, Map<String, List<Integer>> m) {} }",
            ),
            (
                "java",
                "class A { void f(int x, Map<String, |Integer> m) {} }",
                "class A { void f(Map<String, |Integer> m, int x) {} }",
            ),
            ("typescript", "f(new Map<string, () => void>(), |x)", "f(|x, new Map<string, () => void>())"),
            (
                "typescript",
                "function f(m: Record<\"a\", { b: 1 }>, |x) {}",
                "function f(|x, m: Record<\"a\", { b: 1 }>) {}",
            ),
            (
                "typescript",
                "function f(m: Map<\n  string,\n  number\n>, |x) {}",
                "function f(|x, m: Map<\n  string,\n  number\n>) {}",
            ),
            ("cpp", "void f(std::map<int, char> m, int |x);", "void f(int |x, std::map<int, char> m);"),
            ("rust", "fn f(m: HashMap<String, i32>, |x: i32) {}", "fn f(|x: i32, m: HashMap<String, i32>) {}"),
            ("rust", "fn f<'a>(x: &'a str, y: &'a str, |z: i32) {}", "fn f<'a>(x: &'a str, |z: i32, y: &'a str) {}"),
            (
                "kotlin",
                "fun f(m: Map<String, (Int) -> Unit>, |x: Int) {}",
                "fun f(|x: Int, m: Map<String, (Int) -> Unit>) {}",
            ),
            (
                "csharp",
                "class A { void F(Dictionary<string, List<int>> m, int |x) {} }",
                "class A { void F(int |x, Dictionary<string, List<int>> m) {} }",
            ),
            ("typescriptreact", "f(<b a={[1, 2]}>x, y</b>, |z)", "f(|z, <b a={[1, 2]}>x, y</b>)"),
            ("python", "f(a, # don't, (stop\n  b, |c)", "f(a, |c, # don't, (stop\n  b)"),
            ("kotlin", "fun f() { f(a, /* don't, stop */ b, |c) }", "fun f() { f(a, |c, /* don't, stop */ b) }"),
            ("kotlin", "// f(a, |b)", "// f(|b, a)"),
            ("yaml", "x: [\"a, b\", |c]", "x: [|c, \"a, b\"]"),
            ("javascript", "f(css`transition: a 1s, b 2s`, |c)", "f(|c, css`transition: a 1s, b 2s`)"),
            ("javascript", "x = `${f(a, |b)}`", "x = `${f(|b, a)}`"),
            ("markdown", "`f(\"a, b\", |c)`", "`f(|c, \"a, b\")`"),
        ] {
            assert_eq!(moved(language, from, false), to, "{language}");
        }
        for language in ["java", "typescript", "rust", "kotlin", "csharp"] {
            assert_eq!(moved(language, "f(a < b, c > |d)", false), "f(c > |d, a < b)", "{language}");
            assert_eq!(moved(language, "f(a<b, c>|d)", false), "f(c>|d, a<b)", "{language}");
        }
        for language in ["typescript", "cpp", "kotlin"] {
            assert_eq!(moved(language, "f(i < n && x, j > (d), |e)", false), "f(i < n && x, |e, j > (d))");
            assert_eq!(moved(language, "f(i<10, j>(d), |e)", false), "f(i<10, |e, j>(d))");
            assert_eq!(moved(language, "f(i<n, j>-1, |e)", false), "f(i<n, |e, j>-1)");
        }
    }
}
