//! Complete Current Statement: closes the brackets and quotes the caret's line leaves open, adds its `;`, `:` or `,` or
//! gives a header its block, and puts the caret on the line where the code goes on. The syntax tree tells what is
//! missing and whether the statement goes on below; the line's text decides the rest.

use crate::actions::{Out, Sel, comment_tokens, line_end, line_start};
use crate::smartkeys::statement::{SERVICE, offset};
use ide_core::{CancellationToken, LanguageId, Pos};
use ide_syntax::{Snapshot, SyntaxErrorKind, SyntaxNode};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::Node;

macro_rules! re {
    ($pattern:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
        &*RE
    }};
}

fn is_js(language: &str) -> bool {
    matches!(language, "javascript" | "javascriptreact" | "typescript" | "typescriptreact")
}

fn is_c(language: &str) -> bool {
    matches!(language, "c" | "cpp" | "objective-c" | "objective-cpp")
}

/// Statements end with `;`.
fn has_semicolons(language: &str) -> bool {
    is_js(language)
        || is_c(language)
        || matches!(language, "java" | "csharp" | "rust" | "php" | "dart" | "groovy" | "zig")
}

/// Blocks close with a word (`end`) or by indentation: never complete them with braces.
fn has_word_blocks(language: &str) -> bool {
    matches!(
        language,
        "python"
            | "gdscript"
            | "ruby"
            | "lua"
            | "elixir"
            | "haskell"
            | "shellscript"
            | "julia"
            | "erlang"
            | "fsharp"
            | "fsharp-signature"
            | "ocaml"
            | "ocaml-interface"
            | "yaml"
            | "markdown"
            | "mdx"
            | "plaintext"
            | "makefile"
            | "cmake"
            | "toml"
            | "ini"
            | "properties"
            | "sql"
            | "r"
            | "perl"
            | "powershell"
            | "bat"
    )
}

/// `if`, `for` and `while` take their condition in parentheses.
fn has_paren_conditions(language: &str) -> bool {
    is_js(language) || is_c(language) || matches!(language, "java" | "csharp" | "php" | "dart" | "kotlin" | "groovy")
}

/// `struct S`, `class A : public B`, `template <typename T> class A`.
fn is_c_type(code: &str) -> bool {
    re!(
        r"^\s*(template\s*<[^>]*>\s*)?(typedef\s+)?(struct|class|union|enum(\s+(class|struct))?)(\s+[\w:]+)?(\s+final)?(\s*:\s*[^{};()]+)?\s*$"
    )
    .is_match(code)
}

/// A condition's keyword with nothing after it yet (`for`, `} else if`).
fn is_bare_condition(code: &str) -> bool {
    re!(r"^\s*(\}\s*)?(else\s+)?(if|elseif|for|foreach|while|switch|catch|synchronized)$").is_match(code)
}

/// The head of a function without its parameter list.
fn is_function_name(code: &str) -> bool {
    re!(
        r"^\s*((pub(\([^)]*\))?|async|const|unsafe|extern|export|default|static|private|public|protected|internal|open|override|suspend|inline|operator|infix|tailrec)\s+)*(func|fn|fun|function)\s+[\w$]+(<[^>]*>)?$"
    )
    .is_match(code)
}

fn starts_block(code: &str) -> bool {
    re!(
        r"^\s*(if|else|elseif|for|foreach|while|do|switch|try|catch|finally|fn|fun|func|function|class|struct|enum|impl|trait|interface|object|match|when|loop|unsafe|mod|namespace)\b"
    )
    .is_match(code)
}

macro_rules! modifiers {
    () => {
        "(?:public|protected|private|internal|static|final|abstract|sealed|non-sealed|open|data|export|default|async|override|partial|readonly|unsafe|const|extern|inline|virtual|synchronized|native|strictfp|transient)"
    };
}

/// Whether `code`, a line without its comment, opens a block that is completed with `{ }`.
fn is_block_head(code: &str, language: &str) -> bool {
    if has_word_blocks(language) || code.ends_with(['{', ';', ',']) {
        return false;
    }
    // `public final class A`, `@Entity record R(…)`
    let declaration = re!(concat!(
        r"^\s*(?:@[\w.]+(?:\([^)]*\))?\s+)*(?:",
        modifiers!(),
        r"\s+)+(?:(?:class|interface|enum|record|struct|trait|object|function|fun|fn|func|impl)\b|@interface\b)"
    ));
    if starts_block(code) || declaration.is_match(code) || is_function_name(code) || is_c(language) && is_c_type(code) {
        return true;
    }
    // `[modifiers] [<T>] Type name(params) [throws X]`, or a constructor with modifiers.
    let method = re!(concat!(
        r"^\s*(?:@[\w.]+(?:\([^)]*\))?\s+)*(?:(?:",
        modifiers!(),
        r"\s+)*(?:<[^>]*>\s+)?[\w$][\w$.<>\[\],?]*(?:\s*<[^>]*>)?(?:\[\])*\s+|(?:",
        modifiers!(),
        r"\s+)+)[\w$]+\s*\([^;{}=]*\)(?:\s*throws\s+[\w$.,\s]+)?$"
    ));
    matches!(language, "java" | "csharp" | "groovy")
        && !re!(r"^\s*(return|throw|new|else|yield|assert|case|goto|await|delete|typeof)\b").is_match(code)
        && !re!(r"\b(abstract|native)\b").is_match(code)
        && method.is_match(code)
}

/// The brackets and quotes of a piece of code, outside its strings.
#[derive(Default)]
struct Scan {
    /// The brackets left open, the innermost last, with where they are.
    open: Vec<(usize, char)>,
    /// A closing bracket had no opening one.
    unmatched: bool,
    quote: Option<char>,
}

fn closer(open: char) -> char {
    match open {
        '(' => ')',
        '[' => ']',
        _ => '}',
    }
}

fn scan(code: &str, quotes: &[char]) -> Scan {
    let mut out = Scan::default();
    let mut escaped = false;
    for (i, c) in code.char_indices() {
        match (out.quote, c) {
            _ if escaped => escaped = false,
            (Some(_), '\\') => escaped = true,
            (Some(q), c) if q == c => out.quote = None,
            (Some(_), _) => {}
            (None, c) if quotes.contains(&c) => out.quote = Some(c),
            (None, '(' | '[' | '{') => out.open.push((i, c)),
            (None, ')' | ']' | '}') => match out.open.last() {
                Some((_, o)) if closer(*o) == c => drop(out.open.pop()),
                _ => out.unmatched = true,
            },
            _ => {}
        }
    }
    out
}

const QUOTES: &[char] = &['"', '\'', '`'];

/// The quote of a literal `code` leaves open; Rust's `'a` is a lifetime.
fn unclosed_quote(code: &str, language: &str) -> Option<char> {
    scan(code, if language == "rust" { &QUOTES[..1] } else { QUOTES }).quote
}

/// The closers of the brackets `code` leaves open, the innermost first; none for a line that goes on from above.
fn missing_closers(code: &str) -> String {
    let found = scan(code, QUOTES);
    if found.unmatched || found.quote.is_some() {
        return String::new();
    }
    found.open.iter().rev().map(|(_, c)| closer(*c)).collect()
}

/// The closers a header lacks before its `{` (`if (foo(x) {`), and where they go. `None` for another line that ends in
/// `{` (`foo({`, `items.map((x) => {`).
fn closers_before_brace(code: &str, language: &str) -> Option<(usize, String)> {
    let before = code.strip_suffix('{').filter(|_| !has_word_blocks(language))?.trim_end();
    if before.is_empty() || before.ends_with(['[', '(', ',', '=']) || before.ends_with("=>") || before.ends_with("->") {
        return None;
    }
    let head = before.trim_start();
    let head = head.strip_prefix('}').map_or(before, str::trim_start);
    let closers = missing_closers(head);
    let fits = !closers.is_empty() && !closers.contains('}') && is_block_head(&format!("{head}{closers}"), language);
    fits.then_some((before.len(), closers))
}

/// Where a line's trailing comment starts, without the space before it.
fn code_end(text: &str, comment: Option<&str>) -> usize {
    let Some(comment) = comment else { return text.len() };
    let (mut quote, mut escaped) = (None, false);
    for (i, c) in text.char_indices() {
        match quote {
            _ if escaped => escaped = false,
            Some(_) if c == '\\' => escaped = true,
            Some(q) if q == c => quote = None,
            Some(_) => {}
            None if QUOTES.contains(&c) => quote = Some(c),
            None if text[i..].starts_with(comment) => return text[..i].trim_end().len(),
            None => {}
        }
    }
    text.len()
}

fn leading(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// The new text and the caret in it.
type Done = (String, usize);

/// The caret's line of a text.
struct Line<'a> {
    text: &'a str,
    language: &'a str,
    /// One level of indentation.
    unit: &'a str,
    range: Range<usize>,
    /// The line without blanks at its end, and without its trailing comment.
    full: &'a str,
    code: &'a str,
    /// The line is a comment.
    comment: bool,
    token: Option<&'static str>,
}

impl<'a> Line<'a> {
    fn new(text: &'a str, at: usize, language: &'a str, unit: &'a str) -> Option<Self> {
        let range = line_start(text, at)..line_end(text, at);
        let full = text[range.clone()].trim_end();
        let trimmed = full.trim_start();
        if trimmed.is_empty() {
            return None;
        }
        let token = comment_tokens(language).0;
        let comment = ["//", "#", "*", "/*", "--"].iter().any(|t| trimmed.starts_with(t));
        let code = if comment { full } else { &full[..code_end(full, token)] };
        Some(Self { text, language, unit, range, full, code, comment, token })
    }

    fn indent(&self) -> &'a str {
        leading(&self.text[self.range.clone()])
    }

    /// The end of the code.
    fn end(&self) -> usize {
        self.range.start + self.code.len()
    }

    fn trailing(&self) -> &'a str {
        &self.full[self.code.len()..]
    }

    /// The text with `new` for the line; the caret `back` bytes before its end.
    fn with(&self, new: &str, back: usize) -> Done {
        let text = format!("{}{new}{}", &self.text[..self.range.start], &self.text[self.range.end..]);
        (text, self.range.start + new.len() - back)
    }

    /// `insert` after the code, its trailing comment, then a line indented by `indent` for the caret.
    fn then_line(&self, insert: &str, indent: &str) -> Done {
        self.with(&format!("{}{insert}{}\n{indent}", self.code, self.trailing()), 0)
    }

    /// The code after the line, past blanks and comments; `None` at the end of the file.
    fn next_code(&self) -> Option<&'a str> {
        let rest = self.text.get(self.range.end + 1..)?;
        let mut lines = rest.split('\n').map(str::trim);
        lines.find(|l| !l.is_empty() && !self.token.is_some_and(|t| l.starts_with(t)))
    }

    /// The lines above, the nearest first: indentation and code, without blank and comment lines.
    fn above(&self) -> impl Iterator<Item = (usize, &'a str)> {
        let above = self.text[..self.range.start].split('\n').rev().skip(1);
        let token = self.token;
        above.map(move |l| (leading(l).len(), l.trim_end())).filter_map(move |(indent, l)| {
            let code = l[..code_end(l, token)].trim();
            (!code.is_empty()).then_some((indent, code))
        })
    }
}

/// A `def` gets its `()`, with `self` in a class unless it is a static method, its `:` and a line for the body.
fn python_def(line: &Line) -> Option<Done> {
    let code = line.code;
    let name = re!(r"^\s*(?:async\s+)?def\s+[\p{L}\p{N}_]+").find(code)?.end();
    let rest = code[name..].trim_start();
    if !rest.is_empty() && !rest.starts_with('(') {
        return None;
    }
    let indent = line.indent().len();
    let parent = line.above().find(|(own, _)| *own < indent);
    let in_class = parent.is_some_and(|(_, l)| re!(r"^class\s+[\p{L}\p{N}_]").is_match(l) && l.ends_with(':'));
    let mut decorators = line.above().take_while(|(own, l)| *own == indent && l.starts_with('@'));
    let done = code.ends_with(':');
    let own = in_class && !done && !decorators.any(|(_, l)| re!(r"^@staticmethod\b").is_match(l));
    let own = if own { "self" } else { "" };
    let colon = if done { "" } else { ":" };
    let head = if rest.is_empty() {
        format!("{}({own}){colon}", &code[..name])
    } else {
        let open = code.len() - rest.len();
        match scan(&code[open..], &QUOTES[..2]).open.first() {
            Some(_) if rest[1..].trim().is_empty() => format!("{}{own}){colon}", code.trim_end()),
            Some(_) => format!("{code}){colon}"),
            None if !own.is_empty() && re!(r"^\(\s*\)").is_match(rest) => {
                let after = &rest[rest.find(')').unwrap_or(0)..];
                format!("{}({own}{after}{colon}", &code[..open])
            }
            None => format!("{code}{colon}"),
        }
    };
    Some(line.with(&format!("{head}{}\n{}{}", line.trailing(), line.indent(), line.unit), 0))
}

/// Whether a JavaScript `{` after `before` opens an object, not a block or a body.
fn opens_object(before: &str) -> bool {
    let s = before.trim_end();
    !re!(r"^\s*(case\b|default\s*:)").is_match(s)
        && re!(r"(?:=|\(|\[|,|:|\?|&&|\|\||\.\.\.|\breturn|\byield|\bawait|\bdefault)$").is_match(s)
}

/// Whether a Python `(` after `before` opens a tuple, not the arguments of a call.
fn opens_tuple(before: &str) -> bool {
    let s = before.trim_end();
    !re!(r#"[\p{L}\p{N}_$)\]"'`]$"#).is_match(s) || re!(r"\b(return|yield|await|not|and|or|in|is)$").is_match(s)
}

/// The innermost bracket opened above the line: the bracket, the text before it on its line, and that line's start.
fn enclosing<'a>(line: &Line<'a>) -> Option<(char, &'a str, usize)> {
    let mut stack: Vec<(char, &str, usize)> = Vec::new();
    let mut quote = None;
    let mut start = 0;
    for l in line.text[..line.range.start].split_inclusive('\n') {
        quote = quote.filter(|q| *q == '`');
        let mut escaped = false;
        for (i, c) in l.char_indices() {
            match quote {
                _ if escaped => escaped = false,
                Some(_) if c == '\\' => escaped = true,
                Some(q) if q == c => quote = None,
                Some(_) => {}
                None if line.token.is_some_and(|t| l[i..].starts_with(t)) => break,
                None if QUOTES.contains(&c) => quote = Some(c),
                None if "([{".contains(c) => stack.push((c, &l[..i], start)),
                None if ")]}".contains(c) => {
                    stack.truncate(stack.iter().rposition(|(o, ..)| closer(*o) == c).unwrap_or(0));
                }
                None => {}
            }
        }
        start += l.len();
    }
    stack.pop()
}

/// An element of a collection over several lines: a key gets its `: `, another element its `,` and a line for the next.
fn collection(line: &Line) -> Option<Done> {
    let python = line.language == "python";
    let code = line.code.trim();
    if code.starts_with([')', ']', '}']) {
        return None;
    }
    let (open, before, opened_at) = enclosing(line)?;
    match open {
        '{' if python || opens_object(before) => {}
        '[' => {}
        '(' if python && opens_tuple(before) => {}
        _ => return None,
    }
    // A bare name is a whole property in JavaScript, and the elements of a set have no `:`.
    let shorthand = !python && re!(r"^[\p{L}_$][\p{L}\p{N}_$]*$").is_match(code);
    let above = line.range.start.checked_sub(1).map(|end| line_start(line.text, end)..end);
    let above = above.filter(|r| r.start > opened_at).map_or("", |r| line.text[r].trim());
    let in_set = python && above.ends_with(',') && !above.contains(':') && !above.starts_with("**");
    let key = re!(
        r#"^(?:[rbfuRBFU]{0,2}(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')|[\p{L}_$][\p{L}\p{N}_$]*(?:\.[\p{L}_$][\p{L}\p{N}_$]*)*|-?\d+(?:\.\d+)?)$"#
    );
    if open == '{' && !shorthand && !in_set && key.is_match(code) {
        let trailing = line.text[line.end()..line.range.end].len();
        let new = format!("{}: {}", line.code, &line.text[line.end()..line.range.end]);
        return Some(line.with(&new, trailing));
    }
    let own = scan(line.code, QUOTES);
    let statement = re!(
        r"^(?:async\s+)?(?:for|if|elif|else|while|with|def|class|try|except|finally|import|from|return|raise|assert|pass|break|continue|global|nonlocal|del|match|case)\b"
    );
    let unfinished = code.ends_with([
        ',', '[', '{', '(', ':', ';', '=', '+', '-', '*', '/', '%', '&', '|', '^', '<', '>', '!', '?', '~', '\\',
    ]);
    if unfinished
        || own.unmatched
        || own.quote.is_some()
        || !own.open.is_empty()
        || python && statement.is_match(code)
        // The last element in parentheses may be the only one: `(1,)` is another value.
        || open == '(' && line.next_code().is_some_and(|l| l.starts_with(')'))
    {
        return None;
    }
    Some(line.then_line(",", line.indent()))
}

#[derive(Clone, Copy, PartialEq)]
enum Below {
    /// Something begun on this line goes on below (`foo(` with its `)` further down).
    Open,
    /// The line is in brackets opened above and may be a whole element.
    Inside,
}

/// Whether the statement on the line already goes on below, so that the line needs no closer and no `;`.
fn goes_on(line: &Line) -> Option<Below> {
    if line.comment || !(is_js(line.language) || matches!(line.language, "python" | "php")) {
        return None;
    }
    crate::smartkeys::parsed(line.language, line.text, |root| goes_on_in(line, root))
}

/// Nodes with whole statements or members: a line ending inside one may still end a statement.
fn is_list(kind: &str) -> bool {
    matches!(
        kind,
        "statement_block"
            | "class_body"
            | "switch_body"
            | "switch_case"
            | "switch_default"
            | "enum_body"
            | "interface_body"
            | "object_type"
            | "block"
            | "case_clause"
            | "compound_statement"
            | "declaration_list"
            | "colon_block"
            | "declare_statement"
            | "enum_declaration_list"
            | "match_block"
            | "switch_block"
            | "case_statement"
            | "default_statement"
            | "program"
            | "module"
    )
}

fn goes_on_in(line: &Line, root: Node) -> Option<Below> {
    let (text, end) = (line.text, line.end());
    let mut next = line.range.end;
    loop {
        next += text[next..].len() - text[next..].trim_start().len();
        match root.descendant_for_byte_range(next, next + 1).filter(|n| n.kind() == "comment" && n.end_byte() > next) {
            Some(comment) => next = comment.end_byte(),
            None => break,
        }
    }
    let mut node = root.descendant_for_byte_range(end - 1, end)?;
    while node.start_byte() >= end || node.end_byte() <= next {
        let parent = node.parent()?;
        // The statement ends here even if an `else` or a `while` goes on with the one around it.
        if node.is_named() && node.kind().ends_with("_statement") && !is_list(parent.kind()) {
            return None;
        }
        node = parent;
    }
    let mut outer = node;
    outer.parent()?;
    while let Some(parent) = outer.parent().filter(|p| p.parent().is_some()) {
        outer = parent;
    }
    let starts_above = node.start_byte() < line.range.start;
    let open = !missing_closers(line.code).is_empty();
    // A block opened on this line (`run(() => { a();`) has its brackets closed below as well. With an error further
    // out the parser may have taken the line for something else.
    if is_list(node.kind()) && (starts_above || !open) || outer.has_error() {
        return None;
    }
    let after = text[next..].chars().next();
    // `foo()` above `(` or `[` is one expression to the parser and seldom to who wrote it.
    if re!(r#"[\p{L}\p{N}_$)\]"'`]$"#).is_match(line.code) && !open && matches!(after, Some('(' | '[' | '`')) {
        return None;
    }
    let in_brackets = starts_above && text[node.start_byte()..].starts_with(['(', '[', '{']);
    // `"a"` above `"b"`, or `a` above `*rest`: more likely another element than one expression.
    let element = node.kind() == "concatenated_string" || re!(r"^(?:\*\*?|[-+])[^\s*]").is_match(&text[next..]);
    Some(if in_brackets || element { Below::Inside } else { Below::Open })
}

/// The indentation of the statement that ends with the `;` before `at`, which may have started lines above.
fn statement_indent<'t>(text: &'t str, language: &str, at: usize) -> Option<&'t str> {
    crate::smartkeys::parsed(language, text, |root| {
        let ends = |n: &Node| {
            n.end_byte() == at
                && ["statement", "declaration"].iter().any(|k| n.kind().ends_with(k))
                && n.kind() != "compound_statement"
        };
        let mut nodes = std::iter::successors(root.descendant_for_byte_range(at - 1, at), |n| n.parent());
        let mut found = None;
        for node in nodes.by_ref().take_while(|n| n.end_byte() == at && !is_list(n.kind())) {
            found = Some(node).filter(ends).or(found);
        }
        let start = found?.start_byte();
        let line = line_start(text, start);
        text[line..start].trim().is_empty().then(|| &text[line..start])
    })
}

/// `insert` after the code, then a line indented for what comes next.
fn new_line(line: &Line, insert: &str) -> Done {
    let code = line.code;
    let word_head = re!(
        r"\b(do(\s*\|[^|]*\|)?|then|where|of)$|^\s*(def|defp|defmodule|class|module|function|local function|if|unless|elsif|elseif|else|while|until|for|case|begin)\b"
    );
    let opens = code.ends_with(['{', ':'])
        || insert == ":"
        || has_word_blocks(line.language) && word_head.is_match(code) && !re!(r"^\s*module\b.*\bwhere$").is_match(code);
    if opens {
        return line.then_line(insert, &format!("{}{}", line.indent(), line.unit));
    }
    if insert.ends_with(';') {
        let text = format!("{}{insert}{}", &line.text[..line.end()], &line.text[line.end()..]);
        if let Some(indent) = statement_indent(&text, line.language, line.end() + insert.len()) {
            return line.then_line(insert, indent);
        }
    }
    line.then_line(insert, line.indent())
}

/// What the text of the line at `at` asks for; `None` on a blank line.
fn by_text(text: &str, at: usize, language: &str, unit: &str) -> Option<Done> {
    let line = Line::new(text, at, language, unit)?;
    let (code, indent, trailing) = (line.code, line.indent(), line.trailing());
    let below = goes_on(&line);
    if below != Some(Below::Open) && !line.comment {
        let python = if language == "python" { python_def(&line) } else { None };
        let special = python.or_else(|| (language == "python" || is_js(language)).then(|| collection(&line)).flatten());
        if special.is_some() {
            return special;
        }
    }
    let arrow = code.ends_with("=>");
    // A header still gets its block, unless the `{` is on the next line.
    let head = is_bare_condition(code) || arrow || is_block_head(code, language);
    if below.is_some()
        && (!head || !missing_closers(code).is_empty() || line.next_code().is_some_and(|l| l.starts_with('{')))
    {
        return Some(new_line(&line, ""));
    }
    let braces = !has_word_blocks(language) && !line.comment;
    if braces && has_paren_conditions(language) && is_bare_condition(code) {
        // `for` → `for (|) {`: the condition comes first.
        let rest = format!(") {{\n{indent}}}");
        return Some(line.with(&format!("{code} ({rest}"), rest.len()));
    }
    if braces && arrow && (is_js(language) || matches!(language, "dart" | "csharp")) {
        // The brackets still open and the `;` follow the body (`});`).
        let open = missing_closers(code);
        let variable = re!(r"^\s*(export\s+)?(const|let|var)\b").is_match(code);
        let end = if has_semicolons(language) && (!open.is_empty() || variable) { ";" } else { "" };
        let rest = format!("\n{indent}}}{open}{end}");
        return Some(line.with(&format!("{code} {{{trailing}\n{indent}{unit}{rest}"), rest.len()));
    }
    // The brackets the line opened and left open close first.
    let before_brace = if line.comment { None } else { closers_before_brace(code, language) };
    let (offset, mut closers) = before_brace.unwrap_or_else(|| {
        let none = line.comment || code.ends_with(['{', ',']);
        (code.len(), if none { String::new() } else { missing_closers(code) })
    });
    if !closers.is_empty() {
        if closers.ends_with('}') {
            // The brace is spaced like its opener: `{ name: "Ada" }`.
            if re!(r"\{\s").is_match(code) {
                closers.insert(closers.len() - 1, ' ');
            }
            if has_semicolons(language) {
                closers.push(';');
            }
        }
        let new = format!("{}{closers}{}", &code[..offset], &text[line.range.start + offset..line.range.end]);
        let (text, caret) = line.with(&new, 0);
        return by_text(&text, caret, language, unit).or(Some((text, caret)));
    }
    if braces && is_block_head(code, language) {
        // A function needs its parameters, and a C type ends with `};`.
        let params = if is_function_name(code) { "()" } else { "" };
        let end = if is_c(language) && is_c_type(code) { ";" } else { "" };
        let rest = format!("\n{indent}}}{end}");
        return Some(line.with(&format!("{code}{params} {{{trailing}\n{indent}{unit}{rest}"), rest.len()));
    }
    let mut insert = String::new();
    if has_semicolons(language) && !line.comment && !code.ends_with([';', '{', '}', ',', ':']) {
        insert.extend(unclosed_quote(code, language));
        insert.push(';');
    }
    let python_head = re!(
        r"^\s*((async\s+)?(def|for|with)\b|(class|if|elif|while|except)\b|(else|try|finally)\s*$|(match|case)\s+[^\s=:.(\[])"
    );
    let godot = re!(r"^\s*(def|elif|static\s+func)\b");
    let colon = language == "python" && python_head.is_match(code)
        || language == "gdscript" && (starts_block(code) || godot.is_match(code));
    if colon && !code.ends_with(':') {
        insert = ":".to_owned();
    }
    Some(new_line(&line, &insert))
}

/// Whether the head on the line has no `end`: something else comes first at its indentation or below it.
fn is_unterminated(line: &Line) -> bool {
    let indent = line.indent().len();
    for next in line.text.get(line.range.end + 1..).unwrap_or("").split('\n') {
        let own = leading(next).len();
        if next.trim().is_empty() || own > indent {
            continue;
        }
        if own < indent {
            return true;
        }
        if re!(r"^\s*(else|elsif|elseif|rescue|ensure|when|catch|after|in)\b").is_match(next) {
            continue;
        }
        return !re!(r"^\s*end\b").is_match(next);
    }
    true
}

/// Whether `code` starts a block that ends in `end`.
fn is_word_head(code: &str, language: &str) -> bool {
    match language {
        "ruby" => {
            re!(r"^\s*(def|class|module|if|unless|while|until|case|begin|for)\b|\bdo(\s*\|[^|]*\|)?$").is_match(code)
        }
        "lua" => re!(r"^\s*(local\s+)?(function|if|for|while)\b|=\s*function\b|\bfunction\s*\(.*\)$").is_match(code),
        "elixir" => re!(r"^\s*(defmodule|if|unless|case|cond|for|with|receive|try)\b").is_match(code),
        _ => false,
    }
}

/// The head of a block that ends in `end`: its `then` or `do`, a line for the body and the `end`.
fn word_block(line: &Line, broken: bool) -> Option<Done> {
    let code = line.code;
    let opener = match line.language {
        "lua" if re!(r"^\s*if\b").is_match(code) => Some("then"),
        "lua" if re!(r"^\s*(for|while)\b").is_match(code) => Some("do"),
        "elixir" => Some("do"),
        _ => None,
    };
    // Elixir parses `if x` as a call: only the indentation tells there.
    if !is_word_head(code, line.language)
        || re!(r"\bend\s*$|\bdo:").is_match(code)
        || !(broken || line.language == "elixir")
        || !is_unterminated(line)
    {
        return None;
    }
    let has = re!(r"\b(then|do)(\s*\|[^|]*\|)?$").is_match(code);
    let opener = opener.filter(|_| !has).map(|o| format!(" {o}")).unwrap_or_default();
    let indent = line.indent();
    let rest = format!("\n{indent}end");
    Some(line.with(&format!("{code}{opener}{}\n{indent}{}{rest}", line.trailing(), line.unit), rest.len()))
}

/// What the parser reports about the line: whether it is wrong there, and the tokens it misses, with where they go.
struct Errors {
    broken: bool,
    missing: Vec<(usize, char)>,
}

/// The errors that touch the line; `None` without a grammar.
fn errors(line: &Line, language: &LanguageId) -> Option<Errors> {
    let text = line.text;
    let found = SERVICE.syntax_errors(&Snapshot::text(language, text), &CancellationToken::new()).ok()?;
    let mut out = Errors { broken: false, missing: Vec::new() };
    let (first, last) = (line.range.start, line.range.end);
    for e in found.errors {
        let (from, to) = (offset(text, e.range.start), offset(text, e.range.end));
        if from > last || to < first {
            continue;
        }
        out.broken = true;
        let token = e.expected.as_deref().filter(|_| e.kind == SyntaxErrorKind::Missing);
        let Some(token) = token.filter(|t| matches!(*t, ";" | ")" | "]")).and_then(|t| t.chars().next()) else {
            continue;
        };
        // A token missing right after `;` or a brace belongs to some other construct.
        if (first..=line.end()).contains(&from) && !text[first..from].trim_end().ends_with([';', '{', '}']) {
            out.missing.push((from, token));
        }
    }
    Some(out)
}

/// The innermost statement or declaration at `at`, when it has no error.
fn statement(text: &str, language: &LanguageId, at: usize) -> Option<Range<usize>> {
    let start = line_start(text, at);
    let line = text[..start].matches('\n').count() as u32;
    let pos = Pos::new(line, text[start..at].encode_utf16().count() as u32);
    let found = SERVICE.structural_ranges(&Snapshot::text(language, text), pos, &CancellationToken::new()).ok()?;
    let span = |n: &SyntaxNode| offset(text, n.range.start)..offset(text, n.range.end);
    let inner = match (&found.statement, &found.declaration) {
        (Some(s), Some(d)) => {
            let (s, d) = (span(s), span(d));
            d.start <= s.start && s.end <= d.end
        }
        (s, _) => s.is_some(),
    };
    let node = if inner { found.statement } else { found.declaration };
    node.filter(|n| !n.has_error).map(|n| span(&n))
}

/// With the parser's help: the tokens it misses go where it expects them, a block that ends in `end` gets it, and from
/// inside a complete statement the caret goes below it. The line's text decides the rest.
fn by_tree(text: &str, at: usize, language: &str, unit: &str) -> Option<Done> {
    let line = Line::new(text, at, language, unit)?;
    let id = LanguageId::new(language);
    let rules = || by_text(text, at, language, unit);
    let Some(found) = errors(&line, &id) else { return rules() };
    if let Some(done) = word_block(&line, found.broken) {
        return Some(done);
    }
    let code = line.code;
    let below = text.get(line.range.end + 1..).map(|rest| rest.split('\n').next().unwrap_or(""));
    let allman = below.is_some_and(|l| l.trim() == "{");
    // The parser asks for a `;` after a block's head and in an open string: that would change what the code means.
    let finished_head = is_block_head(code, language) && missing_closers(code).is_empty() && !allman;
    if has_semicolons(language)
        && (finished_head || is_bare_condition(code) || unclosed_quote(code, language).is_some())
        || closers_before_brace(code, language).is_some()
    {
        return rules();
    }
    let mut closers: String = found.missing.iter().map(|(_, c)| *c).filter(|c| *c != ';').collect();
    let mut inserts: Vec<(usize, String)> =
        found.missing.iter().filter(|(_, c)| *c == ';').map(|(at, _)| (*at, ";".to_owned())).collect();
    if found.broken {
        let wanted = if code.ends_with(['{', ';']) { String::new() } else { missing_closers(code) };
        if wanted.starts_with(&closers) {
            closers = wanted;
        }
        if closers.ends_with('}') && has_semicolons(language) {
            closers.push(';');
        }
        if !closers.is_empty() && !code.ends_with('{') {
            inserts.insert(0, (line.end(), closers));
        }
    } else {
        // The block opens on the next line: go on inside it.
        if let Some(next) = below.filter(|_| allman && !code.ends_with([';', '{', '}'])) {
            let end = line.range.end + 1 + next.len();
            let insert = format!("\n{}{unit}", leading(next));
            return Some((format!("{}{insert}{}", &text[..end], &text[end..]), end + insert.len()));
        }
        let opens = re!(r"[{(\[:]$|\b(do|then)$").is_match(code) || is_word_head(code, language);
        let span = if opens { None } else { statement(text, &id, at) };
        if let Some(span) = span.filter(|s| s.start <= at && at <= s.end) {
            let end = line_end(text, span.start + text[span.clone()].trim_end().len());
            if end > line.range.end {
                let insert = format!("\n{}", leading(&text[line_start(text, span.start)..]));
                return Some((format!("{}{insert}{}", &text[..end], &text[end..]), end + insert.len()));
            }
        }
    }
    if inserts.is_empty() {
        return rules();
    }
    // Where two go to one place the closers come first.
    inserts.sort_by_key(|(at, _)| *at);
    let mut new = text.to_owned();
    for (at, insert) in inserts.iter().rev() {
        new.insert_str(*at, insert);
    }
    by_text(&new, line.range.start + leading(line.full).len(), language, unit).or(Some((new, at)))
}

/// The edit that finishes the statement at the caret. Several carets are left alone.
pub fn complete(text: &str, sels: &[Sel], language: &str, unit: &str) -> Option<Out> {
    let [Sel { head, .. }] = *sels else { return None };
    // The text rules know these languages well enough, with the tree only to see where a statement ends.
    let by_line = is_js(language) || matches!(language, "python" | "php" | "c" | "cpp" | "rust" | "go");
    let (new, caret) = if by_line { by_text(text, head, language, unit) } else { by_tree(text, head, language, unit) }?;
    let same = |a: &mut dyn Iterator<Item = (char, char)>| -> usize {
        a.take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum()
    };
    let start = same(&mut text.chars().zip(new.chars()));
    let end = same(&mut text[start..].chars().rev().zip(new[start..].chars().rev()));
    let edit = (start..text.len() - end, new[start..new.len() - end].to_owned());
    Some(Out { edits: vec![edit], sels: vec![Sel::caret(caret)] })
}

#[cfg(test)]
mod tests;
