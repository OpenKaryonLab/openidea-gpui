//! The names a Go table test gives its subtests (upstream `features/run/goTableCases.ts`): rows with or without field
//! names, and names put together with `+` or `fmt.Sprintf`. A name that isn't known without running the test is left
//! out.

use crate::gotargets::{Token, is_ident_start};
use std::collections::{HashMap, HashSet};

/// Tokens of a Go file and the bracket pairs in them, from the opening one to the closing one and back.
pub(crate) struct Source<'a> {
    pub tokens: &'a [Token],
    pub pairs: &'a HashMap<usize, usize>,
    pub opens: &'a HashMap<usize, usize>,
}

/// Tokens from the first index up to the second.
type Range = (usize, usize);

#[derive(Clone)]
struct Field {
    name: String,
    ty: String,
}

/// A piece of a subtest name: fixed text, or a loop variable (or its field) and the verb that prints it.
enum Part {
    Text(String),
    Variable { name: String, field: Option<String>, verb: Option<char> },
}

/// A subtest named by a table.
#[derive(Clone, Debug)]
pub(crate) struct Case {
    /// The line its first part is on.
    pub line: u32,
    /// The token its row starts at.
    pub row: usize,
    pub name: String,
    /// The rows run in order and none is skipped, so a repeated name has a known number.
    pub ordered: bool,
}

fn is_name(text: &str) -> bool {
    text.starts_with(is_ident_start)
}

fn is_integer_type(ty: &str) -> bool {
    matches!(ty, "byte" | "rune" | "uintptr")
        || ty
            .strip_prefix('u')
            .unwrap_or(ty)
            .strip_prefix("int")
            .is_some_and(|n| matches!(n, "" | "8" | "16" | "32" | "64"))
}

/// A decimal integer as `%d` prints it: `1_000` is `1000`.
fn integer(text: &str) -> Option<String> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let decimal = digits.starts_with(|c: char| ('1'..='9').contains(&c))
        && digits.chars().all(|c| c.is_ascii_digit() || c == '_');
    (text == "0" || decimal).then(|| text.replace('_', ""))
}

impl Source<'_> {
    pub fn text(&self, i: usize) -> &str {
        self.tokens.get(i).map_or("", |t| t.text.as_str())
    }

    fn line(&self, i: usize) -> u32 {
        self.tokens.get(i).map_or(0, |t| t.line)
    }

    fn close(&self, i: usize) -> Option<usize> {
        self.pairs.get(&i).copied()
    }

    fn joined(&self, (start, end): Range) -> String {
        let end = end.min(self.tokens.len());
        self.tokens.get(start..end).unwrap_or_default().iter().map(|t| t.text.as_str()).collect()
    }

    /// The `{` of the body of the `for` at `at`.
    fn loop_body(&self, at: usize) -> usize {
        let mut brace = (at + 1..self.tokens.len()).find(|&i| self.text(i) == "{").unwrap_or(self.tokens.len());
        // `range []T{…} {`: the literal's braces come before the body's. A `{` on a later line is a new block.
        while let Some(end) = self.close(brace) {
            if self.text(end + 1) != "{" || self.line(end + 1) != self.line(end) {
                break;
            }
            brace = end + 1;
        }
        brace
    }

    /// The parts of `range` between `separator`s that aren't inside brackets; a trailing separator adds none.
    pub fn split(&self, (start, end): Range, separator: &str) -> Vec<Range> {
        let mut out = Vec::new();
        let (mut from, mut i) = (start, start);
        while i < end {
            if self.text(i) == separator {
                out.push((from, i));
                from = i + 1;
            } else {
                i = self.close(i).unwrap_or(i);
            }
            i += 1;
        }
        if from < end {
            out.push((from, end));
        }
        out
    }

    /// The value of a string constant: one literal, or several joined with `+`.
    pub fn string_constant(&self, range: Range) -> Option<String> {
        let parts = self.split(range, "+");
        let value = |&(start, end): &Range| (end == start + 1).then(|| self.tokens[start].literal.clone()).flatten();
        if parts.is_empty() { None } else { parts.iter().map(value).collect() }
    }

    /// `tt` or `tt.name`.
    fn variable(&self, (start, end): Range) -> Option<(String, Option<String>)> {
        let name = self.text(start);
        if !is_name(name) {
            return None;
        }
        if end == start + 1 {
            return Some((name.to_owned(), None));
        }
        let field = self.text(start + 2);
        (end == start + 3 && self.text(start + 1) == "." && is_name(field))
            .then(|| (name.to_owned(), Some(field.to_owned())))
    }

    /// The parts of a subtest name, when it is made of literals and loop variables only.
    fn name_parts(&self, range: Range) -> Option<Vec<Part>> {
        let mut out = Vec::new();
        for (start, end) in self.split(range, "+") {
            if start >= end {
                return None;
            }
            if self.joined((start, start + 4)) == "fmt.Sprintf(" && self.close(start + 3) == Some(end - 1) {
                let args = self.split((start + 4, end - 1), ",");
                let mut args = args.into_iter();
                let format = self.string_constant(args.next()?)?;
                let mut chars = format.chars();
                let mut text = String::new();
                while let Some(c) = chars.next() {
                    if c != '%' {
                        text.push(c);
                        continue;
                    }
                    match chars.next()? {
                        '%' => text.push('%'),
                        verb @ ('s' | 'd' | 'v') => {
                            out.push(Part::Text(std::mem::take(&mut text)));
                            let (name, field) = self.variable(args.next()?)?;
                            out.push(Part::Variable { name, field, verb: Some(verb) });
                        }
                        _ => return None,
                    }
                }
                out.push(Part::Text(text));
                if args.next().is_some() {
                    return None;
                }
            } else if let Some(text) = self.tokens[start].literal.as_ref().filter(|_| end == start + 1) {
                out.push(Part::Text(text.clone()));
            } else {
                let (name, field) = self.variable((start, end))?;
                out.push(Part::Variable { name, field, verb: None });
            }
        }
        Some(out)
    }

    /// Whether the variable (or the field of it) that starts at `i` gets another value there: `v = `, `v++`,
    /// `v, err := `.
    fn assigned(&self, i: usize, field: Option<&str>) -> bool {
        if i > 0 && self.text(i - 1) == "." {
            return false;
        }
        let mut at = i + 1;
        if self.text(at) == "." {
            if Some(self.text(at + 1)) != field {
                return false;
            }
            at += 2;
        }
        // `v := v` keeps the value.
        if self.text(at) == ":="
            && self.text(at + 1) == self.text(i)
            && self.tokens.get(at + 2).is_none_or(|t| t.line != self.line(i) || t.text == ";")
        {
            return false;
        }
        while self.text(at) == "," {
            at += 2;
            while self.text(at) == "." {
                at += 2;
            }
        }
        let operator = self.joined((at, at + 3));
        if operator.starts_with('=') {
            return !operator.starts_with("==");
        }
        [":=", "++", "--", "<<=", ">>=", "&^=", "-=", "+=", "*=", "/=", "%=", "|=", "&=", "^="]
            .iter()
            .any(|o| operator.starts_with(o))
    }

    /// The fields of the struct whose `{` is at `open`, in order. An embedded one counts, with no usable type.
    fn struct_fields(&self, open: usize) -> Vec<Field> {
        let close = self.close(open).unwrap_or(open);
        let mut out = Vec::new();
        let mut i = open + 1;
        while i < close {
            if self.text(i) == ";" {
                i += 1;
                continue;
            }
            let mut names = vec![self.text(i).to_owned()];
            let mut at = i + 1;
            while self.text(at) == "," {
                names.push(self.text(at + 1).to_owned());
                at += 2;
            }
            let mut ty = String::new();
            // The declaration ends with the line, unless a bracket is open.
            let mut line = self.line(at - 1);
            while at < close && self.line(at) == line && self.text(at) != ";" {
                let last = self.close(at).unwrap_or(at);
                if self.tokens[at].literal.is_none() {
                    ty.push_str(&self.joined((at, last + 1)));
                }
                line = self.line(last);
                at = last + 1;
            }
            out.extend(names.into_iter().map(|name| Field { name, ty: ty.clone() }));
            i = at;
        }
        out
    }

    /// Visits the tokens before `from` down to `to` that are in scope at `from`: not the ones in closed brackets.
    fn find_back<T>(&self, from: usize, to: usize, mut visit: impl FnMut(usize) -> Option<T>) -> Option<T> {
        let mut i = from;
        while i > to {
            i -= 1;
            i = self.opens.get(&i).copied().unwrap_or(i);
            let found = visit(i);
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// The fields of the struct type `name` as seen from `at`, inside the function that starts at `scope`.
    fn named_fields(&self, name: &str, at: usize, scope: usize) -> Option<Vec<Field>> {
        // The type declared as `name` by the `type` at `i`, alone or in a group.
        let declared = |i: usize| {
            if self.text(i) != "type" {
                return None;
            }
            if self.text(i + 1) != "(" {
                return (self.text(i + 1) == name).then_some(i + 2);
            }
            let end = self.close(i + 1).unwrap_or(0);
            let mut n = i + 2;
            while n < end {
                // A name comes first on its line; anything else there is part of a type.
                if self.text(n) == name && (self.line(n) > self.line(n - 1) || n == i + 2) {
                    return Some(n + 1);
                }
                n = self.close(n).unwrap_or(n) + 1;
            }
            None
        };
        let ty = self.find_back(at, scope, declared).or_else(|| {
            let mut i = 0;
            while i < self.tokens.len() {
                let found = declared(i);
                if found.is_some() {
                    return found;
                }
                i = self.close(i).unwrap_or(i) + 1;
            }
            None
        })?;
        (self.text(ty) == "struct" && self.text(ty + 1) == "{").then(|| self.struct_fields(ty + 1))
    }

    /// Whether the code at `to` always runs, once, when the block with `from` in it does.
    pub fn runs_once(&self, from: usize, to: usize) -> bool {
        (from..to).all(|i| match self.text(i) {
            "continue" | "break" => false,
            "{" => self.close(i).unwrap_or(to) < to,
            _ => true,
        })
    }

    /// Whether nothing but `append`, `len` and loops use the table `variable` between `from` and `to`.
    fn unchanged(&self, variable: &str, from: usize, to: usize) -> bool {
        (from..to).filter(|&i| self.text(i) == variable && self.text(i - 1) != ".").all(|i| {
            let (before, after) = (self.text(i - 1), self.text(i + 1));
            let callee = if before == "(" { self.text(i - 2) } else { before };
            matches!((callee, after), ("append", ",") | ("len", ")") | ("range", "{"))
                || (after == "=" && self.text(i + 2) == "append" && self.text(i + 4) == variable)
        })
    }

    /// The token the table `variable` of the loop at `at` is written at; `None` when it isn't known.
    fn table_of(&self, variable: &str, at: usize, scope: usize) -> Option<usize> {
        self.find_back(at, scope, |i| {
            // A parameter of the function around the loop.
            let end = self.close(i).unwrap_or(i);
            let function = |back: usize| i.checked_sub(back).is_some_and(|f| self.text(f) == "func");
            if self.text(i) == "(" && (function(1) || function(2)) {
                let block = (end..at).find(|&b| self.text(b) == "{").unwrap_or(at);
                let named = self.split((i + 1, end), ",").iter().any(|p| self.text(p.0) == variable);
                return (self.close(block).unwrap_or(0) > at && named).then_some(None);
            }
            let declared = i > 0 && self.text(i - 1) == "var";
            if self.text(i) != variable || (!declared && !self.assigned(i, None)) {
                return None;
            }
            // `tests = append(tests, …)` keeps the rows there are.
            if self.joined((i + 1, i + 5)) == format!("=append({variable}") {
                return None;
            }
            let literal = matches!(self.text(i + 1), "=" | ":=") && (i == 0 || self.text(i - 1) != ",");
            Some(literal.then_some(i + 2))
        })
        .flatten()
    }

    /// The names a table test gives its subtests. `name` is the first argument of `t.Run`, or the start of it, `start`
    /// the function or callback that call is in and `scope` the top-level function. `None` when the table isn't known.
    pub fn table_cases(&self, name: Range, start: usize, scope: usize) -> Option<Vec<Case>> {
        let parts = self.name_parts(name)?;
        let used: HashSet<&str> = parts
            .iter()
            .filter_map(|p| if let Part::Variable { name, .. } = p { Some(name.as_str()) } else { None })
            .collect();
        if used.is_empty() {
            return None;
        }
        // `for key, item := range table {`, the innermost loop that declares one of the variables.
        let at = (start..name.0).rev().find(|&l| {
            self.text(l) == "for"
                && self.close(self.loop_body(l)).unwrap_or(0) >= name.0
                && (used.contains(self.text(l + 1)) || (self.text(l + 2) == "," && used.contains(self.text(l + 3))))
        })?;
        let key = self.text(at + 1);
        let item = (self.text(at + 2) == ",").then(|| self.text(at + 3));
        if used.iter().any(|v| *v != key && Some(*v) != item) {
            return None;
        }
        let range = at + if item.is_some() { 4 } else { 2 };
        if self.text(range) != ":=" || self.text(range + 1) != "range" {
            return None;
        }
        let body = self.loop_body(at);
        let changed = parts.iter().any(|part| match part {
            Part::Variable { name: v, field, .. } => {
                (body..name.0).any(|i| self.text(i) == v && self.assigned(i, field.as_deref()))
            }
            Part::Text(_) => false,
        });
        if changed {
            return None;
        }
        // The table: a literal in the loop itself, or the variable that holds one.
        let variable = (body == range + 3).then(|| self.text(range + 2));
        let table = match variable {
            Some(v) => self.table_of(v, at, scope)?,
            None => range + 2,
        };
        let is_map = self.text(table) == "map";
        let bracket = if is_map { table + 1 } else { table };
        let bracket_end = self.close(bracket).filter(|_| self.text(bracket) == "[")?;
        let element = bracket_end + if self.text(bracket_end + 1) == "*" { 2 } else { 1 };
        let anonymous = self.text(element) == "struct";
        let mut open = if anonymous { self.close(element + 1)? + 1 } else { element };
        while !anonymous && (is_name(self.text(open)) || self.text(open) == ".") {
            open += 1;
        }
        let open_end = self.close(open).filter(|_| self.text(open) == "{")?;
        if variable.is_some_and(|v| !self.unchanged(v, open_end, at)) {
            return None;
        }
        let ty = self.joined((element, open));
        let fields =
            if anonymous { Some(self.struct_fields(element + 1)) } else { self.named_fields(&ty, open, scope) };
        let key_type = self.joined((bracket + 1, bracket_end));
        // What `verb` prints for a value; without one, the value is a string.
        let print = |value: Range, value_type: Option<&str>, verb: Option<char>| match verb {
            None => self.string_constant(value),
            Some(verb) if value_type == Some("string") && verb != 'd' => self.string_constant(value),
            Some(verb) if verb != 's' && value_type.is_some_and(is_integer_type) => integer(&self.joined(value)),
            _ => None,
        };
        let ordered = self.runs_once(start, at) && self.runs_once(body + 1, name.0);
        let rows = self.split((open + 1, open_end), ",");
        let numbered = rows.iter().all(|row| self.split(*row, ":").len() == 1);
        let case = |(index, row): (usize, &Range)| -> Option<Case> {
            let halves = self.split(*row, ":");
            let first = *halves.first()?;
            let second = halves.get(1).copied();
            let from = second.unwrap_or(first).0;
            let brace = if self.text(from) == "&" { from + 1 } else { from };
            let values = if self.text(brace) == "{" { brace } else { brace + (open - element) };
            if self.text(values) != "{"
                || self.close(values) != Some(row.1 - 1)
                || (values > brace && self.joined((brace, values)) != ty)
            {
                return None;
            }
            let cells = self.split((values + 1, row.1 - 1), ",");
            let keyed = cells.first().is_none_or(|c| self.text(c.0 + 1) == ":");
            if !keyed && Some(cells.len()) != fields.as_ref().map(Vec::len) {
                return None;
            }
            let mut given: HashMap<&str, (Range, u32)> = HashMap::new();
            for (i, &(cell, end)) in cells.iter().enumerate() {
                if keyed {
                    given.insert(self.text(cell), (((cell + 2).min(end), end), self.line(cell)));
                } else if let Some(field) = fields.as_ref().and_then(|f| f.get(i)) {
                    given.insert(&field.name, ((cell, end), self.line(cell)));
                }
            }
            let (mut line, mut text) = (None, String::new());
            for part in &parts {
                let (v, field, verb) = match part {
                    Part::Text(piece) => {
                        text.push_str(piece);
                        continue;
                    }
                    Part::Variable { name, field, verb } => (name.as_str(), field.as_deref(), *verb),
                };
                let piece = match field {
                    None if v == key => {
                        line.get_or_insert(self.line(row.0));
                        if is_map {
                            second.and_then(|_| print(first, Some(&key_type), verb))
                        } else {
                            (numbered && verb.is_some_and(|v| v != 's')).then(|| index.to_string())
                        }
                    }
                    Some(field) if Some(v) == item => {
                        let field_type =
                            fields.as_ref().and_then(|f| f.iter().find(|f| f.name == field)).map(|f| f.ty.as_str());
                        match (given.get(field), field_type) {
                            (Some((value, at)), _) => {
                                line.get_or_insert(*at);
                                print(*value, field_type, verb)
                            }
                            // A field left out has its zero value.
                            (None, Some(_)) if verb.is_none() => Some(String::new()),
                            (None, Some("string")) if verb != Some('d') => Some(String::new()),
                            (None, Some(ty)) if is_integer_type(ty) && verb != Some('s') => Some("0".into()),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                text.push_str(&piece?);
            }
            let line = line.unwrap_or(self.line(row.0));
            (!text.is_empty()).then_some(Case { line, row: row.0, name: text, ordered })
        };
        let mut cases: Vec<Case> = rows.iter().enumerate().filter_map(case).collect();
        if is_map {
            // Go numbers a repeated name, and the order of a map isn't known.
            let mut count: HashMap<String, usize> = HashMap::new();
            cases.iter().for_each(|c| *count.entry(c.name.clone()).or_default() += 1);
            cases.retain(|c| count[&c.name] == 1);
        }
        Some(cases)
    }
}

#[cfg(test)]
mod tests {
    use crate::gotargets::targets;

    /// The subtests of a one-test file with these declarations and this body: `(line in the body, name)`.
    fn cases(body: &[&str], declarations: &[&str]) -> Vec<(i64, String)> {
        let mut head = vec!["package p", "import (\"fmt\"; \"testing\")"];
        head.extend(declarations);
        head.push("func TestX(t *testing.T) {");
        let head = head.join("\n");
        let first = head.lines().count() as i64;
        targets(&format!("{head}\n{}\n}}", body.join("\n")))
            .into_iter()
            .filter(|t| t.path.len() > 1)
            .map(|t| (i64::from(t.row) - first, t.path[1..].join("/")))
            .collect()
    }

    /// `lines`, then a loop over `tests` that runs a subtest called `name`.
    fn looped(lines: &[&str], name: &str, vars: &str, declarations: &[&str]) -> Vec<(i64, String)> {
        let head = format!("for {vars} := range tests {{");
        let run = format!("t.Run({name}, func(t *testing.T) {{}})");
        let mut body = lines.to_vec();
        body.extend([head.as_str(), run.as_str(), "}"]);
        cases(&body, declarations)
    }

    fn want(rows: &[(i64, &str)]) -> Vec<(i64, String)> {
        rows.iter().map(|(l, n)| (*l, n.to_string())).collect()
    }

    fn names(found: Vec<(i64, String)>) -> Vec<String> {
        found.into_iter().map(|f| f.1).collect()
    }

    #[test]
    fn cases_that_list_their_values_without_field_names() {
        let rows = "{\n{\"one\", 1},\n{\n2,\n\"never\",\n},\n{`two words`, f(1, \"x\")},\n}";
        for (ty, declarations) in [
            ("[]struct{ name string; want int }", &[][..]),
            ("[...]struct{ name string; want int }", &[]),
            ("[]*tc", &["type tc struct {\nname string // the name\nwant int `json:\"want\"`\n}"]),
            ("[]tc", &["type (\nid int\ntc struct {\nname string\nwant int\n}\n)"]),
        ] {
            let table = format!("tests := {ty}{rows}");
            let found = looped(&[&table], "tt.name", "_, tt", declarations);
            assert_eq!(found, want(&[(1, "one"), (6, "two_words")]), "{ty}");
        }
        let ty = "type tc struct {\nBase\n*Other\nin, out string\ncheck func(\na int,\n) error\nname string\n}";
        let row = r#"tests := []tc{{Base{"no"}, nil, "in", "out", func(a int) error { return nil }, "yes"}}"#;
        assert_eq!(looped(&[row], "tt.name", "_, tt", &[ty]), want(&[(0, "yes")]));
        assert_eq!(looped(&[row], "tt.out", "_, tt", &[ty]), want(&[(0, "out")]));
    }

    #[test]
    fn the_type_and_the_table_are_those_in_scope() {
        let outer = ["type tc struct { want, name string }"];
        let row = "tests := []tc{{\"a\", \"b\"}}";
        assert_eq!(looped(&[row], "tt.name", "_, tt", &outer), want(&[(0, "b")]));
        let inner = "type tc struct { name, want string }";
        assert_eq!(looped(&[inner, row], "tt.name", "_, tt", &outer), want(&[(1, "a")]));
        assert_eq!(looped(&["{", inner, "}", row], "tt.name", "_, tt", &outer), want(&[(3, "b")]));
        assert_eq!(looped(&[row], "tt.name", "_, tt", &[]), []);
        let first = "tests := []struct{ s string }{{\"a\"}}";
        let named = |line: &str| names(looped(&[first, line], "\"x\" + tt.s", "_, tt", &[]));
        assert_eq!(named("tests = append(tests, tc{\"b\"})"), ["xa"]);
        assert_eq!(named("tests = []struct{ s string }{{\"b\"}}"), ["xb"]);
        assert_eq!(named("if len(tests) == 0 { t.Skip() }"), ["xa"]);
        for line in [
            "tests = load()",
            "tests, err := load()",
            "var tests []tc",
            "tests[0].s = \"z\"",
            "sort.Slice(tests, less)",
        ] {
            assert_eq!(named(line), [] as [&str; 0], "{line}");
        }
    }

    #[test]
    fn names_joined_with_plus_and_formatted_with_sprintf() {
        let table =
            "tests := []struct{ a, b string }{\n{\"x\", \"y z\"},\n{b: \"only b\"},\n{a: \"p\" + \"q\", b: v},\n}";
        let found = looped(&[table], "tt.a + \"/\" + tt.b", "_, tt", &[]);
        assert_eq!(found, want(&[(1, "x/y_z"), (2, "/only_b"), (3, "pq")]));
        assert_eq!(cases(&["t.Run(\"a\" + \"b\", nil)"], &[]), want(&[(0, "ab")]));
        let table = "tests := []struct{ s string; n int; d time.Duration }{\n{\"x\", 1_000, 5},\n{s: \"y\"},\n{\"z\", -3, 1},\n}";
        let named = |name: &str, vars: &str| names(looped(&[table], name, vars, &[]));
        assert_eq!(named(r#"fmt.Sprintf("%s in %d", tt.s, tt.n)"#, "_, tt"), ["x_in_1000", "y_in_0", "z_in_-3"]);
        assert_eq!(named(r#"fmt.Sprintf("%d%%: %v", i, tt.s)"#, "i, tt"), ["0%:_x", "1%:_y", "2%:_z"]);
        for name in [
            r#"fmt.Sprintf("%v", tt.d)"#,
            r#"fmt.Sprintf("%d", tt.s)"#,
            r#"fmt.Sprintf("%q", tt.s)"#,
            r#"fmt.Sprintf("%s %s", tt.s)"#,
            r#"fmt.Sprintf("%s", tt.s, tt.n)"#,
            r#"fmt.Sprintf("%d", tt.n+1)"#,
            "tt.s + suffix",
            "strings.ToUpper(tt.s)",
        ] {
            assert_eq!(named(name, "_, tt"), [] as [&str; 0], "{name}");
        }
    }

    #[test]
    fn the_group_before_a_slash_runs_when_the_rest_is_not_known() {
        let table = r#"tests := []struct{ name, b string }{{"a", "b"}, {v, "c"}}"#;
        assert_eq!(looped(&[table], "tt.name + \"/\" + mode.name", "_, tt", &[]), want(&[(0, "a")]));
        assert_eq!(looped(&[table], "tt.name + \"/\" + tt.b + \"/\" + mode", "_, tt", &[]), want(&[(0, "a/b")]));
        assert_eq!(looped(&[table], "tt.name + \"-\" + mode.name", "_, tt", &[]), []);
        assert_eq!(cases(&["t.Run(\"v1\" + \"/\" + mode, nil)"], &[]), want(&[(0, "v1")]));
    }

    #[test]
    fn a_map_key_a_changed_variable_and_a_repeated_name() {
        let map = "tests := map[string]struct{ n int }{\n\"a b\": {1},\nk: {2},\n}";
        assert_eq!(looped(&[map], "\"on \" + name", "name, tt", &[]), want(&[(1, "on_a_b")]));
        let run = |line: &str| {
            let table = r#"tests := map[string]struct{ a string; n int }{"K": {"a", 1}}"#;
            let name = r#"t.Run(k + fmt.Sprintf("%d", tt.n), nil)"#;
            names(cases(&[table, "for k, tt := range tests {", line, name, "}"], &[]))
        };
        for line in ["k = lower(k)", "tt, err := load(tt)", "tt.n++", "tt.n &^= 1", "err, tt.n = f()"] {
            assert_eq!(run(line), [] as [&str; 0], "{line}");
        }
        for line in ["tt := tt; k := k", "tt.a = k", "if tt.n <= 1 || tt.n != 3 { f() }", "u.tt = 1"] {
            assert_eq!(run(line), ["K1"], "{line}");
        }
        let rows = "tests := []struct{ s string; n int }{\n{\"a b\", 1},\n{\"c\", 2},\n{\"a_b\", 3},\n}";
        assert_eq!(looped(&[rows], "tt.s", "_, tt", &[]), want(&[(1, "a_b"), (2, "c"), (3, "a_b#01")]));
        // Skipped rows don't count, so the number isn't known.
        let skipping = ["for _, tt := range tests {", "if tt.n == 1 { continue }", "t.Run(tt.s, nil)", "}"];
        let body: Vec<&str> = std::iter::once(rows).chain(skipping).collect();
        assert_eq!(names(cases(&body, &[])), ["a_b", "c", "a_b"]);
    }

    #[test]
    fn a_row_that_names_several_subtests_has_one_target() {
        let table = "tests := []struct{ s string }{\n{\"a\"},\n}";
        let runs = |a: &str, b: &str| {
            let (a, b) = (format!("t.Run({a}, nil)"), format!("t.Run({b}, nil)"));
            cases(&[table, "for _, tt := range tests {", &a, &b, "}"], &[])
        };
        assert_eq!(runs("tt.s + \"/encode\"", "tt.s + \"/decode\""), want(&[(1, "a")]));
        assert_eq!(runs("tt.s", "tt.s + \" reversed\""), want(&[(1, "a")]));
    }

    #[test]
    fn a_file_being_typed_is_tolerated() {
        let text = "package p\nimport (\"fmt\"; \"testing\")\ntype (\ntc struct { a, b string; n int }\n)\nfunc TestX(t *testing.T) {\ntests := map[string]tc{\"k\": {\"a\", \"b\", 1}, \"l\": {a: \"c\"}}\nfor k, tt := range tests {\nt.Run(k + fmt.Sprintf(\"%s-%d\", tt.a, tt.n), func(t *testing.T) {})\n}\n}";
        assert_eq!(targets(text).len(), 3);
        for i in 0..text.len() {
            targets(&text[..i]);
            targets(&format!("{}{}", &text[..i], &text[i + 1..]));
            for typed in [",", "{", "}", "\"", "for ", "+", ":"] {
                targets(&format!("{}{typed}{}", &text[..i], &text[i..]));
            }
        }
    }
}
