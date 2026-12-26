//! The kind of an expression, read from its text alone: what a postfix template limited to some kinds is offered for.

use regex::Regex;
use std::sync::LazyLock;

/// The kinds a template can be limited to: the id in the settings file and its name.
pub const KINDS: [(&str, &str); 10] = [
    ("string", "String"),
    ("number", "Number"),
    ("boolean", "Boolean"),
    ("null", "Null"),
    ("array", "Array"),
    ("object", "Object"),
    ("function", "Function"),
    ("call", "Call"),
    ("member", "Member access"),
    ("identifier", "Identifier"),
];

macro_rules! regex {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
    };
}

regex!(
    NUMBER,
    r"^[+-]?(?:0[xX][\da-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|(?:\d[\d_]*(?:\.[\d_]*)?|\.\d[\d_]*)(?:[eE][+-]?\d+)?)(?:[a-zA-Z][a-zA-Z0-9]*)?$"
);
regex!(IDENTIFIER, r"^(?:@|r#)?[\p{L}_$][\p{L}\p{N}_$]*$");
regex!(
    FUNCTION,
    r"^(?:async\s+)?(?:(?:function|lambda|delegate|func)\b|(?:<[^>\n]*>\s*)?(?:\([^()\n]*\)|[\p{L}_$][\p{L}\p{N}_$]*)\s*=>)"
);
regex!(ARROW, r"^(?:\([^()\n]*\)|[\p{L}_$][\p{L}\p{N}_$]*)\s*->");
regex!(CLOSURE, r"^(?:move\s+)?(?:\|[^|]+\||\|\|(?:\s|$))");
regex!(CPP_LAMBDA, r"^\[[^\]]*\]\s*[({]");
regex!(NEW_ARRAY, r"\[\s*\]\s*\{|^new\s+[^(){}]*\[[^\]]*\]$");
regex!(MACRO_LIST, r"^[\p{L}_][\p{L}\p{N}_]*!\s*\[");
regex!(STRUCT, r"^[\p{Lu}_][\p{L}\p{N}_$]*(?:(?:\.|::)[\p{L}\p{N}_$]+)*\s*\{");
regex!(
    BOOLEAN,
    r"(?:^|[^=!<>])(?:===|!==|==|!=|&&|\|\|)(?:[^=]|$)|(?:^|[^<>])(?:<=|>=)(?:[^=]|$)|\s(?:and|or|is|in|instanceof|not\s+in|is\s+not)\s|(?:^|[^=!])!i[sn]\s|\s[<>]\s"
);
regex!(CALLED, r#"[)\]}>\p{L}\p{N}_$!?.'"`]\s*$"#);
regex!(ACCESS, r"(?:^|[^.])\.(?:[^.]|$)|::|->|\?\.");
regex!(DECIMAL, r"\d\.\d");

/// The outside of an expression: `surface` has a blank for every byte in a string or in brackets.
struct Outline {
    surface: String,
    /// The bracketed parts: their opening bracket and bytes.
    groups: Vec<(char, std::ops::Range<usize>)>,
}

/// Where the string whose quote is at byte `at` of `text` ends.
fn string_end(text: &str, at: usize) -> usize {
    let quote = text[at..].chars().next().unwrap_or('"');
    let mut chars = text[at + 1..].char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\\' {
            chars.next();
        } else if c == quote {
            // `""` in a verbatim string is a quote.
            if quote == '"' && i > 0 && chars.peek().is_some_and(|(_, c)| *c == '"') {
                chars.next();
                continue;
            }
            return at + 1 + i + 1;
        }
    }
    text.len()
}

fn outline(text: &str) -> Outline {
    let (mut surface, mut groups, mut open) = (String::new(), Vec::new(), Vec::new());
    let mut i = 0;
    while let Some(c) = text[i..].chars().next() {
        let next = if matches!(c, '"' | '\'' | '`') { string_end(text, i) } else { i + c.len_utf8() };
        let outside = open.is_empty() && !matches!(c, '"' | '\'' | '`' | '(' | '[' | '{' | ')' | ']' | '}');
        if outside {
            surface.push(c);
        } else {
            surface.extend(std::iter::repeat_n(' ', next - i));
        }
        match c {
            '(' | '[' | '{' => open.push((c, i)),
            ')' | ']' | '}' => {
                if let Some((bracket, from)) = open.pop()
                    && open.is_empty()
                {
                    groups.push((bracket, from..next));
                }
            }
            _ => {}
        }
        i = next;
    }
    Outline { surface, groups }
}

impl Outline {
    /// The bracket that the whole text is in.
    fn around(&self) -> Option<char> {
        self.groups.first().filter(|(_, r)| r.start == 0 && r.end == self.surface.len()).map(|(c, _)| *c)
    }

    fn last(&self) -> Option<(char, usize)> {
        self.groups.last().filter(|(_, r)| r.end == self.surface.len()).map(|(c, r)| (*c, r.start))
    }
}

/// Whether `text` is one string literal: prefixed, raw and triple-quoted ones too.
fn is_string(text: &str) -> bool {
    let body = text.trim_start_matches(['$', '@', 'r', 'b', 'f', 'u', 'R', 'B', 'F', 'U']);
    if text.len() - body.len() > 3 {
        return false;
    }
    let hashes = body.len() - body.trim_start_matches('#').len();
    let body = &body[hashes..];
    let Some(quote) = body.chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) else { return false };
    let fence = "#".repeat(hashes);
    let triple = quote.to_string().repeat(3);
    if hashes > 0 || body.starts_with(&triple) {
        let mark = if body.starts_with(&triple) { triple } else { quote.to_string() };
        let end = format!("{mark}{fence}");
        return body[mark.len()..].find(&end).is_some_and(|i| mark.len() + i + end.len() == body.len());
    }
    body.len() > 1 && body.ends_with(quote) && string_end(body, 0) == body.len()
}

fn is_function(text: &str, c_family: bool) -> bool {
    let lambda = text.starts_with('{') && text.ends_with('}') && text.contains("->");
    // `p->x` is a member in C.
    FUNCTION.is_match(text)
        || CLOSURE.is_match(text)
        || if c_family { CPP_LAMBDA.is_match(text) && text.ends_with('}') } else { ARROW.is_match(text) || lambda }
}

/// The kind of `expression`, one of [`KINDS`], when its text tells.
pub fn kind(expression: &str, language: &str) -> Option<&'static str> {
    let mut s = expression.trim();
    let shape = loop {
        s = s.strip_prefix("await").filter(|r| r.starts_with(char::is_whitespace)).map_or(s, str::trim_start);
        let shape = outline(s);
        match shape.around() {
            Some('(') if !s[1..s.len() - 1].trim().is_empty() => s = s[1..s.len() - 1].trim(),
            _ => break shape,
        }
    };
    if s.is_empty() {
        return None;
    }
    let not = s.strip_prefix("not").is_some_and(|r| r.starts_with(char::is_whitespace));
    if s.starts_with('!') || not || matches!(s, "true" | "false" | "True" | "False") {
        return Some("boolean");
    }
    if is_string(s) {
        return Some("string");
    }
    if matches!(s, "null" | "nil" | "None" | "undefined" | "nullptr") {
        return Some("null");
    }
    if NUMBER.is_match(s) {
        return Some("number");
    }
    if is_function(s, crate::templates::c_family(language)) {
        return Some("function");
    }
    if s.strip_prefix("new").is_some_and(|r| r.starts_with([' ', '\t', '\n', '['])) && shape.last().is_some() {
        let object = if s.ends_with('}') { "object" } else { "call" };
        return Some(if NEW_ARRAY.is_match(s) { "array" } else { object });
    }
    match (shape.around(), shape.last()) {
        (Some('['), _) => return Some("array"),
        (Some('{'), _) => return Some("object"),
        (_, Some(('[', _))) if MACRO_LIST.is_match(s) => return Some("array"),
        // Go composite literals and Rust struct expressions.
        (_, Some(('{', _))) if s.starts_with("map[") => return Some("object"),
        (_, Some(('{', _))) if s.starts_with('[') => return Some("array"),
        (_, Some(('{', _))) if STRUCT.is_match(s) => return Some("object"),
        _ => {}
    }
    // Postfix operators (`?`, `!!`, `!`) don't change the kind.
    let t = s.trim_end_matches(['?', '!', ' ']);
    let shape = outline(t);
    if BOOLEAN.is_match(&shape.surface) {
        return Some("boolean");
    }
    if let Some(('(', from)) = shape.last()
        && CALLED.is_match(&t[..from])
    {
        return Some("call");
    }
    let surface = DECIMAL.replace_all(&shape.surface, "0");
    if shape.groups.iter().any(|(bracket, _)| *bracket == '[') || ACCESS.is_match(&surface) {
        return Some("member");
    }
    IDENTIFIER.is_match(t).then_some("identifier")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_expressions_kind_is_read_from_its_text() {
        for (expression, language, want) in [
            ("\"a \\\" b\"", "typescript", "string"),
            ("'x'", "python", "string"),
            ("f\"{a}\"", "python", "string"),
            ("r#\"a \"b\" c\"#", "rust", "string"),
            ("\"\"\"a \"b\" c\"\"\"", "kotlin", "string"),
            ("$@\"a \"\"b\"\"\"", "csharp", "string"),
            ("`a ${b}`", "typescript", "string"),
            ("42", "rust", "number"),
            ("0xFFu32", "rust", "number"),
            ("-1.5e3", "java", "number"),
            ("true", "java", "boolean"),
            ("!ready", "java", "boolean"),
            ("not ready", "python", "boolean"),
            ("a == b", "java", "boolean"),
            ("a && b()", "java", "boolean"),
            ("x is None", "python", "boolean"),
            ("x !is String", "kotlin", "boolean"),
            ("a < b", "go", "boolean"),
            ("(a >= b)", "go", "boolean"),
            ("None", "python", "null"),
            ("nil", "go", "null"),
            ("[1, 2]", "typescript", "array"),
            ("[]int{1}", "go", "array"),
            ("vec![1]", "rust", "array"),
            ("new int[3]", "java", "array"),
            ("new[] { 1 }", "csharp", "array"),
            ("{ a: 1 }", "typescript", "object"),
            ("map[string]int{}", "go", "object"),
            ("Point { x: 1 }", "rust", "object"),
            ("(a, b) => a + b", "typescript", "function"),
            ("x -> x + 1", "java", "function"),
            ("|x| x + 1", "rust", "function"),
            ("lambda x: x", "python", "function"),
            ("{ x -> x }", "kotlin", "function"),
            ("[&](int a) { return a; }", "cpp", "function"),
            ("foo(a, b)", "rust", "call"),
            ("a.b().c(1)", "rust", "call"),
            ("await load()", "typescript", "call"),
            ("load()?", "rust", "call"),
            ("new User(\"a\")", "java", "call"),
            ("user.name", "java", "member"),
            ("items[0]", "java", "member"),
            ("std::cout", "cpp", "member"),
            ("p->next", "cpp", "member"),
            ("user?.name", "typescript", "member"),
            ("(name)", "java", "identifier"),
            ("été", "python", "identifier"),
        ] {
            assert_eq!(kind(expression, language), Some(want), "{expression}");
        }
        for expression in ["", "a + b", "\"a\" + \"b\"", "()"] {
            assert_eq!(kind(expression, "java"), None, "{expression}");
        }
    }
}
