//! Go run targets (web: `features/run/goTargets.ts`): `Test`, `Benchmark`, `Fuzz` and `Example` functions,
//! `t.Run` subtests with literal names and table-driven cases, and `main`. Comments and literal contents
//! are tokens of their own, so braces and words inside them never count.

use crate::gotablecases::{Case, Source};
use crate::targets::{Kind, Target};

pub(crate) struct Token {
    pub text: String,
    pub line: u32,
    pub literal: Option<String>,
}

pub(crate) fn is_ident_start(c: char) -> bool {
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
    /// The other way round: from the closing bracket to the opening one.
    opens: std::collections::HashMap<usize, usize>,
    aliases: Vec<String>,
    /// The names testify's suite package is imported under.
    suite_packages: Vec<String>,
    suites: Vec<Suite>,
    /// The `func` of the top-level function being read.
    scope: usize,
    /// The path of the target of each table row, by the row's first token and the target's line.
    rows: std::collections::HashMap<usize, (u32, Vec<String>)>,
    out: Vec<Target>,
}

/// A testify suite type with the test paths that run it, in run order: `suite.Run(t, new(S))` in `TestS`.
struct Suite {
    name: String,
    paths: Vec<Vec<String>>,
    /// That is the only run, so a method is one test.
    once: bool,
}

/// What the code between two tokens calls `Run` on: the test's parameter, or a testify suite.
#[derive(Clone, Copy)]
struct Runner<'a> {
    receiver: &'a str,
    ty: &'a str,
    /// The callback of a suite's `Run` has no parameter.
    in_suite: bool,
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

    /// The type in `new(S)`, `&S{…}` or `S{…}` at `i`, or the name of a variable there.
    fn operand(&self, i: usize) -> &str {
        match self.text(i) {
            "&" => self.text(i + 1),
            "new" if self.text(i + 1) == "(" => self.text(i + 2),
            name => name,
        }
    }

    /// The type of the suite passed at `i`, looking a variable up in the function being scanned.
    fn suite_type(&self, i: usize) -> String {
        let name = self.operand(i);
        for n in (self.scope + 1..i).rev().filter(|&n| self.text(n) == name) {
            if self.text(n + 1) == ":=" {
                // `a, b := …`: which value is the variable's is not looked for.
                return if self.text(n - 1) == "," { "" } else { self.operand(n + 2) }.to_owned();
            }
            if self.text(n - 1) == "var" {
                return self.operand(if self.text(n + 1) == "=" { n + 2 } else { n + 1 }).to_owned();
            }
        }
        name.to_owned()
    }

    /// Whether a `for` between `start` and `i` has `i` in its body.
    fn in_loop(&self, start: usize, i: usize) -> bool {
        (start..i).filter(|&n| self.text(n) == "for").any(|n| {
            let Some(mut brace) = (n + 1..i).find(|&b| self.text(b) == "{") else { return false };
            // `range []T{…} {`: the literal's braces come before the body's.
            while let Some(&end) = self.pairs.get(&brace)
                && self.text(end + 1) == "{"
            {
                brace = end + 1;
            }
            brace < i && self.pairs.get(&brace).is_some_and(|&end| end > i)
        })
    }

    /// Records a `suite.Run(` at `i` inside a test; without a `path`, the subtest it runs in has no known name.
    fn suite_run(&mut self, i: usize, start: usize, path: Option<&[String]>) {
        if !self.suite_packages.iter().any(|p| p == self.text(i))
            || self.text(i + 1) != "."
            || self.text(i + 2) != "Run"
            || self.text(i + 5) != ","
        {
            return;
        }
        let name = self.suite_type(i + 6);
        let once = path.is_some() && !self.in_loop(start, i);
        let paths = path.map(<[String]>::to_vec);
        match self.suites.iter_mut().find(|s| s.name == name) {
            Some(suite) => {
                suite.paths.extend(paths);
                suite.once = false;
            }
            None => self.suites.push(Suite { name, paths: paths.into_iter().collect(), once }),
        }
    }

    /// Adds the `Test` methods of the testify suites, which are subtests of the function that runs the suite.
    fn suite_methods(&mut self) {
        // Go adds `#01` to a name an earlier suite of the same function took.
        let mut taken: std::collections::HashSet<Vec<String>> = self.out.iter().map(|t| t.path.clone()).collect();
        for Suite { name: suite, paths, once } in std::mem::take(&mut self.suites) {
            for i in 0..self.tokens.len() {
                if self.text(i) != "func" || self.text(i + 1) != "(" {
                    continue;
                }
                let Some(&close) = self.pairs.get(&(i + 1)) else { continue };
                let name = self.text(close + 1).to_owned();
                if !name.starts_with("Test") || [2, 3, 4].map(|n| self.text(close + n)) != ["(", ")", "{"] {
                    continue;
                }
                // `(s *S[T])`: the type is the last word before its parameters.
                let words: Vec<&str> = (i + 2..close).map(|n| self.text(n)).take_while(|t| *t != "[").collect();
                let Some(&end) = self.pairs.get(&(close + 4)) else { continue };
                if words.last() != Some(&suite.as_str()) {
                    continue;
                }
                let receiver = if words[0] == "*" || words[0] == suite { "" } else { words[0] }.to_owned();
                let method = |runner: &[String]| [runner, std::slice::from_ref(&name)].concat();
                let path = method(paths.first().map_or(&[], Vec::as_slice));
                let free = !taken.contains(&path);
                taken.extend(paths.iter().map(|runner| method(runner)));
                // A suite run several times has several tests per method, which one target can't stand for.
                if !once || !free {
                    continue;
                }
                self.add(self.tokens[i].line, path.clone());
                self.scope = i;
                self.subtests(close + 5, end, &path, Runner { receiver: &receiver, ty: "T", in_suite: true });
            }
        }
    }

    fn source(&self) -> Source<'_> {
        Source { tokens: &self.tokens, pairs: &self.pairs, opens: &self.opens }
    }

    /// Adds the target of a table's row, below a parent of `depth` names. A row that names several subtests has their
    /// group, or else the first.
    fn add_row(&mut self, case: &Case, depth: usize, path: Vec<String>) {
        let Some((line, earlier)) = self.rows.get(&case.row).cloned() else {
            self.rows.insert(case.row, (case.line, path.clone()));
            return self.add(case.line, path);
        };
        let shared = path.iter().zip(&earlier).take_while(|(a, b)| a == b).count();
        if shared > depth && shared < earlier.len() {
            let group = path[..shared].to_vec();
            if let Some(target) = self.out.iter_mut().find(|t| t.row == line && t.path == earlier) {
                (target.name, target.path) = (group.join("/"), group.clone());
            }
            self.rows.insert(case.row, (line, group));
        }
    }

    /// The subtests that a table names with the tokens of `name`, in the function whose body starts at `start`.
    fn cases(&self, name: (usize, usize), start: usize) -> Vec<Case> {
        let source = self.source();
        let mut cases = source.table_cases(name, start, self.scope).unwrap_or_default();
        // Literal names of a table that couldn't be read whole: a field of that name, or the keys.
        let field = (self.text(name.0 + 1) == "." && name.1 == name.0 + 3).then(|| self.text(name.0 + 2).to_owned());
        if !cases.is_empty() || (field.is_none() && name.1 != name.0 + 1) {
            return cases;
        }
        let Some((table, keyed)) = self.range_table(start, name.0, self.text(name.0)) else { return cases };
        let mut found = |at: usize, row: usize, name: &String| {
            cases.push(Case { line: self.tokens[at].line, row, name: name.clone(), ordered: true })
        };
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
                            && let Some(name) = self.tokens.get(k + 2).and_then(|t| t.literal.as_ref())
                        {
                            found(k, first, name);
                        }
                        k += 1;
                    }
                }
                (None, _) if keyed && self.text(first + 1) == ":" => {
                    if let Some(name) = &self.tokens[first].literal {
                        found(first, first, name);
                    }
                }
                _ => {}
            }
        }
        cases
    }

    fn subtests(&mut self, start: usize, end: usize, path: &[String], runner: Runner) {
        let Runner { receiver, ty, in_suite } = runner;
        if receiver.is_empty() {
            return;
        }
        // Go tells siblings with the same name apart as `name#01`, `name#02`, … in the order they run.
        let mut seen = std::collections::HashMap::new();
        // Names whose number isn't known: a loop skips rows, or doesn't always run.
        let mut unnumbered = std::collections::HashSet::new();
        let mut i = start;
        while i < end {
            let known = self.text(i + 4) == receiver;
            self.suite_run(i, start, known.then_some(path));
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
            let row = self.tokens[i].line;
            let name = i + 4;
            let source = self.source();
            let name_end = source.split((name, close), ",").first().map_or(close, |r| r.1);
            let fixed = source.string_constant((name, name_end));
            let mut paths: Vec<Vec<String>> = Vec::new();
            if let Some(fixed) = fixed {
                let child = child_of(path, &unique(&mut seen, subtest_name(&fixed)));
                self.add(row, child.clone());
                paths.push(child);
            } else {
                let cases = self.cases((name, name_end), start);
                // `tt.name + "/" + other`: the group of subtests, whatever the rest of their names is.
                let source = self.source();
                let mut group = None;
                for part in source.split((name, name_end), "+").iter().skip(1).rev() {
                    let end = part.0 - 1;
                    if !self.tokens[part.0].literal.as_ref().is_some_and(|l| l.starts_with('/')) {
                        continue;
                    }
                    let fixed = source.string_constant((name, end));
                    let mut groups = self.cases((name, end), start);
                    groups.retain(|g| !cases.iter().any(|known| known.line == g.line));
                    if fixed.is_some() || !groups.is_empty() {
                        group = Some((fixed, groups));
                        break;
                    }
                }
                for case in cases {
                    let name = subtest_name(&case.name);
                    let name = if case.ordered && !unnumbered.contains(&name) {
                        unique(&mut seen, name)
                    } else {
                        unnumbered.insert(name.clone());
                        name
                    };
                    let child = child_of(path, &name);
                    self.add_row(&case, path.len(), child.clone());
                    paths.push(child);
                }
                if let Some((fixed, groups)) = group {
                    if let Some(fixed) = fixed {
                        self.add(row, child_of(path, &subtest_name(&fixed)));
                    }
                    for case in groups {
                        self.add_row(&case, path.len(), child_of(path, &subtest_name(&case.name)));
                    }
                }
            }
            let callback = (i + 5..close).find(|&n| self.text(n) == "func");
            if let Some(callback) = callback
                && let Some(&params_end) = self.pairs.get(&(callback + 1))
                && let Some(&body_end) = self.pairs.get(&(params_end + 1))
            {
                let child = if in_suite && params_end == callback + 2 {
                    Some(receiver.to_owned())
                } else {
                    self.parameter(callback + 1, params_end, ty)
                };
                if let Some(child) = child {
                    for p in &paths {
                        self.subtests(params_end + 2, body_end, p, Runner { receiver: &child, ty, in_suite });
                    }
                }
                if paths.is_empty() {
                    for n in params_end + 2..body_end {
                        self.suite_run(n, params_end + 2, None);
                    }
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

/// The path of the subtest `name` below `parent`; a `/` in the name makes levels of its own.
fn child_of(parent: &[String], name: &str) -> Vec<String> {
    parent.iter().cloned().chain(name.split('/').map(str::to_owned)).collect()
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
    let mut suite_packages = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        // The token before may also be the import above.
        let alias = i
            .checked_sub(1)
            .map(|p| tokens[p].text.as_str())
            .filter(|t| *t != "import" && t.starts_with(|c| c == '.' || is_ident_start(c)));
        match t.literal.as_deref() {
            Some("testing") => aliases.extend(alias.map(str::to_owned)),
            Some("github.com/stretchr/testify/suite") => suite_packages.push(alias.unwrap_or("suite").to_owned()),
            _ => {}
        }
    }
    let main = tokens.windows(2).any(|w| w[0].text == "package" && w[1].text == "main");
    let opens = pairs.iter().map(|(open, close)| (*close, *open)).collect();
    let mut scan = Scan {
        tokens,
        pairs,
        opens,
        aliases,
        suite_packages,
        suites: Vec::new(),
        scope: 0,
        rows: std::collections::HashMap::new(),
        out: Vec::new(),
    };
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
        scan.scope = i;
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
                        let runner = Runner { receiver: &receiver, ty, in_suite: false };
                        scan.subtests(params_end + 2, end, &[name], runner);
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
    scan.suite_methods();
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

    fn suite_names(lines: &[&str]) -> Vec<(u32, String)> {
        let text = [&["package cart"], lines].concat().join("\n");
        targets(&text).into_iter().map(|t| (t.row, t.name)).collect()
    }

    fn rows(expected: &[(u32, &str)]) -> Vec<(u32, String)> {
        expected.iter().map(|(row, name)| (*row, (*name).to_owned())).collect()
    }

    const SUITE: &str = r#"import ("testing"; "github.com/stretchr/testify/suite")"#;

    #[test]
    fn the_methods_of_a_testify_suite_run_under_the_function_that_runs_it() {
        let lines = [
            "import (",
            "\t\"testing\"",
            "\t\"github.com/stretchr/testify/suite\"",
            ")",
            "type CartSuite struct{ suite.Suite }",
            "func (s *CartSuite) SetupTest() {}",
            "func (s *CartSuite) TestAdd() {",
            "\ts.Run(\"two items\", func() {",
            "\t\ts.Run(\"same\", func() {})",
            "\t})",
            "}",
            "func (s *CartSuite) TestTable() {",
            "\tfor _, tt := range []struct{ name string }{{name: \"empty cart\"}} {",
            "\t\ts.Run(tt.name, func() {})",
            "\t}",
            "}",
            "func TestCart(t *testing.T) { suite.Run(t, new(CartSuite)) }",
        ];
        let expected = [
            (7, "TestCart/TestAdd"),
            (8, "TestCart/TestAdd/two_items"),
            (9, "TestCart/TestAdd/two_items/same"),
            (12, "TestCart/TestTable"),
            (13, "TestCart/TestTable/empty_cart"),
            (17, "TestCart"),
        ];
        assert_eq!(suite_names(&lines), rows(&expected));
    }

    #[test]
    fn a_testify_suite_is_found_however_it_is_passed_and_imported() {
        for run in [
            "suite.Run(t, &S{n: 1})",
            "s := &S{}; s.n = 2; suite.Run(t, s)",
            "s := S{n: 1}; suite.Run(t, &s)",
            "var s S; suite.Run(t, &s)",
            "var s = new(S); suite.Run(t, s)",
            "suite.Run(t, new(S[int]))",
            "for _, n := range []int{1, 2} { use(n) }; if ok { suite.Run(t, new(S)) }",
        ] {
            let test = format!("func TestS(t *testing.T) {{ {run} }}");
            let lines = [SUITE, "func (s *S) TestA() {}", &test];
            assert_eq!(suite_names(&lines), rows(&[(2, "TestS/TestA"), (3, "TestS")]), "{run}");
        }
        let run = "func TestS(t *testing.T) { suite.Run(t, new(S)) }";
        let lines = [SUITE, "func (*S) TestA() {}", "func (S) TestB() {}", "func (suite *S[T]) TestC() {}", run];
        let expected = [(2, "TestS/TestA"), (3, "TestS/TestB"), (4, "TestS/TestC"), (5, "TestS")];
        assert_eq!(suite_names(&lines), rows(&expected));
        let lines = [
            r#"import (tst "testing"; ts "github.com/stretchr/testify/suite")"#,
            "func (s *S) TestA() {}",
            r#"func TestS(t *tst.T) { s := new(S); t.Run("in memory", func(t *tst.T) { ts.Run(t, s) }) }"#,
        ];
        let expected = [(2, "TestS/in_memory/TestA"), (3, "TestS"), (3, "TestS/in_memory")];
        assert_eq!(suite_names(&lines), rows(&expected));
    }

    #[test]
    fn a_testify_method_that_is_several_tests_has_no_target() {
        let method = "func (s *S) TestA() {}";
        for body in [
            "for _, db := range dbs { suite.Run(t, &S{db: db}) }",
            "for _, n := range []int{1, 2} { suite.Run(t, &S{n: n}) }",
            "suite.Run(t, new(S)); t.Run(name(), func(t *testing.T) { suite.Run(t, new(S)) })",
            "a, b := new(S), new(B); _ = a; suite.Run(t, b)",
            "suite.Run(t, newS())",
        ] {
            let test = format!("func TestS(t *testing.T) {{ {body} }}");
            assert_eq!(suite_names(&[SUITE, method, &test]), rows(&[(3, "TestS")]), "{body}");
        }
        let get = ["func (a *A) TestGet() {}", "func (b *B) TestGet() {}"];
        let all = "func TestAll(t *testing.T) { suite.Run(t, new(A)); suite.Run(t, new(B)) }";
        let other = "func TestOther(t *testing.T) { suite.Run(t, new(A)) }";
        assert_eq!(suite_names(&[SUITE, get[0], get[1], all, other]), rows(&[(4, "TestAll"), (5, "TestOther")]));
        // The suite that runs first has the name.
        let lines = [SUITE, get[1], "func (b *B) TestPut() {}", get[0], all];
        let expected = [(3, "TestAll/TestPut"), (4, "TestAll/TestGet"), (5, "TestAll")];
        assert_eq!(suite_names(&lines), rows(&expected));
    }

    #[test]
    fn methods_that_are_not_testify_tests_have_no_target() {
        let run = "func TestS(t *testing.T) { suite.Run(t, new(S)) }";
        for method in [
            "func (o *Other) TestA() {}",
            "func (s *S) TestA(n int) {}",
            "func (s *S) TestB() error {}",
            "func (s *S) helper() {}",
            "// func (s *S) TestOld() {}",
        ] {
            assert_eq!(suite_names(&[SUITE, method, run]), rows(&[(3, "TestS")]), "{method}");
        }
        let foreign = r#"import ("testing"; "example.com/suite")"#;
        assert_eq!(suite_names(&[foreign, "func (s *S) TestA() {}", run]), rows(&[(3, "TestS")]));
        let wrapped =
            r#"func TestX(t *testing.T) { t.Run("group", with(func() { t.Run("a", func(t *testing.T) {}) })) }"#;
        assert_eq!(suite_names(&[SUITE, wrapped]), rows(&[(2, "TestX"), (2, "TestX/group")]));
    }
}
