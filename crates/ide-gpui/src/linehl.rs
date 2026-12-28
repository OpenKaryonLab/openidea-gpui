//! Highlighting for languages read line by line, without a grammar: go.mod and go.work, the text format of Protocol
//! Buffers, AsciiDoc and Gherkin feature files. The rules are those of the web's stream parsers (`core/cm/gomod.ts`,
//! `textproto.ts`, `asciidoc.ts`, `gherkin.ts`).

use crate::helm::Token;
use fancy_regex::Regex as Fancy;
use gpui_kit::component::input::FoldRange;
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

type Parts = (String, Vec<Range<usize>>, Vec<Token>);

/// The tokens of a text, which cover all of it.
struct Out {
    tokens: Vec<Token>,
}

impl Out {
    fn put(&mut self, range: Range<usize>, name: &'static str) {
        if !range.is_empty() {
            self.tokens.push((range, name));
        }
    }
}

/// Runs `line` over each line of `text` (without its end) and where it starts.
fn lines(text: &str, mut line: impl FnMut(&str, usize, &mut Out)) -> Parts {
    let mut out = Out { tokens: Vec::new() };
    let mut start = 0;
    for whole in text.split_inclusive('\n') {
        line(whole.trim_end_matches(['\r', '\n']), start, &mut out);
        start += whole.len();
    }
    let masked = text.bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }).collect();
    // The text between the tokens keeps the style of plain text.
    let regions = out.tokens.iter().map(|(range, _)| range.clone()).collect();
    (masked, regions, out.tokens)
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The length of the characters `rest` starts with that `is` accepts.
fn run(rest: &str, is: impl Fn(char) -> bool) -> usize {
    rest.find(|c| !is(c)).unwrap_or(rest.len())
}

/// go.mod and go.work: directives (`tool` since Go 1.24, `ignore` since Go 1.25), module paths and versions.
pub(crate) fn go_mod(text: &str) -> Parts {
    const KEYWORDS: &[&str] =
        &["module", "go", "toolchain", "godebug", "require", "replace", "exclude", "retract", "tool", "ignore", "use"];
    // v1.2.3, 1.22, v0.0.0-2023…, v4.4.0+incompatible, and Go releases: 1.26rc1.
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:v?[0-9]+(?:\.[0-9]+)*(?:[+-][a-zA-Z0-9_.-]+)*|[0-9]+\.[0-9]+(?:\.[0-9]+)?[a-z]+[0-9]+)$")
            .unwrap()
    });
    static STRING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^(?:"(?:[^"\\]|\\.)*"|`[^`]*`)"#).unwrap());
    let (mut directive, mut block) = (false, false);
    lines(text, |line, start, out| {
        directive &= block;
        // After a module path: a version, not another directive.
        let mut path = false;
        let mut at = 0;
        while at < line.len() {
            let rest = &line[at..];
            let (len, name) = match rest.as_bytes()[0] {
                b' ' | b'\t' => (1, ""),
                b'/' if rest.starts_with("//") => (rest.len(), "comment"),
                b'=' if rest.starts_with("=>") => {
                    path = false;
                    (2, "operator")
                }
                c @ (b'(' | b')') => {
                    block = c == b'(';
                    directive &= block;
                    (1, "punctuation.bracket")
                }
                b'[' | b']' => (1, "punctuation.bracket"),
                b',' => (1, "punctuation.delimiter"),
                _ => match STRING.find(rest) {
                    Some(string) => (string.len(), "string"),
                    None => {
                        let len = run(rest, |c| !c.is_whitespace() && !"()[],".contains(c)).max(
                            // Another kind of space.
                            rest.chars().next().filter(|c| c.is_whitespace()).map_or(1, char::len_utf8),
                        );
                        let word = &rest[..len];
                        if !path && KEYWORDS.contains(&word) {
                            directive = true;
                            (len, "keyword")
                        } else if VERSION.is_match(word) {
                            path = false;
                            (len, "number")
                        } else {
                            path |= directive;
                            (len, if directive { "string" } else { "" })
                        }
                    }
                },
            };
            out.put(start + at..start + at + len, name);
            at += len;
        }
    })
}

/// The Protocol Buffers text format, as its specification tokenizes it: field names before `:`, `{` or `<`,
/// `[extension]` and `[type.googleapis.com/Any]` names, and identifier values (enums, `true`).
pub(crate) fn textproto(text: &str) -> Parts {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^-?(?:0[xX][0-9a-fA-F]+|(?:[0-9]+\.?[0-9]*|\.[0-9]+)(?:[eE][+-]?[0-9]+)?[fF]?)").unwrap()
    });
    static ATOM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:-?(?:inf|infinity|nan)|true|false|t|f)$").unwrap());
    static NEGATIVE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)^-\s*(?:inf|infinity|nan)\b").unwrap());
    let word = |rest: &str| match rest.starts_with(|c: char| c.is_ascii_digit()) {
        true => 0,
        false => run(rest, |c| c.is_ascii_alphanumeric() || c == '_'),
    };
    // The next token is a value, after `:`; a field name was just read, so `[` opens its list and no extension name; the
    // closing brackets of what is open, innermost last.
    let (mut after_colon, mut after_name, mut closers) = (false, false, String::new());
    lines(text, |line, start, out| {
        let mut at = 0;
        while at < line.len() {
            let rest = &line[at..];
            let c = rest.chars().next().unwrap_or(' ');
            let mut put = |len: usize, name: &'static str| {
                out.put(start + at..start + at + len, name);
                at += len;
            };
            if c.is_whitespace() {
                put(c.len_utf8(), "");
                continue;
            }
            if c == '#' {
                put(rest.len(), "comment");
                continue;
            }
            let named = std::mem::take(&mut after_name);
            // Inside a list everything is a value, up to the fields of a message in it.
            let value = after_colon || closers.ends_with(']');
            if c == '[' && !value && !named {
                put(rest.find(']').map_or(rest.len(), |end| end + 1), "property");
                after_name = true;
                continue;
            }
            if c == ':' {
                put(1, "punctuation.delimiter");
                after_colon = true;
                continue;
            }
            if !value && word(rest) > 0 {
                put(word(rest), "property");
                after_name = true;
                continue;
            }
            after_colon = false;
            match c {
                '"' | '\'' => put(crate::helm::string_end(rest.as_bytes(), 0).min(rest.len()), "string"),
                '{' | '<' | '[' => {
                    closers.push(match c {
                        '{' => '}',
                        '<' => '>',
                        _ => ']',
                    });
                    put(1, "punctuation.bracket");
                }
                ']' | '}' | '>' => {
                    // Closes what is still open inside it too; a stray bracket closes nothing.
                    if let Some(open) = closers.rfind(c) {
                        closers.truncate(open);
                    }
                    put(1, "punctuation.bracket");
                }
                ',' | ';' => put(1, "punctuation.delimiter"),
                _ => {
                    if let Some(number) = NUMBER.find(rest).filter(|_| value) {
                        put(number.len(), "number");
                    } else if value && word(rest) > 0 {
                        let len = word(rest);
                        put(len, if ATOM.is_match(&rest[..len]) { "constant.builtin" } else { "constant" });
                    } else if let Some(atom) = NEGATIVE.find(rest).filter(|_| value) {
                        put(atom.len(), "constant.builtin");
                    } else {
                        // `- 5`: the number is still to come.
                        after_colon = value;
                        put(c.len_utf8(), "");
                    }
                }
            }
        }
    })
}

/// A message or a list that opens at the end of a line folds to its closing bracket.
pub(crate) fn textproto_folds(text: &str, tokens: &[Token]) -> Vec<FoldRange> {
    let rows: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let row = |at: usize| rows.partition_point(|r| *r <= at) - 1;
    let (mut open, mut out) = (Vec::new(), Vec::new());
    let brackets = tokens.iter().filter(|(_, name)| *name == "punctuation.bracket");
    for (range, _) in brackets {
        let bracket = text.as_bytes()[range.start];
        if let Some(close) = b"{<[".iter().position(|b| *b == bracket).map(|i| b"}>]"[i]) {
            let end = text[range.end..].find('\n').map_or(text.len(), |i| range.end + i);
            let rest = text[range.end..end].trim_start();
            open.push((close, row(range.start), rest.is_empty() || rest.starts_with('#')));
        } else if let Some(at) = open.iter().rposition(|(close, ..)| *close == bracket) {
            let (_, from, last) = open[at];
            open.truncate(at);
            let to = row(range.start);
            if last && to > from {
                out.push(FoldRange::new(from, to));
            }
        }
    }
    out.sort_by_key(|f| (f.start_line, f.end_line));
    out
}

/// The state of an AsciiDoc text between its lines.
struct AsciiDoc {
    /// The delimiter line that ends the open listing, literal, passthrough or comment block.
    verbatim: Option<String>,
    /// Delimiters of the open blocks whose content is formatted as usual, innermost last.
    blocks: Vec<String>,
    /// The previous line belongs to a paragraph or list item.
    paragraph: bool,
    /// The previous line, when it is a title if this one underlines it.
    title: Option<String>,
    /// The previous line is blank.
    blank: bool,
    /// A list is open: its items and the text attached to them can't be titles.
    list: bool,
    /// The previous line is an attribute entry continued by a trailing backslash.
    entry: bool,
}

/// `line` is `at_least` times or more the character `mark` and nothing else.
fn repeated(line: &str, marks: &str, at_least: usize) -> bool {
    let Some(mark) = line.chars().next().filter(|c| marks.contains(*c)) else { return false };
    line.len() >= at_least && line.chars().all(|c| c == mark)
}

/// A thematic break or a page break.
fn is_break(line: &str) -> bool {
    if repeated(line, "'<", 3) {
        return true;
    }
    let Some(mark) = line.chars().next().filter(|c| "-*_".contains(*c)) else { return false };
    let gap = line[1..].len() - line[1..].trim_start_matches(' ').len();
    line == format!("{mark}{0}{mark}{0}{mark}", " ".repeat(gap))
}

/// Whether `line` underlines `title` (`Title` over `-----`) rather than opening a block.
fn underlines(line: &str, title: &str) -> bool {
    repeated(line, "=-~^+", 1)
        && !title.starts_with('.')
        && title.contains(char::is_alphanumeric)
        && title.chars().count().abs_diff(line.len()) < 2
}

impl AsciiDoc {
    /// Without a `+` line, a block next to an item or after a blank line is outside the list.
    fn end_list(&mut self, ends: bool) {
        self.list &= !(ends && self.blocks.is_empty());
    }

    /// The colour of a line that is one token, `None` for a line of text.
    fn whole_line(&mut self, line: &str) -> Option<&'static str> {
        /// Block attributes (`[source,java]`) or an anchor (`[[id]]`): they end a paragraph.
        static ATTRIBUTES: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"^\[(?:[\p{L}\p{N}_.#%{,"'].*|\[.*\])?\]$"#).unwrap());
        /// A block title (`.Title`) or a block macro.
        static ONE_LINE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^(?:\.\.?[^\s.].*|(?:image|video|audio|toc)::.*\])$").unwrap());
        /// Lines the preprocessor takes out before blocks are read.
        static DIRECTIVE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^(?:ifn?def|ifeval|endif|include)::").unwrap());
        static ENTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^:!?[A-Za-z0-9_-]+!?:").unwrap());
        /// An item of any list, also `term::` and `<1>`.
        static ITEM: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(?:\s*(?:\*+|-|•|\.+|[0-9]+\.|[A-Za-z]\.|[ivxIVX]+\))\s+\S|<(?:[0-9]+|\.)>\s+\S|\s*[^\s/].*?(?::{2,4}|;;)(?:\s|$))").unwrap()
        });
        let line = line.trim_end();
        if let Some(open) = &self.verbatim {
            let comment = open.starts_with('/');
            if line != open {
                return Some(if comment { "comment" } else { "text.literal" });
            }
            self.verbatim = None;
            return Some(if comment { "comment" } else { "punctuation.special" });
        }
        let (paragraph, blank) = (std::mem::take(&mut self.paragraph), self.blank);
        let (title, entry) = (self.title.take(), std::mem::take(&mut self.entry));
        self.blank = line.is_empty();
        if line.is_empty() {
            return None;
        }
        if entry || ENTRY.is_match(line) {
            self.paragraph = paragraph;
            self.entry = !paragraph && line.ends_with(" \\");
            return Some("attribute");
        }
        if title.is_some_and(|title| underlines(line, &title)) {
            self.list = false;
            return Some("title");
        }
        let fence = line.strip_prefix("```").is_some_and(|rest| !rest.contains('`'));
        if fence || repeated(line, "-.+/", 4) {
            self.end_list(blank || paragraph);
            self.verbatim = Some(if fence { "```".to_owned() } else { line.to_owned() });
            return Some(if line.starts_with('/') { "comment" } else { "punctuation.special" });
        }
        let table = line.starts_with(['|', ',', ':', '!']) && repeated(&line[1..], "=", 3);
        if line == "--" || table || repeated(line, "=*_", 4) {
            self.end_list(blank || paragraph);
            match self.blocks.iter().rposition(|b| b == line) {
                Some(open) => self.blocks.truncate(open),
                None => self.blocks.push(line.to_owned()),
            }
            return Some("punctuation.special");
        }
        let heading = |mark: char| {
            let text = line.trim_start_matches(mark);
            (1..=6).contains(&(line.len() - text.len())) && text.starts_with(char::is_whitespace)
        };
        if heading('=') || (!paragraph && heading('#')) {
            self.paragraph = paragraph;
            self.end_list(!paragraph);
            return Some("title");
        }
        let comment = line.trim_start().strip_prefix("//").is_some_and(|rest| !rest.starts_with('/'));
        if comment || DIRECTIVE.is_match(line) {
            self.paragraph = paragraph;
            self.end_list(comment && blank);
            return comment.then_some("comment");
        }
        if line == "+" {
            return None;
        }
        if ATTRIBUTES.is_match(line) {
            self.end_list(blank || paragraph);
            return None;
        }
        if !paragraph && (is_break(line) || ONE_LINE.is_match(line)) {
            self.end_list(blank);
            return is_break(line).then_some("punctuation.special");
        }
        let item = ITEM.is_match(line);
        if !item {
            self.end_list(blank && !line.starts_with(char::is_whitespace));
        }
        if !paragraph && self.blocks.is_empty() && !self.list {
            self.title = Some(line.to_owned());
        }
        self.list |= item && !paragraph && self.blocks.is_empty();
        self.paragraph = true;
        None
    }
}

/// AsciiDoc: headings, blocks, lists and inline formatting, split where Asciidoctor splits them.
pub(crate) fn asciidoc(text: &str) -> Parts {
    let mut state = AsciiDoc {
        verbatim: None,
        blocks: Vec::new(),
        paragraph: false,
        title: None,
        blank: true,
        list: false,
        entry: false,
    };
    lines(text, |line, start, out| match state.whole_line(line) {
        Some(name) => out.put(start..start + line.len(), name),
        None => asciidoc_inline(line, start, out),
    })
}

/// A mark of inline formatting: twice, anywhere; or once around text that no word touches, so `snake_case_name` stays
/// plain.
struct Inline {
    mark: char,
    name: &'static str,
    double: Fancy,
    single: Fancy,
    /// Characters besides those of words that a single mark does not open after, nor (for a backtick) close before.
    not_after: &'static str,
}

fn asciidoc_inline(line: &str, start: usize, out: &mut Out) {
    static MARKS: LazyLock<[Inline; 3]> = LazyLock::new(|| {
        let inline = |mark: char, name, not_after, not_before: &str| {
            let m = fancy_regex::escape(&mark.to_string()).into_owned();
            Inline {
                mark,
                name,
                double: Fancy::new(&format!("^{m}{m}.+?{m}{m}")).unwrap(),
                single: Fancy::new(&format!(r"^{m}(?:\S|\S.*?\S){m}(?![\p{{L}}\p{{N}}_{not_before}])")).unwrap(),
                not_after,
            }
        };
        [
            inline('*', "emphasis.strong", ";:}", ""),
            inline('_', "emphasis", ";:}", ""),
            inline('`', "text.literal", ";:}\"'`", "\"'`"),
        ]
    });
    /// The start of an item whose marker could be read as formatting, with the box of a checklist item (`* [*] done`).
    static MARKER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(?:\*+|-|\.+|[0-9]+\.)\s+(?:\[[ x*]\]\s+)?").unwrap());
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://[^\s\[\]<>]+").unwrap());
    /// A curved quote: `"\`text\`"` or `'\`text\`'`.
    static CURVED: LazyLock<Fancy> =
        LazyLock::new(|| Fancy::new(r#"^(["'])`(?:\S|\S.*?\S)`\1(?![\p{L}\p{N}_])"#).unwrap());
    let length = |regex: &Fancy, rest: &str| regex.find(rest).ok().flatten().map(|m| m.end());

    let mut at = MARKER.find(line).filter(|m| m.end() < line.len()).map_or(0, |m| m.end());
    out.put(start..start + at, "");
    // Where the closing marks of the open curved quotes start, innermost last.
    let mut quote_ends: Vec<usize> = Vec::new();
    while at < line.len() {
        let rest = &line[at..];
        let c = rest.chars().next().unwrap_or(' ');
        let before = line[..at].chars().next_back();
        let mut put = |len: usize, name: &'static str| {
            out.put(start + at..start + at + len, name);
            at += len;
        };
        if let Some(link) = ADDRESS.find(rest) {
            put(link.len(), "link_uri");
            continue;
        }
        if quote_ends.last() == Some(&(line.len() - rest.len())) {
            quote_ends.pop();
            put(2, "");
            continue;
        }
        let opens = |not_after: &str| !before.is_some_and(|b| is_word(b) || not_after.contains(b));
        if matches!(c, '"' | '\'')
            && opens(";:}`")
            && let Some(len) = length(&CURVED, rest)
        {
            quote_ends.push(line.len() - rest.len() + len - 2);
            put(2, "");
            continue;
        }
        let slashes = run(rest, |c| c == '\\');
        let inline = |rest: &str| MARKS.iter().find(|i| rest.starts_with(i.mark));
        if slashes > 0
            && let Some(inline) = inline(&rest[slashes..])
        {
            // The whole span stays plain, or its closing mark would open another one.
            let span = &rest[slashes..];
            let len = length(&inline.double, span).or_else(|| length(&inline.single, span));
            put(slashes + len.unwrap_or(0), "");
            continue;
        }
        let found = inline(rest).and_then(|inline| {
            let single = || length(&inline.single, rest).filter(|_| opens(inline.not_after));
            Some((length(&inline.double, rest).or_else(single)?, inline.name))
        });
        match found {
            Some((len, name)) => put(len, name),
            None => put(c.len_utf8(), ""),
        }
    }
}

/// A table row of a feature file, from `start`: its bars and cells.
fn table_row(row: &str, start: usize, name: &'static str, out: &mut Out) {
    let (mut cell, mut escaped) = (0, false);
    for (i, c) in row.char_indices() {
        if c == '|' && !escaped {
            out.put(start + cell..start + i, name);
            out.put(start + i..start + i + 1, "punctuation.bracket");
            cell = i + 1;
        }
        escaped = c == '\\' && !escaped;
    }
    out.put(start + cell..start + row.len(), name);
}

/// The strings and `<placeholders>` of a step or an outline's title, from `start`.
fn step_text(text: &str, start: usize, out: &mut Out) {
    static PARTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"<[^<>]+>|"[^"]*"?"#).unwrap());
    static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new("<[^<>]+>").unwrap());
    let mut at = 0;
    for part in PARTS.find_iter(text) {
        out.put(start + at..start + part.start(), "");
        let string = part.as_str().starts_with('"');
        at = part.start();
        for name in PLACEHOLDER.find_iter(part.as_str()) {
            let name = part.start() + name.start()..part.start() + name.end();
            out.put(start + at..start + name.start, "string");
            out.put(start + name.start..start + name.end, "constant");
            at = name.end;
        }
        out.put(start + at..start + part.end(), if string { "string" } else { "" });
        at = part.end();
    }
    out.put(start + at..start + text.len(), "");
}

/// Gherkin: section and step keywords of the file's language (`# language: ru`; of every language when it names none),
/// tags, tables, doc strings and `<placeholders>`.
pub(crate) fn gherkin(text: &str) -> Parts {
    use crate::cucumber::Section;
    let words = crate::cucumber::words_of(text);
    let mut doc_string: Option<&str> = None;
    // What may come next: steps, a table with its header row, and the one doc string of a step.
    let (mut steps, mut table, mut header, mut takes_string) = (false, false, false, false);
    lines(text, |line, start, out| {
        let text = line.trim();
        let at = start + line.len() - line.trim_start().len();
        out.put(start..at, "");
        if let Some(fence) = doc_string {
            doc_string = Some(fence).filter(|fence| !text.starts_with(fence));
            return out.put(at..at + text.len(), "string");
        }
        let fence = ["\"\"\"", "```"].into_iter().find(|fence| takes_string && text.starts_with(fence));
        if text.starts_with('#') {
            out.put(at..at + text.len(), "comment");
        } else if fence.is_some() {
            (doc_string, takes_string) = (fence, false);
            out.put(at..at + text.len(), "string");
        } else if text.starts_with('@') {
            let mut at = at;
            for word in text.split_inclusive(char::is_whitespace) {
                let tag = word.trim_end().len();
                out.put(at..at + tag, if word.starts_with('@') { "tag" } else { "" });
                out.put(at + tag..at + word.len(), "");
                at += word.len();
            }
        } else if text.starts_with('|') && table {
            table_row(text, at, if header { "title" } else { "string" }, out);
            (header, takes_string) = (false, false);
        } else if let Some((len, section)) = words.section(text) {
            // A rule's description comes before its steps, but not every tool opens its examples with a section.
            steps = section != Section::Feature && (steps || section != Section::Rule);
            (table, header, takes_string) = (section == Section::Examples, true, false);
            out.put(at..at + len, "keyword");
            step_text(&text[len..], at + len, out);
        } else if let Some(len) = words.step(text).filter(|_| steps) {
            (table, header, takes_string) = (true, true, true);
            out.put(at..at + len, "keyword");
            step_text(&text[len..], at + len, out);
        } else {
            out.put(at..at + text.len(), "");
        }
    })
}

/// A header line (`Feature:`, `Scenario:`, a step ending in `:` before its table) folds the more indented lines below
/// it, an opening `"""` the lines up to its closing one.
pub(crate) fn gherkin_folds(text: &str) -> Vec<FoldRange> {
    let rows: Vec<(usize, &str)> = text
        .lines()
        .map(|l| (l[..l.len() - l.trim_start().len()].chars().map(|c| 1 + usize::from(c == '\t')).sum(), l.trim()))
        .collect();
    let mut out = Vec::new();
    let mut row = 0;
    // Header lines whose more indented lines go on: their row and indentation; and the last row that has text.
    let (mut open, mut last) = (Vec::<(usize, usize)>::new(), 0);
    let close = |open: &mut Vec<(usize, usize)>, indent: usize, last: usize, out: &mut Vec<FoldRange>| {
        while let Some((from, _)) = open.pop_if(|(_, own)| *own >= indent) {
            if last > from {
                // The row after the last one stays visible, as after an indented block of Python.
                out.push(FoldRange::new(from, last + 1));
            }
        }
    };
    while row < rows.len() {
        let (indent, line) = rows[row];
        if line.is_empty() || line.starts_with('#') {
            last = if line.is_empty() { last } else { row };
            row += 1;
            continue;
        }
        close(&mut open, indent, last, &mut out);
        last = row;
        if let Some(fence) = ["\"\"\"", "```"].into_iter().find(|f| line.starts_with(f)) {
            if let Some(len) = rows[row + 1..].iter().position(|(_, l)| l.starts_with(fence)) {
                if len > 0 {
                    out.push(FoldRange::new(row, row + 1 + len));
                }
                row += 1 + len;
                last = row;
            }
        } else if !line.starts_with(['|', '@'])
            && line.split_once(':').is_some_and(|(head, rest)| {
                line.ends_with(':') || (!head.is_empty() && rest.starts_with(char::is_whitespace))
            })
        {
            open.push((row, indent));
        }
        row += 1;
    }
    close(&mut open, 0, last, &mut out);
    out.sort_by_key(|f| (f.start_line, f.end_line));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The coloured parts of `text`, as `name: part`.
    fn styles(split: fn(&str) -> Parts, text: &str) -> Vec<String> {
        let (masked, regions, tokens) = split(text);
        assert_eq!(masked.len(), text.len());
        assert!(regions.iter().eq(tokens.iter().map(|(range, _)| range)), "the rest is plain text");
        let mut last = 0;
        for (range, _) in &tokens {
            assert!(range.start >= last, "in order: {tokens:?}");
            last = range.end;
        }
        let named = tokens.into_iter().filter(|(_, name)| !name.is_empty());
        named.map(|(range, name)| format!("{name}: {}", text[range].trim())).filter(|s| !s.ends_with(": ")).collect()
    }

    fn has(tokens: &[String], names: &str, parts: &[&str]) {
        for part in parts {
            assert!(tokens.contains(&format!("{names}: {part}")), "{part} is not {names}: {tokens:?}");
        }
    }

    #[test]
    fn go_mod_directives_paths_and_versions() {
        let go = |text: &str| styles(go_mod, text);
        assert_eq!(
            go(
                "module onpay-api\n\ngo 1.27.0\nrequire (\n\tcloud.google.com/go v0.20.0 // indirect\n)\ntool a.org/x\n"
            ),
            [
                "keyword: module",
                "string: onpay-api",
                "keyword: go",
                "number: 1.27.0",
                "keyword: require",
                "punctuation.bracket: (",
                "string: cloud.google.com/go",
                "number: v0.20.0",
                "comment: // indirect",
                "punctuation.bracket: )",
                "keyword: tool",
                "string: a.org/x",
            ]
        );
        assert_eq!(
            go("replace example.com/foo => ../bar\nignore ./node_modules"),
            [
                "keyword: replace",
                "string: example.com/foo",
                "operator: =>",
                "string: ../bar",
                "keyword: ignore",
                "string: ./node_modules",
            ]
        );
        let range = "keyword: retract|punctuation.bracket: [|number: v1.0.0|punctuation.delimiter: ,|number: v1.9.9|\
            punctuation.bracket: ]";
        for line in ["retract [v1.0.0, v1.9.9]", "retract [v1.0.0,v1.9.9]", "retract [ v1.0.0 , v1.9.9 ]"] {
            assert_eq!(go(line).join("|"), range, "{line}");
        }
        for version in ["1.26rc1", "1.9beta2", "1.21.0rc3", "v4.4.0+incompatible", "v0.9.0-rc.1"] {
            assert_eq!(go(&format!("go {version}"))[1], format!("number: {version}"));
        }
        for path in ["1.26rc1.example.com/x", "1.26rc", "3rdparty"] {
            assert_eq!(go(&format!("use {path}"))[1], format!("string: {path}"));
        }
    }

    #[test]
    fn protobuf_text_tells_field_names_from_values() {
        let tokens = styles(
            textproto,
            "# proto-file: pets.proto\nowner: \"Jane Smith\"\npet {\n  kind: DOG\n  name: 'Fluffy'\n  wag: 0.65\n  \
             [ext.tag]: true\n}\ntags: [\"one\", two, 3]\n",
        );
        has(&tokens, "comment", &["# proto-file: pets.proto"]);
        has(&tokens, "property", &["owner", "pet", "kind", "[ext.tag]", "tags"]);
        has(&tokens, "string", &["\"Jane Smith\"", "'Fluffy'", "\"one\""]);
        has(&tokens, "constant", &["DOG", "two"]);
        has(&tokens, "constant.builtin", &["true"]);
        has(&tokens, "number", &["0.65", "3"]);
        for text in [
            "items: [{ name: \"x\", kind: DOG }, { tags: [two] size: 3 }]\nowner: ME",
            "items [{ name: \"x\", kind: DOG }, { tags: [two] size: 3 }]\nowner: ME",
            "items: [< name: \"x\", kind: DOG >, < tags: [two] size: 3 >]\nowner: ME",
            "items: [\n  # first\n  {\n    name: \"x\"\n    kind: DOG\n  },\n  { tags: [two] size: 3 }\n]\nowner: ME",
        ] {
            let tokens = styles(textproto, text);
            has(&tokens, "property", &["items", "name", "kind", "tags", "size", "owner"]);
            has(&tokens, "constant", &["DOG", "two", "ME"]);
        }
        let tokens = styles(textproto, "low: - 5\nhigh: [- 7, 8]\nzero: 0f [ext.x]: 010 top: 0.5f inf: - inf");
        has(&tokens, "number", &["5", "7", "8", "0f", "010", "0.5f"]);
        has(&tokens, "property", &["[ext.x]", "inf"]);
        has(&tokens, "constant.builtin", &["- inf"]);
        // A list that isn't closed yet.
        let tokens = styles(textproto, "pet { tags: [one }\nowner: ME\nsize: 1 ]\nkind: DOG");
        has(&tokens, "property", &["owner", "size", "kind"]);
    }

    fn folds(language: &str, text: &str) -> Vec<(usize, usize)> {
        let of = match language {
            "textproto" => textproto_folds(text, &textproto(text).2),
            _ => gherkin_folds(text),
        };
        of.into_iter().map(|f| (f.start_line, f.end_line)).collect()
    }

    #[test]
    fn protobuf_text_folds_to_the_closing_bracket() {
        assert_eq!(folds("textproto", "a: 1\npet {\n  b: \"}\"  # }\n  c [ # list\n    1\n  ]\n}\n"), [(1, 6), (3, 5)]);
        assert_eq!(folds("textproto", "color: \"#fff\" tags: [\n  \"a\"\n]\n"), [(0, 2)]);
        assert_eq!(folds("textproto", "a: \"#\" # tags: [\n  \"a\"\n]\n"), []);
        assert_eq!(folds("textproto", "a { b: 1\n}\nc { }\n"), []);
    }

    fn doc(lines: &[&str]) -> Vec<String> {
        styles(asciidoc, &lines.join("\n"))
    }

    #[test]
    fn asciidoc_marks_need_to_stand_around_words() {
        for (line, expected) in [
            ("* Press *Run* to start", "emphasis.strong: *Run*"),
            ("  * Press *Run* or *Stop*", "emphasis.strong: *Run*|emphasis.strong: *Stop*"),
            ("*bold* starts the line", "emphasis.strong: *bold*"),
            ("* [*] ship *now*", "emphasis.strong: *now*"),
            ("* [ ] test *later*", "emphasis.strong: *later*"),
            ("set max_pool_size and 2*3*4", ""),
            ("include::parts/first_run_guide.adoc[]", ""),
            ("image::main_window_dark.png[]", ""),
            ("имя_поля_таблицы", ""),
            ("_snake_case_ and (_this_), *that*.", "emphasis: _snake_case_|emphasis: _this_|emphasis.strong: *that*"),
            ("**un**real __re__run ``get``ter", "emphasis.strong: **un**|emphasis: __re__|text.literal: ``get``"),
            ("\\*not bold* \\_nor this_ \"`quoted`\" '`too`'", ""),
            ("Call \\\\__init__ and then __del__ now", "emphasis: __del__"),
            ("\"`He said '`hi.`' ok.`\" and `code`", "text.literal: `code`"),
            ("He said \"`Hello *you*!`\" and ran `code`", "emphasis.strong: *you*|text.literal: `code`"),
            ("a * b * c", ""),
            ("see https://a.org/x_y_z[docs]", "link_uri: https://a.org/x_y_z"),
        ] {
            assert_eq!(doc(&[line]).join("|"), expected, "{line}");
        }
    }

    #[test]
    fn asciidoc_blocks() {
        const META: &str = "punctuation.special";
        for line in ["----", "------", "....", "++++", "+++++"] {
            assert_eq!(
                doc(&[line, "== not a *title*", "", "// kept", line, "*bold*"]).join("|"),
                format!(
                    "{META}: {line}|text.literal: == not a *title*|text.literal: // kept|{META}: {line}|emphasis.strong: *bold*"
                )
            );
        }
        assert_eq!(
            doc(&["-----", "----", "-----"])[1],
            "text.literal: ----",
            "only a delimiter of the same length ends it"
        );
        for fence in ["```ruby", "``` ruby", "```ruby, linenums"] {
            assert_eq!(
                doc(&[fence, "a_b_c = 1 # *x*", "```", "*bold*"]).join("|"),
                format!("{META}: {fence}|text.literal: a_b_c = 1 # *x*|{META}: ```|emphasis.strong: *bold*")
            );
        }
        assert_eq!(
            doc(&["////", "== Draft", "////", "*b*"]).join("|"),
            "comment: ////|comment: == Draft|comment: ////|emphasis.strong: *b*"
        );
        for line in ["____", "====", "****", "--", "|==="] {
            assert_eq!(
                doc(&[line, "Some *b* text", line]).join("|"),
                format!("{META}: {line}|emphasis.strong: *b*|{META}: {line}")
            );
        }
        assert_eq!(
            doc(&["= Guide", "Ann Lee <ann@example.com>", ":toc: left", ":!sectnums:"]).join("|"),
            "title: = Guide|attribute: :toc: left|attribute: :!sectnums:"
        );
    }

    /// The colours of `last` below `before`.
    fn after(before: &[&str], last: &[&str]) -> String {
        let all = doc(&[before, last].concat());
        let of = doc(last).len();
        all[all.len() - of.min(all.len())..].join("|")
    }

    #[test]
    fn asciidoc_underlined_titles_and_blocks() {
        for before in [
            &["Usage"][..],
            &["[[usage]]", "Usage"],
            &["ifdef::man[]", "Usage"],
            &["image::logo.png[]", "Usage"],
            &["toc::[]", "Usage"],
            &["'''", "Usage"],
            &["<<<", "Usage"],
            &[":!toc:", "Usage"],
            &["Intro text.", "[[usage]]", "Usage"],
        ] {
            let found = doc(&[before, &["-----", "*bold*"]].concat());
            assert!(
                found.ends_with(&["title: -----".to_owned(), "emphasis.strong: *bold*".to_owned()]),
                "{before:?} {found:?}"
            );
        }
        for before in [
            &["1. Intro"][..],
            &["* one", "", "== Section", "", "1. Intro"],
            &["* one", "", "[[intro]]", "1. Intro"],
            &["Text", "- dash", "", "1. Intro"],
            &["___", "1. Intro"],
            &["* * *", "", "1. Intro"],
            &[":d: foo \\", "bar", "1. Intro"],
        ] {
            let found = doc(&[before, &["--------", "*b*"]].concat());
            assert!(
                found.ends_with(&["title: --------".to_owned(), "emphasis.strong: *b*".to_owned()]),
                "{before:?} {found:?}"
            );
        }
        for before in [
            &["-a:: all", "", "-v::"][..],
            &["* one", "", "* ab"],
            &["a. one", "", "b. x"],
            &["<1> one", "", "* ab"],
            &["* one", "+", "====", "text", "====", "* ab"],
            &["* one", "+", "----", "q", "----", "+", "text", "", "* ab"],
            &["* Item", "+", "[.lead]", "Run:"],
            &["* one", "", "  ab"],
            &["## ab"],
            &["Some text", ":foo: bar", "Run:"],
            &["/// c", "Run:"],
            &["Run this command:"],
            &["Two lines", "Run:"],
            &[".Run"],
            &["Run:", ""],
            &["====", "Run:"],
        ] {
            assert_eq!(
                after(before, &["----", "*x*", "----"]),
                "punctuation.special: ----|text.literal: *x*|punctuation.special: ----",
                "{before:?}"
            );
        }
    }

    #[test]
    fn gherkin_keywords_tables_and_doc_strings() {
        let feature = |text: &str| styles(gherkin, text);
        assert_eq!(
            feature(
                "@smoke @slow\nFeature: Checkout\n  Given is text here\n  Background:\n    Given a cart\n  Rule: Members\n    \
                 Example: gold\n      When I pay \"10\"\n      Then I see <total> for \"<who>!\"\n      * I pay\n  # note"
            ),
            [
                "tag: @smoke",
                "tag: @slow",
                "keyword: Feature:",
                "keyword: Background:",
                "keyword: Given",
                "keyword: Rule:",
                "keyword: Example:",
                "keyword: When",
                "string: \"10\"",
                "keyword: Then",
                "constant: <total>",
                "string: \"",
                "constant: <who>",
                "string: !\"",
                "keyword: *",
                "comment: # note",
            ]
        );
        for (word, step) in [("Beispiel", "Wenn ich"), ("Przykład", "Gdy place"), ("Příklad", "Pokud platim")] {
            let found = feature(&format!("Feature: a\n  {word}: b\n    {step}"));
            assert_eq!(
                found[1..],
                [format!("keyword: {word}:"), format!("keyword: {}", step.split(' ').next().unwrap())]
            );
        }
        for rule in ["Regel", "Règle", "Regla de negocio", "Правило", "ルール", "规则"] {
            assert_eq!(feature(&format!("Feature: a\n  {rule}: b"))[1], format!("keyword: {rule}:"));
        }
        assert_eq!(
            feature(
                "Feature: a\n  Rule of thumb\n  The Rule: none\n  Scenario: Example: b\n    Given a Rule: c\n    Rules: d"
            ),
            ["keyword: Feature:", "keyword: Scenario:", "keyword: Given"]
        );
        // The file's own language: `I` is a step keyword in Polish only.
        assert_eq!(
            feature("# language: en\nFeature: a\n  Scenario: b\n    I want c\n    Given d")[1..],
            ["keyword: Feature:", "keyword: Scenario:", "keyword: Given"]
        );
        let quoted =
            "Feature: a\n  Scenario: b\n    Given c\n      ```json\n      Rule: d\n      \"\"\"\n      ```\n    When g";
        assert_eq!(
            feature(quoted)[3..],
            ["string: ```json", "string: Rule: d", "string: \"\"\"", "string: ```", "keyword: When"]
        );
        assert_eq!(
            feature("Feature: a\n  ```\n  Scenario: b\n    Given c").len(),
            3,
            "a description has no doc string"
        );
        assert_eq!(
            feature(
                "Feature: a\n  Scenario Outline: b\n    Given <x>\n    Examples: c\n      ```\n      | x |\n      | 1 |"
            )[4..],
            [
                "keyword: Examples:",
                "punctuation.bracket: |",
                "title: x",
                "punctuation.bracket: |",
                "punctuation.bracket: |",
                "string: 1",
                "punctuation.bracket: |",
            ]
        );
    }

    #[test]
    fn gherkin_folds_by_indentation() {
        let text = "@smoke\nFeature: Checkout\n  As a shopper\n\n  Background:\n    Given a cart\n\n  Scenario: pay\n    \
            When I pay:\n      | amount |\n    Then I see:\n      \"\"\"\n      Thanks\n      \"\"\"\n    And go\n";
        assert_eq!(folds("gherkin", text), [(1, 15), (4, 6), (7, 15), (8, 10), (10, 14), (11, 13)]);
    }
}
