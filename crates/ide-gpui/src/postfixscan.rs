//! The expression a postfix key applies to (`foo.bar().if`): scanned back from the dot, then widened to the
//! expressions around it. C# and the C family have rules of their own for literals, initializers and wrapped chains.

use std::ops::Range;

pub const C_LANGS: [&str; 4] = ["c", "cpp", "objective-c", "objective-cpp"];
const CPP_LANGS: [&str; 2] = ["cpp", "objective-cpp"];

pub fn c_family(language: &str) -> bool {
    C_LANGS.contains(&language)
}

fn cpp(language: &str) -> bool {
    CPP_LANGS.contains(&language)
}

const OPEN: [(char, char); 3] = [(')', '('), (']', '['), ('}', '{')];

fn ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn open_of(c: char) -> Option<char> {
    OPEN.iter().find(|(close, _)| *close == c).map(|(_, open)| *open)
}

fn ident_at(t: &[char], i: Option<usize>) -> bool {
    i.and_then(|i| t.get(i)).is_some_and(|c| ident(*c))
}

/// Index of the bracket opening the one that closes at `close - 1`; in C a `'` between digits separates them.
fn match_open(t: &[char], close: usize, digit_separators: bool) -> Option<usize> {
    let mut stack: Vec<char> = Vec::new();
    let mut i = close;
    while i > 0 {
        i -= 1;
        let c = t[i];
        let digit = |i: Option<usize>| i.and_then(|i| t.get(i)).is_some_and(char::is_ascii_hexdigit);
        if digit_separators && c == '\'' && digit(i.checked_sub(1)) && digit(Some(i + 1)) {
            continue;
        }
        if matches!(c, '"' | '\'' | '`') {
            i = skip_string_back(t, i + 1)?;
            continue;
        }
        if let Some(o) = open_of(c) {
            stack.push(o);
        } else if matches!(c, '(' | '[' | '{') {
            if stack.pop() != Some(c) {
                return None;
            }
            if stack.is_empty() {
                return Some(i);
            }
        }
    }
    None
}

/// Start of the string literal ending (with its quote) at `end`.
fn skip_string_back(t: &[char], end: usize) -> Option<usize> {
    let q = t[end - 1];
    let mut i = end.checked_sub(2)?;
    loop {
        if t[i] == '\n' && q != '`' {
            return None;
        }
        if t[i] == q {
            let bs = t[..i].iter().rev().take_while(|c| **c == '\\').count();
            if bs % 2 == 0 {
                let mut k = i;
                while k > 0
                    && "rbfuRBFU#".contains(t[k - 1])
                    && !(k > 1 && ident(t[k - 2]) && !"rbfuRBFU".contains(t[k - 2]))
                {
                    k -= 1;
                }
                return Some(k);
            }
        }
        i = i.checked_sub(1)?;
    }
}

/// Start of the `<…>` closing at `close - 1`. C# types hold tuples, C++ ones pointers, functions and constants.
fn match_generic(t: &[char], close: usize, language: &str) -> Option<usize> {
    let extra = match language {
        "csharp" => "()",
        _ if cpp(language) => "()*+-!/%|^'\"",
        _ => "",
    };
    let mut depth = 0;
    let mut i = close;
    while i > 0 && close - i < 200 {
        i -= 1;
        match t[i] {
            '>' if cpp(language) && i > 0 && t[i - 1] == '-' => i -= 1,
            '>' => depth += 1,
            '<' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            c if c.is_alphanumeric() || " \t\r\n_,.?:&[]$".contains(c) || extra.contains(c) => {}
            _ => return None,
        }
    }
    None
}

const GENERIC_LANGS: [&str; 15] = [
    "java",
    "kotlin",
    "rust",
    "csharp",
    "scala",
    "swift",
    "typescript",
    "typescriptreact",
    "javascript",
    "javascriptreact",
    "vue",
    "svelte",
    "dart",
    "cpp",
    "objective-cpp",
];

fn postfix_ops(language: &str) -> &'static str {
    match language {
        "rust" => "?",
        "kotlin" | "typescript" | "typescriptreact" => "!",
        "swift" => "!?",
        _ => "",
    }
}

/// `text` without the blanks behind it.
fn trimmed(t: &[char], mut end: usize) -> usize {
    while end > 0 && t[end - 1].is_whitespace() {
        end -= 1;
    }
    end
}

/// The word ending at `end` and where it starts.
fn word_back(t: &[char], end: usize) -> (String, usize) {
    let mut i = end;
    while i > 0 && ident(t[i - 1]) {
        i -= 1;
    }
    (t[i..end].iter().collect(), i)
}

/// Where `end` moves to over the `words` (with blanks behind them) before it.
fn skip_words_back(t: &[char], mut end: usize, words: &[&str], many: bool) -> usize {
    loop {
        let at = trimmed(t, end);
        let (word, start) = word_back(t, at);
        if at == end || !words.contains(&word.as_str()) {
            return end;
        }
        end = start;
        if !many {
            return end;
        }
    }
}

/// Start of a C number ending at `end`, with separators and an exponent: `1'000u`, `1e-5f`.
fn c_number(t: &[char], end: usize) -> Option<usize> {
    let mut i = end;
    while i > 0 {
        let (c, before) = (t[i - 1], i.checked_sub(2).map(|p| t[p]));
        let sign = matches!(c, '+' | '-') && before.is_some_and(|b| "eEpP".contains(b)) && i < end;
        let separator = c == '\'' && i < end && ident(t[i]) && before.is_some_and(|b| b.is_ascii_hexdigit());
        if !(c.is_ascii_alphanumeric() || c == '_' || c == '.' || sign || separator) {
            break;
        }
        i -= 1;
    }
    let outside = i == 0 || !(ident(t[i - 1]) || matches!(t[i - 1], '.' | '\''));
    (i < end && t[i].is_ascii_digit() && outside).then_some(i)
}

/// Whether the line `head` has a `//` outside its strings.
fn has_line_comment(head: &[char]) -> bool {
    let (mut i, mut quote) = (0, None);
    while i < head.len() {
        match (quote, head[i]) {
            // In a verbatim string a backslash is a character, and `""` a quote: closed and opened again here.
            (Some(false), '\\') => i += 1,
            (Some(_), '"') => quote = None,
            (None, '"') => quote = Some(i > 0 && head[i - 1] == '@'),
            (None, '/') if head.get(i + 1) == Some(&'/') => return true,
            _ => {}
        }
        i += 1;
    }
    false
}

/// `{ … }` that is no part of an expression, or is cut from one: `else { … }`, `return {1, 2}`, `mutable { … }`.
fn c_block(t: &[char], start: usize, end: usize) -> bool {
    const HEADS: [&str; 18] = [
        "if",
        "else",
        "for",
        "do",
        "while",
        "switch",
        "try",
        "catch",
        "return",
        "co_return",
        "co_yield",
        "throw",
        "case",
        "mutable",
        "noexcept",
        "const",
        "default",
        "goto",
    ];
    let first = t[start..end].iter().position(|c| !c.is_whitespace()).map_or(end, |p| start + p);
    let word: String = t[start..end].iter().take_while(|c| ident(**c)).collect();
    if t.get(first) == Some(&'{') || HEADS.contains(&word.as_str()) {
        return true;
    }
    // `if (a) { … }`, `[](int a) -> int { … }`
    let before = trimmed(t, start);
    let (word, _) = word_back(t, before);
    ["if", "for", "while", "switch", "catch", "constexpr"].contains(&word.as_str())
        || t[..before].ends_with(&['-', '>'])
}

/// Start (in chars) of the call/member chain ending at `end`; `end` itself when there is none.
pub fn scan_expression_start(t: &[char], end: usize, language: &str) -> usize {
    let mut i = end;
    let ops = postfix_ops(language);
    let (csharp, c_family) = (language == "csharp", c_family(language));
    let strict = csharp || c_family;
    let mut initializer = false;
    loop {
        let start = i;
        while let Some(&c) = i.checked_sub(1).map(|p| &t[p]) {
            if open_of(c).is_some() {
                let Some(o) = match_open(t, i, c_family) else { return if start == end { end } else { start } };
                i = o;
                if strict && t[o] == '{' {
                    initializer = true;
                    i = trimmed(t, i);
                }
                continue;
            }
            if matches!(c, '"' | '\'' | '`') {
                let Some(s) = skip_string_back(t, i) else { break };
                // The end of a raw `"""…"""` or a verbatim `@"…""…"` string, not a whole literal.
                if csharp && s > 0 && t[s - 1] == '"' {
                    return end;
                }
                i = s;
                while csharp && i > 0 && matches!(t[i - 1], '$' | '@') {
                    i -= 1;
                }
                // `L"…"`, `u8"…"`
                while c_family && i > 0 && "LuUR8".contains(t[i - 1]) {
                    i -= 1;
                }
                break;
            }
            // C# `!(a)` negates and `a!` doesn't; `a?[0]` is one expression.
            if csharp && (c == '!' || (c == '?' && t.get(i) == Some(&'['))) {
                let operand = i >= 2 && (t[i - 2].is_alphanumeric() || "_)]>\"".contains(t[i - 2]));
                if !operand {
                    break;
                }
                i -= 1;
                continue;
            }
            if ops.contains(c) || (c == '!' && language == "rust" && ident_at(t, i.checked_sub(2))) {
                i -= 1;
                continue;
            }
            // `List<int>.typeof`, `Foo<int>.new`: only C# and C++ templates take a type.
            if c == '>' && GENERIC_LANGS.contains(&language) && (i != end || strict) {
                match match_generic(t, i, language) {
                    Some(g) if g > 0 && (ident(t[g - 1]) || t[..g].ends_with(&[':', ':'])) => {
                        i = g;
                        continue;
                    }
                    _ => break,
                }
            }
            if let Some(number) = c_family.then_some(i).and_then(|i| c_number(t, i)) {
                i = number;
                break;
            }
            if ident(c) {
                while i > 0 && ident(t[i - 1]) {
                    i -= 1;
                }
                if csharp && i > 0 && t[i - 1] == '@' {
                    i -= 1;
                }
                // `"text"u8`, `"text"sv`
                if strict && i > 0 && t[i - 1] == '"' {
                    continue;
                }
            }
            break;
        }
        if i == start {
            break;
        }
        if strict {
            // `.5`
            if t[i].is_ascii_digit() && i > 0 && t[i - 1] == '.' && !(i > 1 && t[i - 2].is_ascii_digit()) {
                return end;
            }
            // A chain wrapped after its dots, not a sentence in the comment above.
            let blank = trimmed(t, i);
            let link = t[..blank].ends_with(&['.'])
                || (c_family && (t[..blank].ends_with(&['-', '>']) || t[..blank].ends_with(&[':', ':'])));
            if blank < i && link && !t[..blank].ends_with(&['.', '.']) {
                let line = t[..blank].iter().rposition(|c| *c == '\n').map_or(0, |p| p + 1);
                if !has_line_comment(&t[line..blank]) {
                    i = blank;
                }
            }
        }
        // `parser.template Take<int>()`
        if c_family {
            i = skip_words_back(t, i, &["template"], false);
        }
        let two = &t[i.saturating_sub(2)..i];
        let scope = two == [':', ':'];
        if two == ['?', '.'] || scope || two == ['-', '>'] {
            i -= 2;
        } else if two.ends_with(&['.']) && two != ['.', '.'] {
            i -= 1;
        } else {
            break;
        }
        // Not after a leading `::`: `return ::getpid()`.
        if csharp || (c_family && !scope) {
            i = trimmed(t, i);
        }
        if i == 0 {
            break;
        }
    }
    if i == end {
        return end;
    }
    if strict {
        // The start of the chain wasn't recognized: a part of it is no expression.
        let first = t[i..end].iter().position(|c| !c.is_whitespace()).map_or(end, |p| i + p);
        let rest = &t[first..end];
        let dotted = rest.starts_with(&['.']) || rest.starts_with(if csharp { &['?', '.'] } else { &['-', '>'] });
        let array = csharp && word_back(t, trimmed(t, i)).0 == "stackalloc";
        let cut = c_family
            && i > 0
            && t[i - 1] == '>'
            && (rest.starts_with(&[':', ':']) || rest.first().is_some_and(|c| "([{".contains(*c)));
        if dotted || array || cut {
            return end;
        }
    }
    if c_family {
        // Objective-C `@"…"`, `@[…]`, `@selector(…)`
        if i > 0 && t[i - 1] == '@' {
            i -= 1;
        }
        // `unsigned int.make_unique`, `typename T::type.new`
        const TYPE_WORDS: [&str; 7] = ["unsigned", "signed", "long", "short", "const", "typename", "struct"];
        i = skip_words_back(t, i, &TYPE_WORDS, true);
    }
    while i < t.len() && (t[i] == '.' || (t[i] == ':' && !c_family)) {
        i += 1;
    }
    if !matches!(language, "kotlin" | "rust" | "go" | "python") {
        i = skip_words_back(t, i, &["new"], false);
    }
    // `{ … }` belongs to a C# expression only as the initializer of `new`, in C++ also of a type (`Point{1, 2}`) or
    // as the body of a lambda.
    let is_new = t[i..end].starts_with(&['n', 'e', 'w']) && !ident_at(t, Some(i + 3));
    if initializer && ((csharp && !is_new) || (c_family && c_block(t, i, end))) {
        return end;
    }
    i
}

/// `a + b` needs parentheses for prefix templates.
pub fn is_compound(expr: &str) -> bool {
    let c: Vec<char> = expr.chars().collect();
    let at = |i: usize| c.get(i).copied();
    let mut depth = 0i32;
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        let before = i.checked_sub(1).and_then(at);
        if matches!(ch, '"' | '\'' | '`') {
            match c[i + 1..].iter().position(|x| *x == ch) {
                Some(p) => i += p + 1,
                None => return true,
            }
        } else if "([{".contains(ch) {
            depth += 1;
        } else if ")]}".contains(ch) {
            depth -= 1;
            // `(Type)x`
            let operand = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '"' | '\'');
            if ch == ')' && depth == 0 && at(i + 1).is_some_and(operand) {
                return true;
            }
        } else if depth == 0
            && (ch.is_whitespace() || "+-*/%<>=&|^?:,".contains(ch))
            && !(ch == ':' && (at(i + 1) == Some(':') || before == Some(':')))
            && !(ch == '-' && at(i + 1) == Some('>'))
            && !(ch == '>' && before == Some('-'))
            && !(ch == '?' && matches!(at(i + 1), Some('.' | '[')))
        {
            return true;
        }
        i += 1;
    }
    false
}

#[derive(Clone, Debug)]
pub struct Target {
    /// The key typed after the dot.
    pub key: String,
    /// Bytes of the expression, the dot and the key before the caret.
    pub whole: usize,
    pub expr: String,
    /// The expression starts a statement.
    pub statement: bool,
}

fn line_of(before: &str) -> &str {
    before.rsplit('\n').next().unwrap_or(before)
}

/// Whether a statement may start at the end of `before`: at the start of a line, and in the C family not on the next
/// line of an expression (`a &&⏎ b`).
fn starts_statement(before: &str, language: &str) -> bool {
    line_of(before).trim().is_empty() && (!c_family(language) || starts_c_statement(before))
}

fn starts_c_statement(before: &str) -> bool {
    let mut before = before.trim_end();
    // Comments between the two lines.
    loop {
        let line_start = before.len() - line_of(before).len();
        let comment = if before.ends_with("*/") { before.rfind("/*") } else { line_comment(line_of(before)) };
        match comment {
            Some(at) if before.ends_with("*/") => before = before[..at].trim_end(),
            Some(at) => before = before[..line_start + at].trim_end(),
            None => break,
        }
    }
    let words = |s: &str, any: &[&str]| any.contains(&word_at_end(s));
    if before.is_empty() || line_of(before).trim_start().starts_with('#') {
        return true;
    }
    match before.chars().next_back() {
        Some(';' | '}') => true,
        // The head of an `if`, not a call.
        Some(')') => {
            let t: Vec<char> = before.chars().collect();
            let head: String = t[..match_open(&t, t.len(), true).unwrap_or(0)].iter().collect();
            words(head.trim_end(), &["if", "for", "while", "switch", "catch", "constexpr"])
        }
        // A label, not `a ? b :`.
        Some(':') => {
            let statement = before.rfind([';', '{', '}']).map_or(0, |i| i + 1);
            !before.ends_with("::") && !before[statement..].replace("'?'", "").contains('?')
        }
        // A block, not a list of values.
        Some('{') => {
            let head = before[..before.len() - 1].trim_end();
            let since = head.rfind([';', '{', '}']).map_or(0, |i| i + 1);
            let is_enum = head[since..].split(|c: char| !ident(c)).any(|w| w == "enum");
            !(head.ends_with(['=', '(', ',', '[']) || words(head, &["return"]) || is_enum)
        }
        _ => words(before, &["else", "do"]),
    }
}

fn word_at_end(s: &str) -> &str {
    let start = s.char_indices().rev().take_while(|(_, c)| ident(*c)).last().map_or(s.len(), |(i, _)| i);
    &s[start..]
}

/// Where the `//` comment of `line` starts.
fn line_comment(line: &str) -> Option<usize> {
    line.match_indices("//").map(|(i, _)| i).find(|i| !inside_literal(line, *i, "cpp"))
}

/// Whether the byte `at` of `text` is inside a string or a comment of C#, C or C++. In a C# `$"…"` the text in
/// braces is code.
fn inside_literal(text: &str, at: usize, language: &str) -> bool {
    let t: Vec<(usize, char)> = text.char_indices().collect();
    let csharp = language == "csharp";
    let is = |i: usize, c: char| t.get(i).is_some_and(|x| x.1 == c);
    // The strings around the position: their quote count, whether backslashes escape, whether braces are code.
    struct Str {
        quotes: usize,
        escapes: bool,
        interpolated: bool,
    }
    let mut strings: Vec<Str> = Vec::new();
    // The depth of braces in the hole of each string; `None` while in its text.
    let mut holes: Vec<Option<usize>> = Vec::new();
    let mut i = 0;
    while i < t.len() && t[i].0 < at {
        let (from, c) = t[i];
        if let (Some(s), Some(None)) = (strings.last(), holes.last()) {
            if s.escapes && c == '\\' || s.interpolated && c == '{' && is(i + 1, '{') {
                i += 2;
            } else if s.interpolated && c == '{' {
                *holes.last_mut().unwrap() = Some(0);
                i += 1;
            } else if c == '"' && !s.escapes && s.quotes == 1 && is(i + 1, '"') {
                i += 2;
            } else if (0..s.quotes).all(|k| is(i + k, '"')) {
                i += s.quotes;
                strings.pop();
                holes.pop();
            } else if c == '\n' && s.escapes {
                strings.pop();
                holes.pop();
                i += 1;
            } else {
                i += 1;
            }
            if i >= t.len() || t[i].0 > at {
                return true;
            }
            continue;
        }
        let rest = &text[from..];
        let end_of = |len: Option<usize>| len.map_or(text.len(), |len| from + len);
        let skipped = if rest.starts_with("//") {
            Some(end_of(rest.find('\n')))
        } else if let Some(comment) = rest.strip_prefix("/*") {
            Some(end_of(comment.find("*/").map(|p| p + 4)))
        } else if !csharp && rest.starts_with("R\"") {
            let delimiter = rest[2..].split('(').next().unwrap_or("");
            Some(end_of(rest.find(&format!("){delimiter}\"")).map(|p| p + delimiter.len() + 2)))
        } else if c == '\'' && !(i > 0 && t[i - 1].1.is_ascii_hexdigit()) {
            let mut k = i + 1;
            while k < t.len() && !matches!(t[k].1, '\'' | '\n') {
                k += if t[k].1 == '\\' { 2 } else { 1 };
            }
            Some(t.get(k + 1).map_or(text.len(), |x| x.0))
        } else {
            None
        };
        if let Some(end) = skipped {
            if at < end || (end == text.len() && at <= end) {
                return true;
            }
            while i < t.len() && t[i].0 < end {
                i += 1;
            }
            continue;
        }
        if c == '"' {
            let run = t[i..].iter().take_while(|x| x.1 == '"').count();
            let quotes = if csharp && run >= 3 { run } else { 1 };
            let mark = |m: char| t[..i].iter().rev().take(2).take_while(|x| "$@".contains(x.1)).any(|x| x.1 == m);
            strings.push(Str {
                quotes,
                escapes: quotes == 1 && !(csharp && mark('@')),
                interpolated: csharp && mark('$'),
            });
            holes.push(None);
            i += quotes;
            continue;
        }
        if let Some(Some(depth)) = holes.last_mut() {
            match c {
                '{' | '(' | '[' => *depth += 1,
                '}' if *depth == 0 => *holes.last_mut().unwrap() = None,
                '}' | ')' | ']' => *depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        i += 1;
    }
    holes.last().is_some_and(Option::is_none)
}

/// The key and expression before the caret, for the innermost expression.
pub fn postfix_target(before: &str, language: &str) -> Option<Target> {
    let line = line_of(before);
    let key = &before[before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').len()..];
    if key.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let upto = before[..before.len() - key.len()].strip_suffix('.')?;
    if upto.ends_with('.') {
        return None;
    }
    let window: Vec<char> = upto.chars().rev().take(4000).collect::<Vec<_>>().into_iter().rev().collect();
    let start = scan_expression_start(&window, window.len(), language);
    if start >= window.len() {
        return None;
    }
    let expr: String = window[start..].iter().collect();
    // `1.` is a number being typed.
    if expr.starts_with(|c: char| c.is_ascii_digit()) && expr.chars().all(|c| c.is_ascii_digit() || c == '\'') {
        return None;
    }
    let from = upto.len() - expr.len();
    if c_family(language) || language == "csharp" {
        let directive = line.trim_start().strip_prefix('#').map(str::trim_start);
        if c_family(language) && directive.is_some_and(|d| d.starts_with("include") || d.starts_with("import")) {
            return None;
        }
        // A literal or a chain cut at a quote inside it (`$"{map["key"]}"`), or at a comment.
        let first = upto[..from].rfind('\n').map_or(0, |i| i + 1);
        if inside_literal(&upto[first..], from - first, language) {
            return None;
        }
    }
    Some(target(before, key, from, language))
}

/// The expression from the byte `from` to the dot before `key`.
fn target(before: &str, key: &str, from: usize, language: &str) -> Target {
    let dot = before.len() - key.len() - 1;
    Target {
        key: key.to_owned(),
        whole: before.len() - from,
        expr: before[from..dot].to_owned(),
        statement: starts_statement(&before[..from], language),
    }
}

/// The expressions a key may apply to that the text alone tells, the innermost first: in C# and the C family also with
/// the `!` and `await` before it, and in the C family the whole statement when it is one expression (with the `.key`
/// behind it a parser may take it for something else: `a == b.if`).
pub fn text_targets(before: &str, language: &str) -> Vec<Target> {
    let Some(inner) = postfix_target(before, language) else { return Vec::new() };
    let key = inner.key.clone();
    let mut out = vec![inner];
    if !c_family(language) && language != "csharp" {
        return out;
    }
    let start = before.len() - out[0].whole;
    let mut from = start;
    loop {
        let head = &before[..from];
        let blank = head.trim_end();
        if head.ends_with('!') {
            from -= 1;
        } else if blank.len() < head.len() && matches!(word_at_end(blank), "await" | "co_await") {
            from = blank.len() - word_at_end(blank).len();
        } else {
            break;
        }
    }
    if from < start {
        out.push(target(before, &key, from, language));
    }
    if c_family(language) && !out.iter().any(|t| t.statement) {
        let line = line_of(before);
        let from = before.len() - line.trim_start().len();
        let whole = target(before, &key, from, language);
        if whole.statement && !c_declaration(&whole.expr) && is_c_expression(&whole.expr) {
            out.push(whole);
        }
    }
    out
}

/// `Node *p = …`, `Foo &r = …`, `vector<int> v = …`, which also read as an assignment to `Node * p`.
fn c_declaration(text: &str) -> bool {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?s)^[\w:]+(?:\s*[*&]+|<.*>\s*[*&]*)\s*(?:const\s+)?\w+\s*=(?:[^=]|$)").unwrap()
    })
    .is_match(text)
}

/// Whether `text` is one C or C++ expression: operands with operators between them, all brackets closed.
fn is_c_expression(text: &str) -> bool {
    const WORDS: [&str; 15] = [
        "return",
        "if",
        "else",
        "for",
        "while",
        "do",
        "switch",
        "case",
        "goto",
        "break",
        "continue",
        "typedef",
        "using",
        "auto",
        "co_return",
    ];
    const PREFIX: [&str; 5] = ["new", "delete", "sizeof", "co_await", "typename"];
    let t: Vec<char> = text.trim().chars().collect();
    // Whether an operand has just ended, and whether it may be the type of a cast.
    let (mut operand, mut cast) = (false, false);
    let mut i = 0;
    let mut questions = 0;
    while i < t.len() {
        let c = t[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if ident(c) || matches!(c, '"' | '\'') {
            if operand && !cast {
                return false;
            }
            let mut end = i + 1;
            if ident(c) {
                let number = c.is_ascii_digit();
                while end < t.len()
                    && (ident(t[end])
                        || (number && matches!(t[end], '.' | '\''))
                        || (number
                            && matches!(t[end], '+' | '-')
                            && "eE".contains(t[end - 1])
                            && t.get(i + 1) != Some(&'x')))
                {
                    end += 1;
                }
                let word: String = t[i..end].iter().collect();
                if WORDS.contains(&word.as_str()) {
                    return false;
                }
                // A literal's prefix.
                if matches!(t.get(end), Some('"' | '\'')) {
                    i = end;
                    (operand, cast) = (false, false);
                    continue;
                }
                i = end;
                (operand, cast) = (!PREFIX.contains(&word.as_str()), false);
                // `Foo<int>(1)`: only a list of types closed before a `(`, `{` or `::`.
                if operand && t.get(i) == Some(&'<') {
                    let close =
                        (i + 1..t.len()).filter(|k| t[*k] == '>').find(|k| match_generic(&t, k + 1, "cpp") == Some(i));
                    if let Some(k) = close.filter(|k| matches!(t.get(k + 1), Some('(' | '{' | ':'))) {
                        i = k + 1;
                    }
                }
                continue;
            }
            while end < t.len() && t[end] != c {
                end += if t[end] == '\\' { 2 } else { 1 };
            }
            if end >= t.len() {
                return false;
            }
            i = end + 1;
            (operand, cast) = (true, false);
            continue;
        }
        if "([{".contains(c) {
            let close = (i + 1..t.len()).find(|k| open_of(t[*k]) == Some(c) && match_open(&t, k + 1, true) == Some(i));
            let Some(close) = close else { return false };
            if t[i..close].contains(&';') || (c == '{' && !operand) {
                return false;
            }
            cast = c == '(' && !operand && close > i + 1;
            operand = true;
            i = close + 1;
            continue;
        }
        let rest: String = t[i..(i + 3).min(t.len())].iter().collect();
        let two = &rest[..rest.char_indices().nth(2).map_or(rest.len(), |(k, _)| k)];
        if matches!(two, "++" | "--") {
            // Before or after its operand.
            i += 2;
            continue;
        }
        if two == "::" && !operand {
            i += 2;
            continue;
        }
        if !operand || (cast && "*&-+".contains(c) && t.get(i + 1).is_some_and(|n| ident(*n))) {
            if !"!~*&-+".contains(c) {
                return false;
            }
            (operand, cast) = (false, false);
            i += 1;
            continue;
        }
        let len = match rest.as_str() {
            "<<=" | ">>=" | "<=>" | "->*" => 3,
            _ if ["->", "::", "==", "!=", "<=", ">=", "&&", "||", "<<", ">>", ".*"].contains(&two) => 2,
            _ if ["+=", "-=", "*=", "/=", "%=", "&=", "|=", "^="].contains(&two) => 2,
            _ if "+-*/%<>=&|^.,".contains(c) => 1,
            _ if c == '?' => {
                questions += 1;
                1
            }
            _ if c == ':' && questions > 0 => {
                questions -= 1;
                1
            }
            _ => return false,
        };
        i += len;
        (operand, cast) = (false, false);
    }
    operand && questions == 0
}

/// `targets` and the wider expressions of the syntax tree: `ranges` (bytes of `before`, from the host's selection
/// ranges around the expression's last character) that start earlier and end between the dot and the caret.
/// shortcut: no node names, so the web's STOP_NODE filter becomes the text rules alone.
pub fn widen(before: &str, targets: Vec<Target>, ranges: &[Range<usize>], language: &str) -> Vec<Target> {
    let Some(first) = targets.first() else { return targets };
    let key = first.key.clone();
    let dot = before.len() - key.len() - 1;
    let inner = before.len() - first.whole;
    let mut out = targets;
    for r in ranges {
        if r.start >= inner || r.end < dot || r.end > before.len() || !before.is_char_boundary(r.start) {
            continue;
        }
        let text = before[r.start..dot].trim();
        let bare = strip_strings(text);
        let keyword = [
            "return", "let", "const", "var", "val", "throw", "yield", "else", "case", "await", "async", "if", "for",
            "while", "in", "of",
        ]
        .iter()
        .any(|k| text.strip_prefix(k).is_some_and(|rest| !rest.starts_with(ident)));
        if text.is_empty() || keyword || text.ends_with('.') || bare.contains([';', '{', '}']) {
            continue;
        }
        if out.iter().any(|t| t.expr == text)
            || (c_family(language) && !(is_c_expression(text) && !c_declaration(text)))
        {
            continue;
        }
        out.push(Target { expr: text.to_owned(), ..target(before, &key, r.start, language) });
    }
    out
}

fn strip_strings(s: &str) -> String {
    let (mut out, mut quote) = (String::new(), None);
    for c in s.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if matches!(c, '"' | '\'' | '`') => quote = Some(c),
            None => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(language: &str, code: &str) -> Vec<String> {
        text_targets(code, language).into_iter().map(|t| t.expr).collect()
    }

    fn cs(code: &str) -> Vec<String> {
        texts("csharp", &format!("class A {{ void F() {{\n  {code}"))
    }

    fn cpp(code: &str) -> Vec<String> {
        texts("cpp", &format!("void f() {{\n  {code}.par"))
    }

    #[test]
    fn compound_expressions() {
        for simple in ["a.b(c + d)", "Foo::new()", "user?.name", "rows?[0]", "p->next", "(*f)(x)"] {
            assert!(!is_compound(simple), "{simple}");
        }
        for compound in ["a + b", "(Foo &)x", "p-- > 0", "x > 0"] {
            assert!(is_compound(compound), "{compound}");
        }
    }

    #[test]
    fn csharp_literals_chains_and_prefixes() {
        for (code, want) in [
            (r#"$"hi {name}".return"#, vec![r#"$"hi {name}""#]),
            (r#"$@"a\b".return"#, vec![r#"$@"a\b""#]),
            (r#""a".Length.var"#, vec![r#""a".Length"#]),
            (r#""""raw""".par"#, vec![]),
            (r#"@"say ""hi""".par"#, vec![]),
            ("user!.Name.nn", vec!["user!.Name"]),
            ("user?.if", vec![]),
            ("x = List<int>.typeof", vec!["List<int>"]),
            ("a > b.par", vec!["b"]),
            ("await client.GetAsync(url).var", vec!["client.GetAsync(url)", "await client.GetAsync(url)"]),
            ("!(await IsOpenAsync()).if", vec!["(await IsOpenAsync())", "!(await IsOpenAsync())"]),
            ("!ok.if", vec!["ok", "!ok"]),
            (r#"$"{user.Name.par"#, vec!["user.Name"]),
            ("notawait x.if", vec!["x"]),
        ] {
            assert_eq!(cs(code), want, "{code}");
        }
    }

    #[test]
    fn csharp_takes_an_expression_as_a_whole_or_not_at_all() {
        for code in [
            "new Person { Name = n }",
            "new Person(new Id(1))\n  {\n    Name = n\n  }",
            "new List<int> { 1 }.Count",
            "new[] { 1, 2 }",
            "new { a, b }",
            "client\n    .GetAsync(url)",
            "items\n    ?.Where(x => x > 0)\n    .ToList()",
            "new List<(int Id, string Name)>()",
            "List<(int, string)>",
            "map?[\"key\"]",
            "items?[0]!.Name",
            "@event.Name",
            "\"abc\"u8.ToArray()",
            "1.5f",
            "client.\n    GetAsync(url)",
            "user!",
            "f(\"//x\").\n    b()",
            "x.A(@\"\\\\srv//\\\").\n    Foo()",
        ] {
            assert_eq!(cs(&format!("{code}.par")), [code]);
        }
        for code in [
            "p with { Name = n }",
            "x switch { _ => 1 }",
            "$\"{map[\"key\"]}\"",
            "a // the list\n    .ToList()",
            "a /* all */\n    .ToList()",
            "if (ok) { }",
            "return .5f",
            "stackalloc int[3]",
        ] {
            assert_eq!(cs(&format!("{code}.par")), [""; 0], "{code}");
        }
        assert_eq!(cs("// It is open.\n    Open().par"), ["Open()"]);
    }

    #[test]
    fn cpp_takes_an_expression_as_a_whole_or_not_at_all() {
        for code in [
            "p->next->value",
            "std::vector<int>",
            "std::map<std::string, std::vector<int *>>",
            "std::function<void(int)>",
            "std::make_unique<Foo>(1)",
            "::getpid()",
            "Point{1, 2}",
            "std::vector<int>{1, 2}.size()",
            "[&](int a) { return a; }(3)",
            "[] { return 1; }()",
            "new Foo(1)",
            "builder\n    .name(x)\n    ->build()",
            "builder.\n    build()",
            "L\"wide\"",
            "u8\"text\"",
            "\"text\"sv",
            "'c'",
            "1.5f",
            "(*it).first",
            "this->items_[i]",
            "static_cast<int>(x)",
            "parser.template Take<int>(10)",
            "[](int a) -> int { return a; }(3)",
            "std::get<N - 1>(t)",
            "Foo<N + 1>::value",
            "Foo<decltype(a->b)>::value",
            "sleep(1'000)",
            "1'000u",
            "1e-5f",
            "f(\"//x\").\n    b()",
            "builder->\n    build()",
            "unsigned int",
            "typename T::type",
            "名1.size()",
        ] {
            assert_eq!(cpp(code).first().map(String::as_str), Some(code));
        }
        for code in [
            "if (a) { }",
            "else { }",
            "return {1, 2}",
            "x = {1, 2}",
            "a() /* c */->b()",
            "a()\n    // go.\n    .b()",
            "[](int a) mutable { return a; }(3)",
            "R\"(say \"hi\")\"",
            "return .5f",
            "a // first\n    .b()",
            "i++",
        ] {
            assert!(cpp(code).iter().all(|t| t == code), "{code}: {:?}", cpp(code));
        }
        assert_eq!(cpp("// It is open.\n  open()"), ["open()"]);
        assert_eq!(cpp("return ::getpid()"), ["::getpid()"]);
        assert_eq!(cpp("*it"), ["it", "*it"]);
    }

    fn statement(code: &str) -> Option<String> {
        let before = format!("void f() {{\n  {code}.return");
        text_targets(&before, "cpp").into_iter().find(|t| t.statement).map(|t| t.expr)
    }

    #[test]
    fn cpp_statements() {
        for code in ["!ok", "a == b", "a < b", "i < n && ok", "*p", "-x", "~x", "foo * bar", "a ? b : c", "(int)x"] {
            assert_eq!(statement(code).as_deref(), Some(code));
        }
        for code in [
            "return a == b",
            "int y = a < b",
            "if (a) b",
            "else b",
            "f(a, b",
            "auto x = b",
            "int t = a\n    - b",
            "int x = a &&\n    b == c",
            "int x = a &&\n    b",
            "FILE *f = fopen(a, b)",
            "Foo &r = get()",
            "std::vector<Foo> v = make()",
            "int t = foo(x)\n    - b",
            "int v = a ? b :\n    c",
            "int a[] = {\n    x",
            "enum Kind {\n    x",
        ] {
            assert_eq!(statement(code), None, "{code}");
        }
        for before in [
            "g(); // go\n  // and",
            "if (a)",
            "if (a) b(); else",
            "#ifdef DEBUG",
            "case 1:",
            "case '?':",
            "{",
            "/* a */",
        ] {
            assert_eq!(statement(&format!("{before}\n  *p")).as_deref(), Some("*p"), "{before}");
        }
    }

    #[test]
    fn objective_c_messages_and_literals() {
        let objc = |code: &str| texts("objective-c", &format!("void f() {{\n  {code}.if"));
        assert_eq!(objc("[list containsObject:x]"), ["[list containsObject:x]"]);
        assert_eq!(objc("![list containsObject:x]"), ["[list containsObject:x]", "![list containsObject:x]"]);
        assert!(texts("objective-c", "#import <Foundation/Foundation.").is_empty());
        for code in ["@\"text\"", "@[a, b]", "@selector(foo)", "@(1)"] {
            assert_eq!(objc(code), [code]);
        }
    }
}
