//! Go run targets (web: `features/run/goTargets.ts`): `Test`, `Benchmark`, `Fuzz` and `Example` functions,
//! `t.Run` subtests with literal names and table-driven cases, and `main`. Comments and literal contents
//! are tokens of their own, so braces and words inside them never count.

use crate::targets::{Kind, Target};

struct Token {
    text: String,
    line: u32,
    literal: Option<String>,
}

fn is_ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// The value of a Go string literal (interpreted or raw).
fn string_value(text: &str) -> String {
    let quote = &text[..1];
    let inner = text[1..].strip_suffix(quote).unwrap_or(&text[1..]);
    if text.starts_with('`') {
        return inner.replace('\r', "");
    }
    let mut out = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let Some(e) = chars.next() else { break };
        let hex = |n: usize, chars: &mut std::iter::Peekable<std::str::Chars>| -> Option<char> {
            let digits: String = (0..n).filter_map(|_| chars.next_if(|c| c.is_ascii_hexdigit())).collect();
            (digits.len() == n).then(|| u32::from_str_radix(&digits, 16).ok().and_then(char::from_u32)).flatten()
        };
        match e {
            'a' => out.push('\x07'),
            'b' => out.push('\x08'),
            'f' => out.push('\x0c'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            'v' => out.push('\x0b'),
            'x' => out.extend(hex(2, &mut chars)),
            'u' => out.extend(hex(4, &mut chars)),
            'U' => out.extend(hex(8, &mut chars)),
            '0'..='7' => {
                let mut v = e.to_digit(8).unwrap_or(0);
                for _ in 0..2 {
                    if let Some(d) = chars.next_if(|c| ('0'..='7').contains(c)) {
                        v = v * 8 + d.to_digit(8).unwrap_or(0);
                    }
                }
                out.extend(char::from_u32(v));
            }
            other => out.push(other),
        }
    }
    out
}

/// The end (byte offset) of the quoted literal starting at `start` with `quote`.
fn quoted_end(text: &str, start: usize, quote: char) -> usize {
    let mut escaped = false;
    for (i, c) in text[start + 1..].char_indices() {
        let at = start + 1 + i;
        if quote == '`' {
            if c == '`' {
                return at + 1;
            }
            continue;
        }
        match (escaped, c) {
            (true, _) => escaped = false,
            (false, '\\') => escaped = true,
            (false, '\n') => return at,
            (false, c) if c == quote => return at + 1,
            _ => {}
        }
    }
    text.len()
}

/// A raw token: the text, its first line, and whether it starts a line.
struct Raw<'a> {
    text: &'a str,
    line: u32,
    at_line_start: bool,
}

fn scan(text: &str) -> Vec<Raw<'_>> {
    let mut out = Vec::new();
    let (mut i, mut line) = (0usize, 0u32);
    while i < text.len() {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        let end = if c.is_whitespace() {
            i + rest.find(|c: char| !c.is_whitespace()).unwrap_or(rest.len())
        } else if rest.starts_with("//") {
            i + rest.find('\n').unwrap_or(rest.len())
        } else if let Some(comment) = rest.strip_prefix("/*") {
            comment.find("*/").map_or(text.len(), |e| i + 2 + e + 2)
        } else if matches!(c, '"' | '`' | '\'') {
            quoted_end(text, i, c)
        } else if is_ident_start(c) {
            i + rest.find(|c: char| !is_ident(c)).unwrap_or(rest.len())
        } else if rest.starts_with(":=") {
            i + 2
        } else {
            i + c.len_utf8()
        };
        let token = &text[i..end];
        out.push(Raw { text: token, line, at_line_start: i == 0 || text.as_bytes()[i - 1] == b'\n' });
        line += token.matches('\n').count() as u32;
        i = end;
    }
    out
}

fn tokens(text: &str) -> Vec<Token> {
    scan(text)
        .into_iter()
        .filter(|r| !r.text.starts_with(char::is_whitespace) && !r.text.starts_with("//") && !r.text.starts_with("/*"))
        .map(|r| Token {
            text: r.text.to_owned(),
            line: r.line,
            literal: r.text.starts_with(['"', '`']).then(|| string_value(r.text)),
        })
        .collect()
}

/// `go test` turns spaces in a subtest name into underscores.
fn subtest_name(name: &str) -> String {
    name.chars().map(|c| if c.is_whitespace() { '_' } else { c }).collect()
}

struct Scan {
    tokens: Vec<Token>,
    pairs: std::collections::HashMap<usize, usize>,
    aliases: Vec<String>,
    out: Vec<Target>,
}

impl Scan {
    fn text(&self, i: usize) -> &str {
        self.tokens.get(i).map_or("", |t| t.text.as_str())
    }

    /// The receiver name of a `(t *testing.T)` parameter list between `start` and `end`, `Some("")` when unnamed.
    fn parameter(&self, start: usize, end: usize, ty: &str) -> Option<String> {
        let params: Vec<&Token> = self.tokens[start + 1..end].iter().filter(|t| t.text != ",").collect();
        let star = params.iter().position(|t| t.text == "*")?;
        if star > 1 {
            return None;
        }
        let tail: Vec<&str> = params[star + 1..].iter().map(|t| t.text.as_str()).collect();
        let valid = tail.len() == 3 && self.aliases.iter().any(|a| a == tail[0]) && tail[1] == "." && tail[2] == ty;
        let dot = self.aliases.iter().any(|a| a == ".") && tail.len() == 1 && tail[0] == ty;
        (valid || dot).then(|| if star == 1 { params[0].text.clone() } else { String::new() })
    }

    fn add(&mut self, row: u32, path: Vec<String>) {
        if !self.out.iter().any(|t| t.row == row && t.path == path) {
            self.out.push(Target { row, kind: Kind::Test, name: path.join("/"), path });
        }
    }

    fn subtests(&mut self, start: usize, end: usize, path: &[String], receiver: &str, ty: &str) {
        if receiver.is_empty() {
            return;
        }
        // Go tells siblings with the same name apart as `name#01`, `name#02`, … in the order they run.
        let mut seen = std::collections::HashMap::new();
        let mut i = start;
        while i < end {
            if self.text(i) != receiver
                || self.text(i + 1) != "."
                || self.text(i + 2) != "Run"
                || self.text(i + 3) != "("
            {
                i += 1;
                continue;
            }
            let Some(&close) = self.pairs.get(&(i + 3)) else {
                i += 1;
                continue;
            };
            let mut names: Vec<(u32, String)> = Vec::new();
            if let Some(arg) = self.tokens.get(i + 4) {
                if let Some(literal) = &arg.literal {
                    // A literal is the whole name only when the argument ends there: `"prefix-" + s` is not.
                    if self.text(i + 5) == "," {
                        names.push((self.tokens[i].line, literal.clone()));
                    }
                } else if let Some((table, keyed)) = self.range_table(start, i, &arg.text) {
                    // `t.Run(tc.name, …)` names its cases by a field; `for name, tc := range cases` by the keys.
                    let field = (self.text(i + 5) == ".").then(|| self.text(i + 6).to_owned());
                    for (first, body) in self.entries(table) {
                        match (&field, body) {
                            (Some(field), Some((open, close))) => {
                                let mut k = open + 1;
                                while k < close {
                                    if let Some(&end) = self.pairs.get(&k) {
                                        k = end + 1;
                                        continue;
                                    }
                                    if self.text(k) == field
                                        && self.text(k + 1) == ":"
                                        && let Some(name) = self.tokens.get(k + 2).and_then(|t| t.literal.clone())
                                    {
                                        names.push((self.tokens[k].line, name));
                                    }
                                    k += 1;
                                }
                            }
                            (None, _) if keyed && self.text(first + 1) == ":" => {
                                if let Some(name) = &self.tokens[first].literal {
                                    names.push((self.tokens[first].line, name.clone()));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            let paths: Vec<Vec<String>> = names
                .into_iter()
                .map(|(row, name)| {
                    let mut child = path.to_vec();
                    child.extend(unique(&mut seen, subtest_name(&name)).split('/').map(str::to_owned));
                    self.add(row, child.clone());
                    child
                })
                .collect();
            let callback = (i + 5..close).find(|&n| self.text(n) == "func");
            if let Some(callback) = callback
                && let Some(&params_end) = self.pairs.get(&(callback + 1))
                && let Some(&body_end) = self.pairs.get(&(params_end + 1))
                && let Some(child) = self.parameter(callback + 1, params_end, ty)
            {
                for p in &paths {
                    self.subtests(params_end + 2, body_end, p, &child, ty);
                }
            }
            i = close + 1;
        }
    }

    /// The `{` of the table literal that the `for … range` around token `at` (after `start`) ranges over with the
    /// loop variable `var`, and whether `var` is the key; `None` when the table is not a literal found in the file.
    fn range_table(&self, start: usize, at: usize, var: &str) -> Option<(usize, bool)> {
        for n in (start..at).rev().filter(|&n| self.text(n) == "range") {
            let Some(body) = (n + 1..at).find(|&b| self.text(b) == "{" && self.pairs.get(&b).is_some_and(|&e| e > at))
            else {
                continue;
            };
            let Some(for_at) = (start..n).rev().find(|&f| self.text(f) == "for") else { continue };
            let vars: Vec<&str> =
                (for_at + 1..n).map(|v| self.text(v)).filter(|t| !matches!(*t, "," | ":=" | "=")).collect();
            let Some(position) = vars.iter().position(|v| *v == var) else { continue };
            let table = if body == n + 2 && self.text(n + 1).starts_with(is_ident_start) {
                let name = self.text(n + 1);
                let declared = |d: &usize| {
                    self.text(*d) == name
                        && matches!(self.text(d + 1), ":=" | "=")
                        && d.checked_sub(1).is_none_or(|p| self.text(p) != ".")
                };
                let decl = (0..n).rev().find(declared).or_else(|| (n..self.tokens.len()).find(declared))?;
                self.literal_of(decl + 1)?
            } else {
                // `range []struct{…}{…} {`: the last brace group before the loop body.
                (n + 1..body)
                    .rev()
                    .find(|&b| self.text(b) == "{" && self.pairs.get(&b).is_some_and(|&e| e + 1 == body))?
            };
            return Some((table, position == 0));
        }
        None
    }

    /// The `{` of the composite literal that is the value after the assignment token `assign`.
    fn literal_of(&self, assign: usize) -> Option<usize> {
        let line = self.tokens.get(assign)?.line;
        let mut j = assign + 1;
        while j < self.tokens.len() {
            let text = self.text(j);
            match text {
                "{" => {
                    let end = *self.pairs.get(&j)?;
                    if self.text(end + 1) != "{" {
                        return Some(j);
                    }
                    j = end + 1;
                }
                "[" | "(" => j = *self.pairs.get(&j)? + 1,
                _ if self.tokens[j].line == line
                    && (text.starts_with(is_ident_start) || matches!(text, "." | "*" | "&")) =>
                {
                    j += 1
                }
                _ => return None,
            }
        }
        None
    }

    /// The entries of the composite literal whose `{` is token `open`: each one's first token and the `{`…`}` of
    /// its value.
    fn entries(&self, open: usize) -> Vec<(usize, Option<(usize, usize)>)> {
        let Some(&close) = self.pairs.get(&open) else { return Vec::new() };
        let mut out = Vec::new();
        let mut j = open + 1;
        while j < close {
            let (first, mut body) = (j, None);
            while j < close && self.text(j) != "," {
                match self.text(j) {
                    "{" | "(" | "[" => {
                        let end = self.pairs.get(&j).copied().unwrap_or(close);
                        if self.text(j) == "{" {
                            body = Some((j, end));
                        }
                        j = end + 1;
                    }
                    _ => j += 1,
                }
            }
            out.push((first, body));
            j += 1;
        }
        out
    }
}

/// The name Go gives a subtest called `name` among the siblings `seen` so far: `name#01` for the second one.
fn unique(seen: &mut std::collections::HashMap<String, usize>, name: String) -> String {
    let (mut name, mut empty) = (name.clone(), name.is_empty());
    loop {
        match seen.get(&name).copied() {
            None if !empty => {
                seen.insert(name.clone(), 1);
                return name;
            }
            next => {
                let next = next.unwrap_or(0);
                seen.insert(name.clone(), next + 1);
                name = format!("{name}#{next:02}");
                empty = false;
            }
        }
    }
}

/// Test-like function names: a prefix and then nothing, or a part that does not start lower case.
fn test_prefix(name: &str) -> Option<&'static str> {
    ["Test", "Benchmark", "Example", "Fuzz"]
        .into_iter()
        .find(|p| name.strip_prefix(p).is_some_and(|rest| rest.chars().next().is_none_or(|c| !c.is_lowercase())))
}

/// A `//go:generate` comment at the start of a line, followed by a command.
fn generate(raw: &Raw) -> Option<String> {
    let rest = raw.text.strip_prefix("//go:generate")?;
    (raw.at_line_start && rest.starts_with([' ', '\t']) && !rest.trim().is_empty())
        .then(|| raw.text.trim_end().to_owned())
}

pub fn targets(text: &str) -> Vec<Target> {
    // `go generate -run` selects a directive by its text, so a repeated one cannot run alone.
    let repeated = crate::golang::repeated_directives(text);
    let directives = scan(text)
        .iter()
        .filter_map(|r| Some(Target { row: r.line, kind: Kind::Generate, name: generate(r)?, path: Vec::new() }))
        .filter(|t| !repeated.contains(t.name.as_str()))
        .collect::<Vec<_>>();
    let tokens = tokens(text);
    let mut pairs = std::collections::HashMap::new();
    let mut stack = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        match t.text.as_str() {
            "(" | "{" | "[" => stack.push(i),
            ")" | "}" | "]" => {
                if let Some(start) = stack.pop() {
                    pairs.insert(start, i);
                }
            }
            _ => {}
        }
    }
    let mut aliases = vec!["testing".to_owned()];
    for (i, t) in tokens.iter().enumerate() {
        if t.literal.as_deref() == Some("testing")
            && let Some(prev) = i.checked_sub(1).map(|p| tokens[p].text.as_str())
            && !matches!(prev, "import" | "(")
        {
            aliases.push(prev.to_owned());
        }
    }
    let main = tokens.windows(2).any(|w| w[0].text == "package" && w[1].text == "main");
    let mut scan = Scan { tokens, pairs, aliases, out: Vec::new() };
    let mut i = 0;
    while i < scan.tokens.len() {
        if scan.text(i) != "func" || scan.text(i + 2) != "(" {
            i += 1;
            continue;
        }
        let name = scan.text(i + 1).to_owned();
        let Some(&params_end) = scan.pairs.get(&(i + 2)) else {
            i += 1;
            continue;
        };
        if scan.text(params_end + 1) != "{" {
            i += 1;
            continue;
        }
        let Some(&end) = scan.pairs.get(&(params_end + 1)) else {
            i += 1;
            continue;
        };
        let row = scan.tokens[i].line;
        // `func TestMain(m *testing.M)` runs the tests; a `TestMain(t *testing.T)` is one.
        let entry_point = name == "TestMain" && scan.parameter(i + 2, params_end, "M").is_some();
        match test_prefix(&name).filter(|_| !entry_point) {
            Some(prefix) => {
                let ty = match prefix {
                    "Benchmark" => "B",
                    "Fuzz" => "F",
                    _ => "T",
                };
                let receiver = scan.parameter(i + 2, params_end, ty);
                let example = prefix == "Example" && params_end == i + 3;
                if example || (prefix != "Example" && receiver.is_some()) {
                    scan.add(row, vec![name.clone()]);
                    if matches!(prefix, "Test" | "Benchmark") {
                        let receiver = receiver.unwrap_or_default();
                        scan.subtests(params_end + 2, end, &[name], &receiver, ty);
                    }
                }
            }
            None if main && name == "main" && params_end == i + 3 => {
                scan.out.push(Target { row, kind: Kind::Main, name: "main".into(), path: Vec::new() });
            }
            None => {}
        }
        i = end + 1;
    }
    let mut out = scan.out;
    out.extend(directives);
    out.sort_by_key(|t| t.row);
    out
}

/// What a test target runs: a benchmark, a fuzz target, or a test/example (with its subtests).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flavour {
    Test,
    Benchmark,
    Fuzz,
}

pub fn flavour(target: &Target) -> Flavour {
    match target.path.first().map(String::as_str) {
        Some(n) if n.starts_with("Benchmark") => Flavour::Benchmark,
        Some(n) if n.starts_with("Fuzz") => Flavour::Fuzz,
        _ => Flavour::Test,
    }
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The `-run` pattern of a target path, one anchored level per subtest: `^TestX$/^case$`.
pub fn pattern(path: &[String]) -> String {
    format!("^{}$", path.iter().map(|p| escape(p)).collect::<Vec<_>>().join("$/^"))
}

/// The `go test` arguments that select `target` (`go test` itself is not included).
pub fn selection(target: &Target) -> Vec<String> {
    let pattern = pattern(&target.path);
    match flavour(target) {
        Flavour::Benchmark => vec!["-run".into(), "^$".into(), "-bench".into(), pattern],
        _ => vec!["-run".into(), pattern],
    }
}

/// GoLand's "Run with Fuzzing": the seed run of a `Fuzz` function with `-fuzz` added.
pub fn with_fuzzing(target: &Target, mut config: ide_run::RunConfig) -> Option<ide_run::RunConfig> {
    if flavour(target) != Flavour::Fuzz || target.path.len() != 1 || config.args.first()? != "test" {
        return None;
    }
    let pattern = pattern(&target.path);
    config.args.extend(["-fuzz".into(), pattern]);
    config.id.push_str(":fuzz");
    config.name.push_str(" (fuzzing)");
    Some(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(text: &str) -> Vec<(u32, String)> {
        targets(text).into_iter().map(|t| (t.row, t.name)).collect()
    }

    #[test]
    fn finds_benchmarks_fuzz_examples_and_skips_helpers() {
        let text = "package calc\n\nimport \"testing\"\n\nfunc TestAdd(t *testing.T) {}\nfunc BenchmarkAdd(b *testing.B) {}\nfunc FuzzAdd(f *testing.F) {}\nfunc ExampleAdd() {}\nfunc Testhelper(t *testing.T) {}\nfunc TestMain(m *testing.M) {}\nfunc BenchmarkWrong(t *testing.T) {}\nfunc Test(t *testing.T) {}\n";
        assert_eq!(
            summary(text),
            [
                (4, "TestAdd".into()),
                (5, "BenchmarkAdd".into()),
                (6, "FuzzAdd".into()),
                (7, "ExampleAdd".into()),
                (11, "Test".into())
            ]
        );
    }

    #[test]
    fn finds_subtests_table_cases_and_map_keys() {
        let text = r#"package calc

import tt "testing"

func TestSum(t *tt.T) {
	t.Run("empty list", func(t *tt.T) {
		t.Run("nested", func(t *tt.T) {})
	})
	cases := []struct {
		name string
		in   []int
	}{
		{name: "one", in: []int{1}},
		{name: "two/three", in: []int{2, 3}},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *tt.T) {})
	}
	byKey := map[string]struct{ in int }{
		"zero": {in: 0},
	}
	for name, c := range byKey {
		_ = c
		t.Run(name, func(t *tt.T) {})
	}
	// t.Run("commented", nil)
	s := "t.Run(\"in a string\", nil) {"
	_ = s
}

func BenchmarkSum(b *tt.B) {
	b.Run("small", func(b *tt.B) {})
}
"#;
        assert_eq!(
            summary(text),
            [
                (4, "TestSum".into()),
                (5, "TestSum/empty_list".into()),
                (6, "TestSum/empty_list/nested".into()),
                (12, "TestSum/one".into()),
                (13, "TestSum/two/three".into()),
                (19, "TestSum/zero".into()),
                (30, "BenchmarkSum".into()),
                (31, "BenchmarkSum/small".into()),
            ]
        );
    }

    #[test]
    fn main_needs_package_main_and_no_parameters() {
        assert_eq!(summary("package main\n\nfunc main() {\n}\n"), [(2, "main".into())]);
        assert!(summary("package lib\n\nfunc main() {}\n").is_empty());
        assert!(summary("package main\n/* func main() {} */\n").is_empty());
    }

    #[test]
    fn selections_anchor_each_level_and_benchmarks_skip_tests() {
        let found = targets(
            "package p\nimport \"testing\"\nfunc BenchmarkX(b *testing.B) {}\nfunc TestY(t *testing.T) {\n\tt.Run(\"a.b c\", func(t *testing.T) {})\n}\nfunc FuzzZ(f *testing.F) {}\n",
        );
        assert_eq!(selection(&found[0]), ["-run", "^$", "-bench", "^BenchmarkX$"]);
        assert_eq!(selection(&found[2]), ["-run", r"^TestY$/^a\.b_c$"]);
        assert_eq!(selection(&found[3]), ["-run", "^FuzzZ$"]);
        assert_eq!(flavour(&found[3]), Flavour::Fuzz);
    }

    #[test]
    fn sibling_subtests_with_one_name_get_gos_suffixes() {
        let text = "package p\nimport \"testing\"\nfunc TestParse(t *testing.T) {\n\tt.Run(\"case\", func(t *testing.T) {})\n\tt.Run(\"case\", func(t *testing.T) {})\n\tt.Run(\"a b\", nil)\n\tt.Run(\"a_b\", nil)\n}\n";
        assert_eq!(
            summary(text),
            [
                (2, "TestParse".into()),
                (3, "TestParse/case".into()),
                (4, "TestParse/case#01".into()),
                (5, "TestParse/a_b".into()),
                (6, "TestParse/a_b#01".into()),
            ]
        );
        let mut seen = std::collections::HashMap::new();
        let names: Vec<_> = ["", "", "x", "x#01", "x"].map(|n| unique(&mut seen, n.into())).into();
        assert_eq!(names, ["#00", "#01", "x", "x#01", "x#01#01"], "as Go's testing.(*matcher).unique");
    }

    #[test]
    fn table_cases_come_from_the_ranged_table_only() {
        let text = r#"package p

import "testing"

var shared = []struct{ name string }{{name: "pkg"}}

func TestParse(t *testing.T) {
	cases := []struct{ name string }{
		{name: "valid"},
	}
	meta := struct{ name string }{name: "author"}
	_ = meta
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {})
	}
	for _, tc := range shared {
		t.Run(tc.name, nil)
	}
	for _, tc := range []struct{ name string }{{name: "inline"}} {
		t.Run(tc.name, nil)
	}
	for _, tc := range load() {
		t.Run(tc.name, nil)
	}
}
"#;
        assert_eq!(
            summary(text),
            [
                (4, "TestParse/pkg".into()),
                (6, "TestParse".into()),
                (8, "TestParse/valid".into()),
                (18, "TestParse/inline".into()),
            ]
        );
    }

    #[test]
    fn a_dynamic_subtest_name_is_not_its_first_literal() {
        let text = "package p\nimport \"testing\"\nfunc TestX(t *testing.T) {\n\tt.Run(\"prefix-\" + suffix, nil)\n}\n";
        assert_eq!(summary(text), [(2, "TestX".into())]);
    }

    #[test]
    fn test_main_with_testing_t_is_an_ordinary_test() {
        let text = "package p\nimport \"testing\"\nfunc TestMain(t *testing.T) {}\n";
        assert_eq!(summary(text), [(2, "TestMain".into())]);
        assert!(summary("package p\nimport \"testing\"\nfunc TestMain(m *testing.M) {}\n").is_empty());
    }

    #[test]
    fn a_repeated_generate_directive_gets_no_run_icon() {
        let text = "package p\n//go:generate go run ./cmd/gen\n//go:generate go run ./cmd/gen\n//go:generate once\n";
        assert_eq!(summary(text), [(3, "//go:generate once".into())]);
    }

    #[test]
    fn string_values_decode_escapes() {
        assert_eq!(string_value(r#""a\tb\x41é\101""#), "a\tbAéA");
        assert_eq!(string_value("`raw\\n`"), "raw\\n");
    }

    #[test]
    fn unterminated_literals_end_at_a_char_boundary() {
        assert_eq!(string_value("\"café"), "café");
        assert_eq!(string_value("`日本"), "日本");
        assert_eq!(string_value("\""), "");
    }
}
