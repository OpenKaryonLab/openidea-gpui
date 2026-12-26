//! Generate › Table of Contents in Markdown (`tableOfContents.ts` of the web): a list of links to the headings
//! between two `<!-- TOC -->` comments, as IDEA writes it. A list between such comments is brought up to date.

use super::{LanguageId, Syntax, parse};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use tree_sitter::Node;

const MARKER: &str = "<!-- TOC -->";
const MAX_TEXT: usize = 1_000_000;

struct Heading {
    row: usize,
    level: usize,
    link: String,
}

/// The text of a heading as rendered, and as Markdown that can stand inside a link: no links, images or HTML.
fn inline(source: &str) -> (String, String) {
    let (mut shown, mut label) = (String::new(), String::new());
    let mut rest = source;
    while let Some(c) = rest.chars().next() {
        let mut len = c.len_utf8();
        match c {
            '\\' if rest[1..].starts_with(|c: char| c.is_ascii_punctuation()) => {
                len = 2;
                shown.push_str(&rest[1..2]);
                label.push_str(&rest[..2]);
            }
            '`' => {
                let ticks = rest.len() - rest.trim_start_matches('`').len();
                let fence = &rest[..ticks];
                let code = rest[ticks..].find(fence).map(|end| &rest[ticks..ticks + end]);
                len = code.map_or(ticks, |code| code.len() + 2 * ticks);
                shown.push_str(code.map_or(fence, str::trim));
                label.push_str(&rest[..len]);
            }
            '!' if rest[1..].starts_with('[') && link(&rest[1..]).is_some() => {
                len = 1 + link(&rest[1..]).map_or(0, |(_, len)| len);
            }
            '[' => match link(rest) {
                Some((text, whole)) => {
                    let (inner, inner_label) = inline(text);
                    shown.push_str(&inner);
                    label.push_str(&inner_label);
                    len = whole;
                }
                None => {
                    shown.push('[');
                    label.push_str("\\[");
                }
            },
            ']' => {
                shown.push(']');
                label.push_str("\\]");
            }
            '<' if tag_len(rest).is_some() => len = tag_len(rest).unwrap_or(1),
            // Emphasis: what the marks enclose is shown without them.
            '*' | '~' => label.push(c),
            '_' if !inside_word(source, source.len() - rest.len()) => label.push(c),
            _ => {
                shown.push(c);
                label.push(c);
            }
        }
        rest = &rest[len..];
    }
    (shown, label)
}

fn inside_word(text: &str, at: usize) -> bool {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    word(text[..at].chars().next_back()) && word(text[at + 1..].chars().next())
}

/// `[text](target)` or `[text][label]` at the start of `source`: the text, and the length of it all.
fn link(source: &str) -> Option<(&str, usize)> {
    let close = matching(source, '[', ']')?;
    let after = &source[close + 1..];
    let target = match after.chars().next()? {
        '(' => matching(after, '(', ')')?,
        '[' => matching(after, '[', ']')?,
        _ => return None,
    };
    Some((&source[1..close], close + 1 + target + 1))
}

fn matching(text: &str, open: char, close: char) -> Option<usize> {
    let (mut depth, mut escaped) = (0usize, false);
    for (i, c) in text.char_indices() {
        if !escaped && c == open {
            depth += 1;
        } else if !escaped && c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        escaped = c == '\\' && !escaped;
    }
    None
}

/// The length of the HTML tag or comment at the start of `source`.
fn tag_len(source: &str) -> Option<usize> {
    if source.starts_with("<!--") {
        return source.find("-->").map(|i| i + 3);
    }
    let name = source[1..].strip_prefix('/').unwrap_or(&source[1..]);
    let end = source.find('>')?;
    // `<https://…>` is a link that shows its address.
    let tag = name.starts_with(|c: char| c.is_ascii_alphabetic()) && !source[..end].contains("://");
    tag.then_some(end + 1)
}

/// The anchor of a heading as GitHub names it; `slugs` holds those of the headings before it.
fn anchor(slugs: &mut HashMap<String, usize>, shown: &str) -> String {
    let mark = |c: char| matches!(c, '\u{300}'..='\u{36f}' | '\u{610}'..='\u{61a}' | '\u{64b}'..='\u{65f}' | '\u{900}'..='\u{dff}' | '\u{fe0f}');
    let base: String = shown
        .to_lowercase()
        .chars()
        .filter(|&c| c.is_alphanumeric() || c.is_whitespace() || matches!(c, '-' | '_') || mark(c))
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .collect();
    let mut suffix = slugs.get(&base).copied().unwrap_or(0);
    let mut id = base.clone();
    while slugs.contains_key(&id) {
        suffix += 1;
        id = format!("{base}-{suffix}");
    }
    slugs.insert(base, suffix);
    slugs.insert(id.clone(), 0);
    id
}

/// The top-level blocks of a document: a heading's section is not a block of its own.
fn blocks<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if child.kind() == "section" { blocks(child, out) } else { out.push(child) }
    }
}

/// Lines `first..=last` of a block, without the blank lines at its end.
fn rows(text: &str, node: &Node) -> (usize, usize) {
    let first = node.start_position().row;
    let lines = text[node.byte_range()].trim_end().matches('\n').count();
    (first, first + lines)
}

/// The text, level and rest of a heading node.
fn heading(text: &str, node: &Node) -> Option<(usize, String)> {
    let mut cursor = node.walk();
    let kinds: Vec<Node> = node.children(&mut cursor).collect();
    let level = kinds.iter().find_map(|n| {
        let kind = n.kind();
        let digit = kind.strip_prefix("atx_h").or_else(|| kind.strip_prefix("setext_h"))?;
        digit.chars().next()?.to_digit(10)
    })?;
    let content = node.child_by_field_name("heading_content");
    let content = content.map_or("", |n| &text[n.byte_range()]).trim();
    // A closing sequence of `#`.
    let closed = content.trim_end_matches('#');
    let content = if closed.is_empty() || closed.ends_with([' ', '\t']) { closed.trim_end() } else { content };
    Some((level as usize, content.split_whitespace().collect::<Vec<_>>().join(" ")))
}

fn is_item(line: &str) -> bool {
    let line = line.trim_start();
    let mark = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let rest = if mark.len() < line.len() { mark.strip_prefix(['.', ')']) } else { mark.strip_prefix(['-', '*', '+']) };
    rest.is_some_and(|r| r.is_empty() || r.starts_with(char::is_whitespace))
}

type Edits = Vec<(Range<usize>, String)>;

impl Syntax {
    /// The edits that bring the tables of contents of a Markdown `text` up to date, or insert one at `caret` when it
    /// has none; and whether it had one. `None` when it has no heading to list.
    pub fn markdown_toc(&self, text: &str, caret: usize) -> Option<(Edits, bool)> {
        let grammar = self.grammar(&LanguageId::new("markdown"))?;
        if text.len() > MAX_TEXT || !text.is_char_boundary(caret) {
            return None;
        }
        let tree = parse(&grammar.language, text, None)?;
        let mut all = Vec::new();
        blocks(tree.root_node(), &mut all);
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        let line = |row: usize| {
            let from = starts[row];
            from..starts.get(row + 1).map_or(text.len(), |next| next - 1)
        };
        let row_of = |at: usize| starts.partition_point(|s| *s <= at) - 1;

        let (mut slugs, mut headings) = (HashMap::new(), Vec::new());
        let (mut markers, mut html_ends) = (Vec::new(), HashSet::new());
        let mut front = 0;
        for node in &all {
            let (first, last) = rows(text, node);
            match node.kind() {
                "minus_metadata" | "plus_metadata" => front = (last + 1).min(starts.len() - 1),
                "atx_heading" | "setext_heading" => {
                    let Some((level, source)) = heading(text, node) else { continue };
                    let (shown, label) = inline(&source);
                    let anchor = anchor(&mut slugs, &shown);
                    let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
                    if !anchor.is_empty() && !label.is_empty() {
                        headings.push(Heading { row: first, level, link: format!("[{label}](#{anchor})") });
                    }
                }
                "fenced_code_block" | "indented_code_block" => {}
                kind => {
                    if kind == "html_block" {
                        html_ends.insert(last);
                    }
                    markers.extend((first..=last).filter(|r| text[line(*r)].trim_end() == MARKER));
                }
            }
        }

        // The list between two markers, possibly under a title; not one that holds something else, as after a marker
        // that lost its pair.
        let mut tables: Vec<(usize, usize, Range<usize>)> = Vec::new();
        let mut i = 0;
        while i + 1 < markers.len() {
            let (start, end) = (markers[i], markers[i + 1]);
            let between: Vec<usize> = (start + 1..end).collect();
            let list = between.iter().position(|r| is_item(&text[line(*r)]));
            let title = between[..list.unwrap_or(between.len())].iter().any(|r| !text[line(*r)].trim().is_empty());
            let items = list.map_or(&[][..], |at| &between[at..]);
            let strange = items.windows(2).any(|pair| {
                let (before, l) = (&text[line(pair[0])], &text[line(pair[1])]);
                !l.trim().is_empty() && !l.starts_with(char::is_whitespace) && !is_item(l) && before.trim().is_empty()
            });
            let links = items.iter().any(|r| text[line(*r)].contains("](#"));
            i += 1;
            if strange || (title && !links) {
                continue;
            }
            let from = if title { starts[items[0]] } else { starts[start + 1] };
            tables.push((start, end, from..starts[end]));
            i += 1;
        }

        let mut parents: Vec<usize> = Vec::new();
        let mut items = String::new();
        for h in headings.iter().filter(|h| !tables.iter().any(|(start, end, _)| *start < h.row && h.row < *end)) {
            while parents.last().is_some_and(|p| *p >= h.level) {
                parents.pop();
            }
            items.push_str(&format!("{}* {}\n", "  ".repeat(parents.len()), h.link));
            parents.push(h.level);
        }
        if items.is_empty() {
            return None;
        }
        if !tables.is_empty() {
            let stale = tables.into_iter().filter(|(_, _, range)| text[range.clone()] != items);
            return Some((stale.map(|(_, _, range)| (range, items.clone())).collect(), true));
        }
        let toc = format!("{MARKER}\n{items}{MARKER}");
        if let Some(marker) = markers.first() {
            return Some((vec![(line(*marker), toc)], true));
        }
        let at = caret.max(if front > 0 { starts[front] } else { 0 });
        let row = row_of(at);
        let around = all.iter().map(|n| rows(text, n)).find(|(first, last)| *first <= row && row <= *last);
        let (first, last) = around.unwrap_or((row, row));
        let block = starts[first]..line(last).end;
        let edit = if text[block.clone()].trim().is_empty() {
            let after_html = first > 0 && html_ends.contains(&(first - 1));
            (block, if after_html { format!("\n{toc}") } else { toc })
        } else if at == block.start {
            (at..at, format!("{toc}\n"))
        } else {
            let gap = if html_ends.contains(&last) { "\n\n" } else { "\n" };
            (block.end..block.end, format!("{gap}{toc}"))
        };
        Some((vec![edit], false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toc(marked: &str) -> Option<String> {
        let at = marked.find('¦').unwrap_or(0);
        let mut text = marked.replacen('¦', "", 1);
        let (edits, _) = Syntax::new().markdown_toc(&text, at)?;
        for (range, insert) in edits.into_iter().rev() {
            text.replace_range(range, &insert);
        }
        Some(text)
    }

    #[test]
    fn a_table_is_inserted_at_the_caret() {
        assert_eq!(
            toc("# Guide\n¦\n## Set up\n\n### Linux\n\n## Use it\n").as_deref(),
            Some(
                "# Guide\n<!-- TOC -->\n* [Guide](#guide)\n  * [Set up](#set-up)\n    * [Linux](#linux)\n  * [Use it](#use-it)\n<!-- TOC -->\n## Set up\n\n### Linux\n\n## Use it\n"
            )
        );
        assert_eq!(toc("¦# A\n").as_deref(), Some("<!-- TOC -->\n* [A](#a)\n<!-- TOC -->\n# A\n"));
        assert_eq!(
            toc("# A\ntext¦ more\n").as_deref(),
            Some("# A\ntext more\n<!-- TOC -->\n* [A](#a)\n<!-- TOC -->\n")
        );
        assert_eq!(toc("text\n"), None);
    }

    #[test]
    fn front_matter_stays_first() {
        assert_eq!(
            toc("¦---\ntitle: a\n---\n# A\n").as_deref(),
            Some("---\ntitle: a\n---\n<!-- TOC -->\n* [A](#a)\n<!-- TOC -->\n# A\n")
        );
    }

    #[test]
    fn an_old_table_is_brought_up_to_date() {
        let doc = |list: &str| format!("<!-- TOC -->\n{list}<!-- TOC -->\n\n# One\n\n# Two\n");
        let right = "* [One](#one)\n* [Two](#two)\n";
        assert_eq!(toc(&doc("* [One](#one)\n")), Some(doc(right)));
        assert_eq!(toc(&doc("")), Some(doc(right)));
        assert_eq!(Syntax::new().markdown_toc(&doc(right), 0), Some((Vec::new(), true)));
        assert_eq!(toc(&doc("**Contents**\n\n* [One](#one)\n")), Some(doc(&format!("**Contents**\n\n{right}"))));
    }

    #[test]
    fn code_blocks_hold_no_headings_and_quotes_none_either() {
        assert_eq!(
            toc("# A¦\n\n```sh\n# comment\n```\n\n> # Q\n").as_deref(),
            Some("# A\n<!-- TOC -->\n* [A](#a)\n<!-- TOC -->\n\n```sh\n# comment\n```\n\n> # Q\n")
        );
    }

    #[test]
    fn links_and_anchors_follow_the_visible_text() {
        let link = |source: &str| {
            let all = toc(&format!("{source}\n¦\n")).unwrap();
            all.lines().find(|l| l.starts_with("* ")).unwrap()[2..].to_owned()
        };
        assert_eq!(link("# Use `a_b` **now** ##"), "[Use `a_b` **now**](#use-a_b-now)");
        assert_eq!(link("# [Docs](https://x.y/a(b)) & more"), "[Docs & more](#docs--more)");
        assert_eq!(link("# A [b] <br> c!"), "[A \\[b\\] c!](#a-b--c)");
        assert_eq!(link("# Привет, мир"), "[Привет, мир](#привет-мир)");
        assert_eq!(link("Two words\n==="), "[Two words](#two-words)");
        assert_eq!(link("# snake_case_name"), "[snake_case_name](#snake_case_name)");
        let twice = toc("# A\n¦\n# A\n").unwrap();
        assert!(twice.contains("* [A](#a)\n* [A](#a-1)\n"), "{twice}");
    }
}
