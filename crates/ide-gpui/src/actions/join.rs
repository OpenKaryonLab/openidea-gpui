//! What Join Lines leaves out where two lines meet: the backslash that continued a line, and the quotes between the
//! halves of one string.

use crate::literals::{Kind, Literals};
use regex::Regex;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;

macro_rules! re {
    ($pattern:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
        &*RE
    }};
}

pub(super) struct Joiner<'a> {
    text: &'a str,
    language: &'a str,
    literals: Literals,
    /// Whether the operands in front of a literal leave it free to merge, by the literal's start.
    free: HashMap<usize, bool>,
}

/// What a `\` at the end of a line leaves between the two parts.
#[derive(PartialEq)]
enum Continued {
    /// Nothing: the parts are one word unless there is a space on either side.
    Splice,
    /// The end of a token.
    Token,
    /// Nothing, and the next line's indent goes too.
    Value,
}

struct Quoted<'a> {
    range: Range<usize>,
    /// `f`, `$`, `L` …; empty for a plain string.
    prefix: &'a str,
    quote: char,
    body: &'a str,
}

fn ends_in_backslash(line: &str) -> bool {
    (line.len() - line.trim_end_matches('\\').len()) % 2 == 1
}

/// Whether a quote opened on the line is still open at its end: the C parser sees no strings in a `#define`.
fn in_quotes(line: &str) -> bool {
    re!(r#""(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'"#).replace_all(line, "").contains(['"', '\''])
}

/// The quoted string that is all of `text`, without unescaped quotes in it, so not a line of a `"""` string; C#'s
/// `@"…"` doubles them.
fn quoted(text: &str, start: usize) -> Option<Quoted<'_>> {
    let open = text.find(['"', '\''])?;
    let (prefix, quote) = (&text[..open], text[open..].chars().next()?);
    let body = text[open + 1..].strip_suffix(quote)?;
    let verbatim = matches!(prefix, "@" | "$@" | "@$") && quote == '"';
    if verbatim {
        if body.replace("\"\"", "").contains('"') {
            return None;
        }
    } else {
        if !prefix.chars().all(|c| c.is_ascii_alphabetic() || c == '$') {
            return None;
        }
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            if c == quote || c == '\\' && chars.next().is_none() {
                return None;
            }
        }
    }
    Some(Quoted { range: start..start + text.len(), prefix, quote, body })
}

/// What follows the second literal applies to it alone: `"a" + "b".length`.
fn binds_after(after: &str) -> bool {
    (after.starts_with('.') || after.starts_with("?.")) && !after.trim_start_matches('?').starts_with("..")
        || after.starts_with('!') && !after.starts_with("!=")
        || re!(r"^(?:\?\[|::|[\[(*/%]|(?:as|switch|with)\b)").is_match(after)
}

/// A cast takes the first literal alone: `(Object) "a" + "b"`, in TypeScript `<any>"a" + "b"`.
fn cast_before(language: &str, before: &str) -> bool {
    match language {
        "java" | "csharp" => before.ends_with(')'),
        "typescript" => before.ends_with('>') && !before.ends_with("=>"),
        _ => false,
    }
}

/// Whether `second` right after `first` would be read as part of its last escape or template.
fn runs_on(first: &Quoted, second: &Quoted, language: &str) -> bool {
    let next = second.body.chars().next();
    if re!(r"(?:^|[^\\])(?:\\\\)*\\[0-7]{1,2}$").is_match(first.body) && next.is_some_and(|c| c.is_ascii_digit()) {
        return true;
    }
    if re!(r"(?i)(?:^|[^\\])(?:\\\\)*\\x[\da-f]+$").is_match(first.body) && next.is_some_and(|c| c.is_ascii_hexdigit())
    {
        return matches!(language, "c" | "cpp" | "csharp");
    }
    language == "kotlin"
        && first.quote == '"'
        && re!(r"(?:^|[^\\])(?:\\\\)*\$[\p{L}\p{N}_.]*$").is_match(first.body)
        && next.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '{' | '`'))
}

impl<'a> Joiner<'a> {
    pub fn new(language: &'a str, text: &'a str) -> Self {
        Self { text, language, literals: Literals::of(language, text), free: HashMap::new() }
    }

    fn line(&self, at: usize) -> Range<usize> {
        super::line_start(self.text, at)..super::line_end(self.text, at)
    }

    /// The last `n` bytes before `at`, more or less.
    fn before(&self, at: usize, n: usize) -> &'a str {
        &self.text[self.text.floor_char_boundary(at.saturating_sub(n))..at]
    }

    fn after(&self, at: usize, n: usize) -> &'a str {
        &self.text[at..self.text.ceil_char_boundary((at + n).min(self.text.len()))]
    }

    /// The end of the code before the backslash that continues the line ending at `eol`, and what takes its place;
    /// no text: the usual separator. Not an escaped backslash, and not one in a comment or a string.
    pub fn continuation(&self, eol: usize) -> Option<(usize, Option<&'static str>)> {
        let kind = match self.language {
            "shellscript" | "bash" | "sh" | "dockerfile" | "c" | "cpp" => Continued::Splice,
            "python" => Continued::Token,
            "properties" => Continued::Value,
            _ => return None,
        };
        let line = self.line(eol);
        let next = &self.text[self.line(eol + 1)];
        let docker = self.language == "dockerfile";
        // Docker allows spaces after the backslash.
        let whole = &self.text[line.clone()];
        let text = if docker { whole.trim_end() } else { whole };
        if !ends_in_backslash(text) {
            return None;
        }
        let at = line.start + text.len() - 1;
        if kind == Continued::Value {
            return (!self.in_properties_comment(line.start)).then_some((at, Some("")));
        }
        if self.literals.at(at).is_some() {
            return None;
        }
        let before = &text[..text.len() - 1];
        if matches!(self.language, "c" | "cpp") && in_quotes(before) {
            return None;
        }
        // Docker drops a comment line between the parts; on the joined line it would take the rest.
        if docker && (before.trim_start().starts_with('#') || next.trim_start().starts_with('#')) {
            return None;
        }
        if docker && self.in_copied_heredoc(line.start) {
            return None;
        }
        let indented = next.starts_with([' ', '\t']);
        let mut code = before.trim_end();
        if code.is_empty() {
            let space = kind == Continued::Splice && before.is_empty() && indented;
            return Some((at, Some(if space { " " } else { "" })));
        }
        // The space of an escaped space (`a\ `) belongs to the word.
        if code != before && ends_in_backslash(code) {
            code = &before[..code.len() + 1];
        }
        let from = line.start + code.len();
        if kind == Continued::Token {
            let apart = re!(r"(?:\d|\bfrom)$").is_match(code) && next.trim_start().starts_with('.');
            return Some((from, apart.then_some(" ")));
        }
        let space = (from < at || indented) && !next.trim().is_empty();
        Some((from, Some(if space { " " } else { "" })))
    }

    /// Whether the line at `start` is a comment of a `.properties` file; in a continued value `#fff` is text.
    fn in_properties_comment(&self, start: usize) -> bool {
        let mut first = start;
        while first > 0 && ends_in_backslash(&self.text[self.line(first - 1)]) {
            first = self.line(first - 1).start;
        }
        let (mut comment, mut continued) = (false, false);
        while first <= start {
            let line = self.line(first);
            let text = &self.text[line.clone()];
            comment = !continued && text.trim_start().starts_with(['#', '!']);
            continued = !comment && ends_in_backslash(text);
            first = line.end + 1;
        }
        comment
    }

    /// Whether the line at `start` is file content in the heredoc of a Dockerfile's `COPY` or `ADD`.
    fn in_copied_heredoc(&self, start: usize) -> bool {
        let mut below = std::collections::HashSet::new();
        for line in self.text[..start].lines().rev() {
            if let Some(found) = re!(r#"^\s*(\w+)\s.*<<-?["']?(\w+)"#).captures(line)
                && !below.contains(&found[2])
            {
                return found[1].eq_ignore_ascii_case("copy") || found[1].eq_ignore_ascii_case("add");
            }
            below.insert(line.trim());
        }
        false
    }

    /// The quoted string on one line that ends (`end`) or starts at `at`.
    fn quoted_at(&self, at: usize, end: bool) -> Option<Quoted<'a>> {
        let near = if end { self.before(at, 1).chars().next_back().map(|c| at - c.len_utf8())? } else { at };
        let found = self.literals.at(near).filter(|l| l.kind == Kind::String)?;
        let mut range = found.range.clone();
        // Some grammars leave the prefix out of the string.
        let prefix = self.text[..range.start].trim_end_matches(|c: char| c.is_ascii_alphabetic() || "$@".contains(c));
        if self.text[range.start..].starts_with(['"', '\'']) && range.start - prefix.len() <= 2 {
            range.start = prefix.len();
        }
        let text = &self.text[range.clone()];
        ((if end { range.end } else { range.start }) == at && !text.contains('\n'))
            .then(|| quoted(text, range.start))?
    }

    /// `at` moved over whitespace, comments and the `\` of a continued line.
    fn skip_back(&self, mut at: usize) -> usize {
        loop {
            let to = self.text[..at].trim_end().len();
            if to != at {
                // The newline was skipped with the blanks; a backslash before it goes too.
                let continued = self.text[to..at].contains('\n') && self.text[..to].ends_with('\\');
                at = to - usize::from(continued);
                continue;
            }
            match at.checked_sub(1).and_then(|i| self.literals.at(i)) {
                Some(l) if l.kind == Kind::Comment => at = l.range.start,
                _ => return at,
            }
        }
    }

    fn skip_ahead(&self, mut at: usize) -> usize {
        loop {
            let rest = &self.text[at..];
            let blank = rest.len() - rest.trim_start().len();
            if blank > 0 {
                at += blank;
            } else if rest.starts_with("\\\n") {
                at += 2;
            } else {
                match self.literals.at(at) {
                    Some(l) if l.kind == Kind::Comment => at = l.range.end,
                    _ => return at,
                }
            }
        }
    }

    /// Whether what stands before the literal at `from` would also apply to it merged with the next one.
    fn free_before(&mut self, mut from: usize) -> bool {
        let mut chain = Vec::new();
        let free = loop {
            if let Some(known) = self.free.get(&from) {
                break *known;
            }
            chain.push(from);
            let at = self.skip_back(from);
            let before = self.before(at, 20);
            // What stands before the first literal takes it alone: `n * "a" + "b"`.
            if re!(r"(?:[*/%~!-]|\b(?:typeof|void|await))$").is_match(before)
                || cast_before(self.language, before)
                // Python's neighbouring literals are one operand.
                || self.language == "python" && before.ends_with(['"', '\''])
            {
                break false;
            }
            if !before.ends_with('+') {
                break true;
            }
            let operand = self.skip_back(at - 1);
            let text = self.before(operand, 20);
            // A `+` after anything else than an operand is a sign, as in `+"1" + "2"`.
            if !re!(r#"[\p{L}\p{N}_$)\]}"'`]$"#).is_match(text)
                || re!(r"\b(?:return|case|typeof|void|await|yield|in|of|else|throw|do)$").is_match(text)
            {
                break false;
            }
            // `x + "a"` may not be a string: `list + "a" + "b"` adds two elements.
            if !matches!(self.language, "kotlin" | "csharp") {
                break true;
            }
            match self.quoted_at(operand, true) {
                Some(literal) => from = literal.range.start,
                None => break false,
            }
        };
        self.free.extend(chain.into_iter().map(|start| (start, free)));
        free
    }

    /// What goes to make one literal of the string that ends the line at `eol` and the one that starts the next line,
    /// joined with `+` or, in Python and C, by standing next to each other: from the closing quote of the first to the
    /// opening quote of the second. None when there are none, or when one literal would have another value.
    pub fn string_seam(&mut self, eol: usize) -> Option<Range<usize>> {
        let language = self.language;
        let adjacent = matches!(language, "python" | "c" | "cpp");
        let added = matches!(
            language,
            "java"
                | "csharp"
                | "kotlin"
                | "javascript"
                | "javascriptreact"
                | "typescript"
                | "typescriptreact"
                | "python"
                | "go"
        );
        if !adjacent && !added {
            return None;
        }
        let (cur, next) = (self.line(eol), self.line(eol + 1));
        let head = self.text[cur].trim_end_matches([' ', '\t']);
        let above = head.strip_suffix('+');
        let head = above.unwrap_or(head).trim_end_matches([' ', '\t']);
        let tail = self.text[next.clone()].trim_start_matches([' ', '\t']);
        let below = tail.strip_prefix('+');
        let tail = below.unwrap_or(tail).trim_start_matches([' ', '\t']);
        if above.is_some() && below.is_some() {
            return None;
        }
        let plus = above.is_some() || below.is_some();
        if !(if plus { added } else { adjacent }) {
            return None;
        }
        let first = self.quoted_at(super::line_start(self.text, eol) + head.len(), true)?;
        let second = self.quoted_at(next.end - tail.len(), false)?;
        if first.quote != second.quote || first.prefix != second.prefix {
            return None;
        }
        // `'a' + 'b'` adds the numbers of two characters.
        if first.quote == '\'' && matches!(language, "java" | "csharp" | "kotlin" | "go" | "c" | "cpp") {
            return None;
        }
        // C++ raw strings end with a delimiter of their own; `.h` files open as C.
        if first.prefix.contains('R') && matches!(language, "c" | "cpp") {
            return None;
        }
        if second.body.is_empty() || runs_on(&first, &second, language) {
            return None;
        }
        if plus {
            let after = self.after(self.skip_ahead(second.range.end), 10);
            let neighbour = language == "python" && re!(r#"^[A-Za-z]{0,2}["']"#).is_match(after);
            if binds_after(after) || neighbour || !self.free_before(first.range.start) {
                return None;
            }
        }
        Some(first.range.end - 1..second.range.start + second.prefix.len() + 1)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Sel, join_lines, splice};
    use core::prelude::v1::test;

    /// Join Lines on `text` with the caret at `¦`, else on the first line, or two `¦` around a selection; `¦` marks
    /// the caret after.
    fn joined(language: &str, text: &str) -> String {
        let at: Vec<usize> = text.match_indices('¦').enumerate().map(|(n, (i, m))| i - n * m.len()).collect();
        let sel = Sel { anchor: at.first().copied().unwrap_or(0), head: at.last().copied().unwrap_or(0) };
        let plain = text.replace('¦', "");
        let Some(out) = join_lines(&plain, &[sel], language) else { return plain };
        let mut done = splice(&plain, &out.edits);
        if sel.anchor == sel.head {
            done.insert(out.sels[0].head, '¦');
        }
        done
    }

    #[test]
    fn a_line_continuation_backslash_goes() {
        for (language, text, expected) in [
            ("shellscript", "docker run \\\n  -it alpine", "docker run¦ -it alpine"),
            ("shellscript", "docker build \\\n  .", "docker build¦ ."),
            ("shellscript", "[ \\\n  -f a ]", "[¦ -f a ]"),
            ("shellscript", "echo foo\\\nbar", "echo foo¦bar"),
            ("shellscript", "echo foo\\\n  bar", "echo foo¦ bar"),
            ("shellscript", "ls \\\n", "ls¦"),
            ("shellscript", "echo a\\ \\\n  b", "echo a\\ ¦ b"),
            ("shellscript", "echo a\\ \\\nb", "echo a\\ ¦b"),
            ("dockerfile", "RUN apk add \\\n    curl", "RUN apk add¦ curl"),
            ("dockerfile", "RUN apk add \\  \n    curl", "RUN apk add¦ curl"),
            ("dockerfile", "RUN <<EOF\n¦ls \\\n  -l\nEOF", "RUN <<EOF\nls¦ -l\nEOF"),
            ("dockerfile", "COPY <<A /x\na\nA\n¦RUN ls \\\n  -l", "COPY <<A /x\na\nA\nRUN ls¦ -l"),
            ("python", "x = 1 + \\\n    2", "x = 1 +¦ 2"),
            ("python", "x = a\\\n    .b()", "x = a¦.b()"),
            ("python", "from \\\n  . import x", "from¦ . import x"),
            ("python", "x = 1 \\\n  .real", "x = 1¦ .real"),
            ("c", "#define MAX(a, b) \\\n  ((a) > (b))", "#define MAX(a, b)¦ ((a) > (b))"),
            ("c", "#define S \"a\" \\\n  \"b\"", "#define S \"a\"¦ \"b\""),
            ("cpp", "#define INIT \\\n  .x = 1", "#define INIT¦ .x = 1"),
            ("properties", "names=a,\\\n      b", "names=a,¦b"),
            ("properties", "text=one \\\n     two", "text=one ¦two"),
            ("properties", "a=1,\\\n¦  #2,\\\n  #3", "a=1,\\\n  #2,¦#3"),
            ("properties", "# a \\\n¦b=1,\\\n  2", "# a \\\nb=1,¦2"),
        ] {
            assert_eq!(joined(language, text), expected, "{language}");
        }
        assert_eq!(joined("shellscript", "¦docker run \\\n  -it \\\n  \\\n  alpine¦"), "docker run -it alpine");
        assert_eq!(joined("properties", "¦a=#1,\\\n  #2,\\\n  !3,\\\n  4¦"), "a=#1,#2,!3,4");
        assert_eq!(joined("shellscript", "¦echo foo\\\n\\\n  bar¦"), "echo foo bar");
        assert_eq!(joined("c", "¦int foo\\\n\\\nbar;¦"), "int foobar;");
    }

    #[test]
    fn a_backslash_that_continues_nothing_stays() {
        for (language, text, expected) in [
            ("shellscript", "echo a\\\\\nls", "echo a\\\\¦ ls"),
            ("properties", "a=1\\\\\nb=2", "a=1\\\\¦ b=2"),
            ("shellscript", "echo a\\ \nls", "echo a\\¦ ls"),
            ("shellscript", "# a \\\n# b", "# a \\¦ # b"),
            ("python", "# a \\\n# b", "# a \\¦ # b"),
            ("shellscript", "echo 'a \\\n  b'", "echo 'a \\¦ b'"),
            ("c", "#define L \"a \\\n  b\"", "#define L \"a \\¦ b\""),
            ("dockerfile", "RUN a && \\\n  # note\n  b", "RUN a && \\¦ # note\n  b"),
            ("dockerfile", "COPY <<'EOF' /x\n¦a \\\n  b\nEOF", "COPY <<'EOF' /x\na \\¦ b\nEOF"),
            ("javascript", "a \\\n  b", "a \\¦ b"),
        ] {
            assert_eq!(joined(language, text), expected, "{language}");
        }
    }

    #[test]
    fn a_string_split_over_two_lines_becomes_one() {
        for (language, text, expected) in [
            ("java", "String s = \"Hello, \" +\n        \"world\";", "String s = \"Hello, ¦world\";"),
            ("java", "String s = \"Hello, \"\n        + \"world\";", "String s = \"Hello, ¦world\";"),
            ("typescript", "f(a + 'b' + \n  'c', d)", "f(a + 'b¦c', d)"),
            ("typescriptreact", "const s = <a href={\"/a\" +\n  \"/b\"} />;", "const s = <a href={\"/a¦/b\"} />;"),
            ("python", "s = ('Hello, '\n     'world')", "s = ('Hello, ¦world')"),
            ("python", "s = (\"Hello, \" +\n     \"world\")", "s = (\"Hello, ¦world\")"),
            ("python", "s = (f\"{a} \"\n     f\"{b}\")", "s = (f\"{a} ¦{b}\")"),
            ("kotlin", "val s = \"Hello, \" +\n    \"world\"", "val s = \"Hello, ¦world\""),
            ("csharp", "var s = \"Hello, \" +\n    \"world\";", "var s = \"Hello, ¦world\";"),
            ("csharp", "var s = @\"C:\\\" +\n    @\"dir\";", "var s = @\"C:\\¦dir\";"),
            ("go", "var s = \"Hello, \" +\n\t\"world\"", "var s = \"Hello, ¦world\""),
            ("c", "puts(\"Hello, \"\n     \"world\");", "puts(\"Hello, ¦world\");"),
            ("cpp", "auto s = L\"Hello, \"\n  L\"world\";", "auto s = L\"Hello, ¦world\";"),
            ("java", "String s = \"\" +\n    \"a\";", "String s = \"¦a\";"),
            ("java", "f(\"a\" +\n    \"b\" + c);", "f(\"a¦b\" + c);"),
            ("typescript", "const f = () => \"a\" +\n  \"b\";", "const f = () => \"a¦b\";"),
            ("java", "f(n + /* x */ \"a\" +\n    \"b\" /* y */ + c);", "f(n + /* x */ \"a¦b\" /* y */ + c);"),
            ("csharp", "var s = \"\" + \"a\" +\n    \"b\" + c;", "var s = \"\" + \"a¦b\" + c;"),
        ] {
            assert_eq!(joined(language, text), expected, "{language}");
        }
        assert_eq!(joined("java", "s = ¦\"a\" +\n  \"b\" +\n  \"\" +\n  \"c\" +\n  d¦;"), "s = \"ab\" + \"c\" + d;");
        assert_eq!(joined("python", "s = (¦\"a\"\n  \"b\"\n  \"c\"¦)"), "s = (\"abc\")");
    }

    #[test]
    fn literals_whose_merge_would_change_the_value_stay_two() {
        for (language, text) in [
            ("typescript", "n = \"a\" +\n  \"bc\".length;"),
            ("typescript", "n = \"a\" +\n  \"bc\"\n    .length;"),
            ("typescript", "n = \"a\" +\n  \"bc\" // note\n    .length;"),
            ("typescript", "t = typeof \"a\" +\n  \"b\";"),
            ("kotlin", "val n = \"a\" +\n  \"bc\"?.length"),
            ("python", "s = (n * \"a\" +\n  \"b\")"),
            ("python", "s = (\"a\" +\n  \"%d\" % n)"),
            ("typescript", "n = +\"1\" +\n  \"2\";"),
            ("typescript", "return +\"1\" +\n  \"2\";"),
            ("python", "s = (\"id: \" +\n  \"a\"\n  \"b\".upper())"),
            ("kotlin", "val l = listOf(\"x\") + \"a\" +\n  \"b\""),
            ("typescript", "sql`SET n = '1' +\n  '2'`"),
            ("python", "s = (\"a\" +\n  \"b\" \\\n  .upper())"),
            ("java", "Object o = (Object) \"a\" +\n  \"b\";"),
            ("typescript", "n = <any>\"a\" +\n  \"b\";"),
            ("typescript", "s = \"\\0\" +\n  \"1\";"),
            ("csharp", "s = \"\\x4\" +\n  \"1\";"),
            ("kotlin", "val s = \"$a\" +\n  \"b\""),
            ("typescript", "s = 'a' +\n  \"b\";"),
            ("java", "int n = 'a' +\n  'b';"),
        ] {
            let expected = text.replacen("+\n  ", "+¦ ", 1);
            assert_eq!(joined(language, text), expected, "{language}");
        }
        assert_eq!(joined("c", "puts(\"\\x41\"\n  \"B\");"), "puts(\"\\x41\"¦ \"B\");");
        assert_eq!(joined("python", "s = (\"a{}\"\n  f\"{b}\")"), "s = (\"a{}\"¦ f\"{b}\")");
        assert_eq!(joined("cpp", "auto s = R\"(a)\"\n  R\"(b)\";"), "auto s = R\"(a)\"¦ R\"(b)\";");
    }

    #[test]
    fn a_long_chain_is_not_scanned_again_from_every_line() {
        let text = format!("var s = ¦{}¦;", vec!["\"a\""; 1500].join(" +\n  "));
        assert_eq!(joined("csharp", &text), format!("var s = \"{}\";", "a".repeat(1500)));
    }
}
