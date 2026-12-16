//! JSON to Go Struct, the Go half: exported field names with Go's initialisms, `json` tags that mean what the key
//! says to `encoding/json` (a key a tag cannot hold is left out with a comment), pointers and `omitempty` for what
//! the sample does not always have, the type the user picks for a field the sample leaves open, the output as gofmt
//! prints it, and where in the file it goes together with the `encoding/json` import it may need.

use crate::jsontypes::{self, Choice, Field, Lang, Picks, Tree, Ty, Why, order};
use regex::Regex;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

gpui_kit::actions!(go, [JsonToGoStruct]);

const KEYWORDS: &[&str] = &[
    "break",
    "case",
    "chan",
    "const",
    "continue",
    "default",
    "defer",
    "else",
    "fallthrough",
    "for",
    "func",
    "go",
    "goto",
    "if",
    "import",
    "interface",
    "map",
    "package",
    "range",
    "return",
    "select",
    "struct",
    "switch",
    "type",
    "var",
];

/// The names the generated code uses; a type of the same name would shadow them in the file.
const RESERVED: &[&str] = &["any", "bool", "float64", "int64", "json", "string", "uint64"];

/// Go's usual initialisms (golint's list).
const INITIALISMS: &[&str] = &[
    "ACL", "API", "ASCII", "CPU", "CSS", "DNS", "EOF", "GUID", "HTML", "HTTP", "HTTPS", "ID", "IP", "JSON", "LHS",
    "QPS", "RAM", "RHS", "RPC", "SLA", "SMTP", "SQL", "SSH", "TCP", "TLS", "TTL", "UDP", "UI", "UID", "UUID", "URI",
    "URL", "UTF8", "VM", "XML", "XMPP", "XSRF", "XSS",
];

const OPEN: &[&str] = &["any", "json.RawMessage", "string", "bool", "int64", "float64"];
const OPEN_MIXED: &[&str] = &["any", "json.RawMessage"];
const OPEN_UINT: &[&str] = &["uint64", "json.Number", "float64"];
const OPEN_BIG: &[&str] = &["json.Number", "float64", "json.RawMessage"];

/// What `encoding/json` accepts of a tag name besides letters and digits.
const TAG_PUNCT: &str = "!#$%&()*+-./:;<=>?@[]^_{|}~ ";

const IMPORT: &str = "encoding/json";

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern")
}

static WORD: LazyLock<Regex> = LazyLock::new(|| re(r"[\p{L}\p{Nd}]+"));
static LETTER: LazyLock<Regex> = LazyLock::new(|| re(r"^\p{L}$"));
static DIGIT: LazyLock<Regex> = LazyLock::new(|| re(r"^\p{Nd}$"));
static UPPER: LazyLock<Regex> = LazyLock::new(|| re(r"^\p{Lu}"));
static TYPE_NAME: LazyLock<Regex> = LazyLock::new(|| re(r"^[\p{L}_][\p{L}\p{Nd}_]*$"));
static JSON_IMPORT: LazyLock<Regex> = LazyLock::new(|| re(r#"^\s*(?:import\s+)?(?:json\s+)?"encoding/json""#));
static IMPORT_PATH: LazyLock<Regex> = LazyLock::new(|| re(r#""([^"]*)""#));
static IMPORT_NAME: LazyLock<Regex> =
    LazyLock::new(|| re(r#"^\s*(?:import\s+)?(?:([\p{L}_][\p{L}\p{Nd}_]*|\.)\s+)?"([^"]+)""#));
static DECL: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*(?:type|func)\s+([\p{L}_][\p{L}\p{Nd}_]*)"));
static VARS: LazyLock<Regex> =
    LazyLock::new(|| re(r"^\s*(?:var|const)\s+([\p{L}_][\p{L}\p{Nd}_]*(?:\s*,\s*[\p{L}_][\p{L}\p{Nd}_]*)*)"));
static MEMBER: LazyLock<Regex> =
    LazyLock::new(|| re(r"^\s*([\p{L}_][\p{L}\p{Nd}_]*(?:\s*,\s*[\p{L}_][\p{L}\p{Nd}_]*)*)"));

fn matches_char(re: &Regex, c: char) -> bool {
    re.is_match(c.encode_utf8(&mut [0; 4]))
}

/// The field name of a key: its words (split at anything that is not a letter or digit and at camelCase
/// boundaries) capitalised, initialisms upper-cased, and an `X` in front when it would not be exported.
fn field_name(key: &str) -> String {
    let mut out = String::new();
    for token in WORD.find_iter(key) {
        let chars: Vec<char> = token.as_str().chars().collect();
        let mut word = String::new();
        for (i, &c) in chars.iter().enumerate() {
            let prev = i.checked_sub(1).map(|p| chars[p]);
            let next = chars.get(i + 1);
            let boundary = c.is_uppercase()
                && prev.is_some_and(|p| {
                    p.is_lowercase()
                        || matches_char(&DIGIT, p)
                        || (p.is_uppercase() && next.is_some_and(|n| n.is_lowercase()))
                });
            if boundary {
                out.push_str(&capitalise(&std::mem::take(&mut word)));
            }
            word.push(c);
        }
        out.push_str(&capitalise(&word));
    }
    if out.is_empty() {
        out.push_str("Field");
    }
    if !UPPER.is_match(&out) {
        out.insert(0, 'X');
    }
    out
}

fn capitalise(word: &str) -> String {
    let upper = word.to_uppercase();
    if INITIALISMS.contains(&upper.as_str()) {
        return upper;
    }
    let mut chars = word.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// The field name of each key, in order; where two keys give the same one the later gets the next number.
fn field_names<'a>(keys: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut taken: HashSet<String> = HashSet::new();
    keys.map(|key| {
        let base = field_name(key);
        let mut n = 1;
        loop {
            let name = if n == 1 { base.clone() } else { format!("{base}{n}") };
            if taken.insert(name.clone()) {
                return name;
            }
            n += 1;
        }
    })
    .collect()
}

/// Whether `encoding/json` reads `key` as the name of a tag (its `isValidTag`); a name it rejects falls back to the
/// field's own, which would map another key.
fn tag_name_ok(key: &str) -> bool {
    !key.is_empty() && key.chars().all(|c| TAG_PUNCT.contains(c) || matches_char(&LETTER, c) || matches_char(&DIGIT, c))
}

/// The value of the `json` tag that maps exactly `key`, or why there is none.
fn tag(key: &str, omit: bool) -> Option<String> {
    if !tag_name_ok(key) {
        return None;
    }
    Some(match (key, omit) {
        ("-", false) => "-,".to_owned(),
        (_, false) => key.to_owned(),
        (_, true) => format!("{key},omitempty"),
    })
}

enum Row {
    Field { name: String, ty: String, tag: String },
    Note(String),
}

fn text_of(rows: &[Row], name: &str) -> String {
    if rows.is_empty() {
        return format!("type {name} struct{{}}\n");
    }
    let mut s = format!("type {name} struct {{\n");
    let mut i = 0;
    while i < rows.len() {
        let run: Vec<(&String, &String, &String)> = rows[i..]
            .iter()
            .map_while(|r| match r {
                Row::Field { name, ty, tag } => Some((name, ty, tag)),
                Row::Note(_) => None,
            })
            .collect();
        if run.is_empty() {
            if let Row::Note(note) = &rows[i] {
                s.push_str(&format!("\t// {note}\n"));
            }
            i += 1;
            continue;
        }
        let width = |f: fn(&(&String, &String, &String)) -> usize| run.iter().map(f).max().unwrap_or(0);
        let (nw, tw) = (width(|r| r.0.chars().count()), width(|r| r.1.chars().count()));
        for (name, ty, tag) in &run {
            s.push_str(&format!("\t{name:<nw$} {ty:<tw$} `json:\"{tag}\"`\n"));
        }
        i += run.len();
    }
    s.push_str("}\n");
    s
}

pub struct Go;

/// Whether a field of this type holds an absent value by itself (an interface or a raw message); a type still to
/// be picked counts, so that the preview shows no pointer to a question mark.
fn holds_absent(ty: &Ty, pick: Option<&str>) -> bool {
    match ty {
        Ty::Uint(_) | Ty::Big(_) | Ty::Unknown(_) => pick.is_none_or(|p| matches!(p, "any" | "json.RawMessage")),
        _ => false,
    }
}

fn go_ty(ty: &Ty, names: &[String], pick: Option<&str>) -> String {
    match ty {
        Ty::Bool => "bool".into(),
        Ty::Int => "int64".into(),
        Ty::Float => "float64".into(),
        Ty::Str => "string".into(),
        Ty::Object(i) => names[*i].clone(),
        Ty::Uint(_) | Ty::Big(_) | Ty::Unknown(_) => pick.unwrap_or("?").to_owned(),
        Ty::List(item) => {
            let inner = go_ty(&item.ty, names, pick);
            if item.nullable && !holds_absent(&item.ty, pick) { format!("[]*{inner}") } else { format!("[]{inner}") }
        }
    }
}

impl Lang for Go {
    fn syntax(&self) -> &'static str {
        "go"
    }

    fn option(&self) -> Option<Choice> {
        None
    }

    fn title(&self) -> &'static str {
        "JSON to Go Struct"
    }

    fn reads_clipboard(&self) -> bool {
        false
    }

    fn defined(&self, existing: &str) -> HashSet<String> {
        let lines = lines(existing);
        let mut names = HashSet::new();
        let mut group: Option<&str> = None;
        for l in &lines {
            let text = &existing[l.start..l.end];
            if l.inside || !l.code {
                continue;
            }
            if l.depth == 0 {
                group = None;
                let word = text.trim_start();
                if let Some(c) = DECL.captures(text) {
                    names.insert(c[1].to_owned());
                } else if let Some(c) = VARS.captures(text) {
                    names.extend(c[1].split(',').map(|n| n.trim().to_owned()));
                } else if keyword(word, "import") {
                    imported(text, &mut names);
                }
                if l.close == 1 {
                    group = ["import", "type", "var", "const"]
                        .into_iter()
                        .find(|k| keyword(word, k) && word[k.len()..].trim() == "(");
                }
            } else if l.depth == 1 {
                match group {
                    Some("import") => imported(text, &mut names),
                    Some("type") => names.extend(MEMBER.captures(text).map(|c| c[1].to_owned())),
                    Some(_) => {
                        if let Some(c) = MEMBER.captures(text) {
                            names.extend(c[1].split(',').map(|n| n.trim().to_owned()));
                        }
                    }
                    None => {}
                }
            }
        }
        names
    }

    fn name_error(&self, name: &str, defined: &HashSet<String>) -> Option<&'static str> {
        if !TYPE_NAME.is_match(name) || name == "_" || KEYWORDS.contains(&name) {
            return Some("Not a valid Go type name");
        }
        if RESERVED.contains(&name) {
            return Some("Clashes with a type the generated code uses");
        }
        defined.contains(name).then_some("Already defined in this file")
    }

    fn choices(&self, ty: &Ty) -> &'static [&'static str] {
        match ty {
            Ty::Unknown(Why::Mixed) => OPEN_MIXED,
            Ty::Unknown(_) => OPEN,
            Ty::Uint(_) => OPEN_UINT,
            Ty::Big(_) => OPEN_BIG,
            _ => &[],
        }
    }

    fn pointer(&self, f: &Field, choice: Option<&str>) -> bool {
        (f.optional || f.node.nullable) && !holds_absent(&f.node.ty, choice)
    }

    fn render(&self, tree: &Tree, names: &[String], _option: bool) -> String {
        self.render_with(tree, names, false, &Picks::default())
    }

    fn render_with(&self, tree: &Tree, names: &[String], _option: bool, picks: &Picks) -> String {
        if tree.objects[tree.root].fields.is_empty() {
            return String::new();
        }
        let mut structs = Vec::new();
        for i in order(tree) {
            let fields = &tree.objects[i].fields;
            let idents = field_names(fields.iter().map(|f| f.key.as_str()));
            let mut rows = Vec::new();
            for (n, (f, ident)) in fields.iter().zip(idents).enumerate() {
                let Some(tag) = tag(&f.key, f.optional) else {
                    rows.push(Row::Note(format!("{:?} cannot be written as a json tag, so it has no field", f.key)));
                    continue;
                };
                let pick = picks.choice.get(&(i, n)).map(String::as_str);
                let ty = go_ty(&f.node.ty, names, pick);
                let nil = holds_absent(&f.node.ty, pick);
                let pointer = (f.optional || f.node.nullable) && !nil && !picks.plain.contains(&(i, n));
                rows.push(Row::Field { name: ident, ty: if pointer { format!("*{ty}") } else { ty }, tag });
            }
            structs.push(text_of(&rows, &names[i]));
        }
        structs.join("\n")
    }

    fn edit(&self, text: &str, caret: usize, block: &str) -> (Range<usize>, String) {
        let mut caret = caret.min(text.len());
        while !text.is_char_boundary(caret) {
            caret -= 1;
        }
        let lines = lines(text);
        let header = Header::of(text, &lines);
        let k = lines.iter().rposition(|l| l.start <= caret).unwrap_or(0);
        let l = &lines[k];
        let blank = text[l.start..l.end].trim().is_empty();
        let at = if l.depth == 0 && !l.inside && blank { l.start } else { item_end(&lines, text.len(), k) };
        let at = at.max(header.floor());
        let needs = block.lines().filter(|l| !l.trim_start().starts_with("//")).any(|l| {
            l.split('`').next().is_some_and(|ty| ty.contains("json.RawMessage") || ty.contains("json.Number"))
        });
        match needs.then(|| header.import(text, &lines, at)).flatten() {
            Some((ia, imp)) => {
                let mut joined = String::with_capacity(text.len() + imp.len());
                joined.push_str(&text[..ia]);
                joined.push_str(&imp);
                joined.push_str(&text[ia..]);
                let add = jsontypes::spaced(&joined, at + imp.len(), block);
                (ia..at, format!("{imp}{}{add}", &text[ia..at]))
            }
            None => (at..at, jsontypes::spaced(text, at, block)),
        }
    }
}

fn imported(text: &str, names: &mut HashSet<String>) {
    let Some(c) = IMPORT_NAME.captures(text) else { return };
    if let Some(alias) = c.get(1) {
        names.insert(alias.as_str().to_owned());
        return;
    }
    // The package name is not known without reading the package: the last path element, without a version.
    let mut parts = c[2].rsplit('/');
    let last = parts.next().unwrap_or("");
    let is_version = last.len() > 1 && last.starts_with('v') && last[1..].bytes().all(|b| b.is_ascii_digit());
    let name = if is_version { parts.next().unwrap_or(last) } else { last };
    names.insert(name.trim_start_matches("go-").replace('-', "_"));
}

fn keyword(line: &str, word: &str) -> bool {
    line.strip_prefix(word).is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

/// One line of a Go file: where it is, the bracket depth at its start and end, whether it starts inside a block
/// comment or a raw string, and whether it has anything but comments and blanks.
struct Line {
    start: usize,
    end: usize,
    depth: i32,
    close: i32,
    inside: bool,
    code: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Code,
    Block,
    Raw,
}

fn lines(text: &str) -> Vec<Line> {
    let b = text.as_bytes();
    let fresh = |start, depth, inside| Line { start, end: 0, depth, close: 0, inside, code: false };
    let mut out = Vec::new();
    let (mut i, mut depth, mut state) = (0, 0i32, State::Code);
    let mut line = fresh(0, 0, false);
    while i < b.len() {
        let c = b[i];
        if c == b'\n' {
            line.end = i;
            line.close = depth;
            out.push(line);
            line = fresh(i + 1, depth, state != State::Code);
            i += 1;
            continue;
        }
        match state {
            State::Block => {
                if b[i..].starts_with(b"*/") {
                    state = State::Code;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            State::Raw => {
                line.code = true;
                if c == b'`' {
                    state = State::Code;
                }
                i += 1;
            }
            State::Code => match c {
                b'/' if b.get(i + 1) == Some(&b'/') => i = text[i..].find('\n').map_or(b.len(), |n| i + n),
                b'/' if b.get(i + 1) == Some(&b'*') => {
                    state = State::Block;
                    i += 2;
                }
                b'"' | b'\'' => {
                    line.code = true;
                    i += 1;
                    while i < b.len() && b[i] != c && b[i] != b'\n' {
                        i += if b[i] == b'\\' && b.get(i + 1).is_some_and(|n| *n != b'\n') { 2 } else { 1 };
                    }
                    if b.get(i) == Some(&c) {
                        i += 1;
                    }
                }
                b'`' => {
                    line.code = true;
                    state = State::Raw;
                    i += 1;
                }
                _ => {
                    match c {
                        b'{' | b'(' | b'[' => depth += 1,
                        b'}' | b')' | b']' => depth = (depth - 1).max(0),
                        _ => {}
                    }
                    line.code |= !c.is_ascii_whitespace();
                    i += 1;
                }
            },
        }
    }
    line.end = b.len();
    line.close = depth;
    out.push(line);
    out
}

/// The offset after the line where the declaration that line `from` is in (or, for a comment, precedes) ends: the
/// first line with code that is back at depth 0.
fn item_end(lines: &[Line], len: usize, from: usize) -> usize {
    lines[from..].iter().find(|l| l.code && l.close == 0).map_or(len, |l| (l.end + 1).min(len))
}

/// The package clause and the import declarations: nothing may be declared before them.
struct Header {
    package_end: Option<usize>,
    /// The line each import declaration starts at, and the offset after it.
    imports: Vec<(usize, usize)>,
}

impl Header {
    fn of(text: &str, lines: &[Line]) -> Self {
        let top = |word: &str| -> Vec<usize> {
            (0..lines.len())
                .filter(|&k| {
                    let l = &lines[k];
                    l.depth == 0 && !l.inside && l.code && keyword(text[l.start..l.end].trim_start(), word)
                })
                .collect()
        };
        Header {
            package_end: top("package").first().map(|&k| item_end(lines, text.len(), k)),
            imports: top("import").into_iter().map(|k| (k, item_end(lines, text.len(), k))).collect(),
        }
    }

    fn floor(&self) -> usize {
        self.imports.iter().map(|i| i.1).chain(self.package_end).max().unwrap_or(0)
    }

    /// Where `"encoding/json"` goes, as an offset and the text to put there, unless the file imports it. `at` is
    /// where the block goes, which is never before it.
    fn import(&self, text: &str, lines: &[Line], at: usize) -> Option<(usize, String)> {
        let spec = |k: usize| &text[lines[k].start..lines[k].end];
        for &(k, end) in &self.imports {
            if (k..lines.len()).take_while(|&j| lines[j].start < end).any(|j| JSON_IMPORT.is_match(spec(j))) {
                return None;
            }
        }
        let quote = format!("\"{IMPORT}\"");
        let block = self.imports.iter().find(|&&(k, _)| lines[k].close == 1 && spec(k).trim_end().ends_with('('));
        if let Some(&(k, end)) = block {
            let last = (k + 1..lines.len()).find(|&j| lines[j].start >= end).unwrap_or(lines.len()) - 1;
            let members: Vec<usize> = (k + 1..last).collect();
            let mut groups: Vec<Vec<usize>> = vec![Vec::new()];
            for j in members {
                if spec(j).trim().is_empty() {
                    groups.push(Vec::new());
                } else {
                    groups.last_mut()?.push(j);
                }
            }
            let path = |j: usize| IMPORT_PATH.captures(spec(j)).map(|c| c[1].to_owned());
            let std = groups.iter().find(|g| {
                !g.is_empty()
                    && g.iter().all(|&j| path(j).is_none_or(|p| !p.split('/').next().unwrap_or("").contains('.')))
            });
            let line = format!("\t{quote}\n");
            return Some(match std {
                Some(g) => match g.iter().find(|&&j| path(j).is_some_and(|p| p.as_str() > IMPORT)) {
                    Some(&j) => (lines[j].start, line),
                    None => (lines[*g.last()?].end + 1, line),
                },
                None if groups.iter().all(Vec::is_empty) => (lines[k + 1].start, line),
                None => (lines[k + 1].start, format!("{line}\n")),
            });
        }
        let (ia, mut imp) = match self.imports.iter().map(|i| i.1).max() {
            Some(end) => (end, format!("import {quote}\n")),
            None => (self.package_end.unwrap_or(0), format!("\nimport {quote}\n")),
        };
        if ia == text.len() && !text.is_empty() && !text.ends_with('\n') {
            imp.insert(0, '\n');
        }
        if ia < at && text[ia..].lines().next().is_some_and(|l| !l.trim().is_empty()) {
            imp.push('\n');
        }
        Some((ia, imp))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsontypes::parse;
    use std::path::Path;
    use std::process::{Command, Output};

    fn have(tool: &str) -> bool {
        Command::new(tool).arg("-h").output().is_ok()
    }

    fn go(dir: &Path, args: &[&str]) -> Output {
        Command::new("go")
            .args(args)
            .current_dir(dir)
            .env("GOPROXY", "off")
            .env("GOFLAGS", "-mod=mod")
            .env("GOTOOLCHAIN", "local")
            .output()
            .expect("go runs")
    }

    fn gofmt_diff(dir: &Path, name: &str, src: &str) -> String {
        std::fs::write(dir.join(name), src).unwrap();
        let out = Command::new("gofmt").arg("-d").arg(dir.join(name)).output().expect("gofmt runs");
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
    }

    fn picks(tree: &Tree, choice: &[(&str, &str, &str)], plain: &[(&str, &str)]) -> Picks {
        let mut p = Picks::default();
        for (i, o) in tree.objects.iter().enumerate() {
            for (n, f) in o.fields.iter().enumerate() {
                if let Some(c) = choice.iter().find(|c| c.0 == o.name && c.1 == f.key) {
                    p.choice.insert((i, n), c.2.to_owned());
                }
                if plain.iter().any(|c| c.0 == o.name && c.1 == f.key) {
                    p.plain.insert((i, n));
                }
            }
        }
        p
    }

    fn generate(json: &str, choice: &[(&str, &str, &str)], plain: &[(&str, &str)]) -> String {
        let tree = parse(json).unwrap();
        let names: Vec<String> = tree.objects.iter().map(|o| o.name.clone()).collect();
        Go.render_with(&tree, &names, false, &picks(&tree, choice, plain))
    }

    fn names(keys: &[&str]) -> Vec<String> {
        field_names(keys.iter().copied())
    }

    #[test]
    fn identifiers_follow_go_names() {
        assert_eq!(
            names(&["user_id", "html_url", "userId", "HTMLParser", "utf8_value", "ipv4Address"]),
            ["UserID", "HTMLURL", "UserID2", "HTMLParser", "UTF8Value", "Ipv4Address"]
        );
        assert_eq!(
            names(&["2fa", "", "名前", "имя", "-", "a b", "a-b"]),
            ["X2fa", "Field", "X名前", "Имя", "Field2", "AB", "AB2"]
        );
        assert_eq!(names(&["a", "A", "a"]), ["A", "A2", "A3"]);
    }

    #[test]
    fn tags_say_exactly_the_key_or_nothing() {
        assert_eq!(tag("user_id", false).as_deref(), Some("user_id"));
        assert_eq!(tag("user_id", true).as_deref(), Some("user_id,omitempty"));
        assert_eq!(tag("-", false).as_deref(), Some("-,"));
        assert_eq!(tag("-", true).as_deref(), Some("-,omitempty"));
        assert_eq!(tag("名前 x", false).as_deref(), Some("名前 x"));
        for key in ["", "a,b", "a\"b", "a\\b", "a`b", "a\nb", "a\tb", "\u{7f}"] {
            assert_eq!(tag(key, false), None, "{key:?}");
        }
    }

    const SAMPLE: &str = r#"{
        "id": 7, "user_id": 12, "html_url": "http://x", "2fa": true, "a": 1, "A": 2, "has space": "s", "-": 1,
        "profile": {"name": "Ann", "age": 30.5, "nick": null, "address": {"zip": "1"}},
        "items": [
            {"sku": "a", "price": 1.5, "note": "x", "tags": ["t"], "nick": "z"},
            {"sku": "b", "tags": [], "nick": null}
        ],
        "big": 123456789012345678901234567890, "huge": 18446744073709551615, "nothing": null,
        "mixed": [1, "a"], "empty": [], "名前": "n", "имя": "i", "a,b": 1
    }"#;

    const CHOICES: &[(&str, &str, &str)] = &[
        ("Root", "big", "json.Number"),
        ("Root", "huge", "uint64"),
        ("Root", "nothing", "any"),
        ("Root", "mixed", "json.RawMessage"),
        ("Root", "empty", "string"),
        ("Profile", "nick", "string"),
    ];

    fn has(code: &str, line: &str) -> bool {
        let squeezed = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        squeezed(code).contains(&squeezed(line))
    }

    #[test]
    fn the_fields_get_their_types_tags_and_pointers() {
        let code = generate(SAMPLE, CHOICES, &[]);
        for line in [
            "type Root struct {",
            "UserID",
            "HTMLURL",
            "X2fa",
            "`json:\"2fa\"`",
            "`json:\"user_id\"`",
            "`json:\"-,\"`",
            "A2",
            "`json:\"A\"`",
            "Profile Profile",
            "Items   []Item",
            "Big     json.Number",
            "Huge    uint64",
            "Nothing any",
            "Mixed   []json.RawMessage",
            "Empty   []string",
            "// \"a,b\" cannot be written as a json tag, so it has no field",
            "Price *float64 `json:\"price,omitempty\"`",
            "Nick *string `json:\"nick\"`",
            "type Address struct {",
        ] {
            assert!(has(&code, line), "{line}\n{code}");
        }
        assert!(!code.contains("a,b\"`"), "{code}");
    }

    #[test]
    fn a_field_can_be_kept_plain_and_a_pick_is_still_required_to_know_the_type() {
        let code = generate(SAMPLE, CHOICES, &[("Item", "price"), ("Item", "note")]);
        assert!(has(&code, "Price float64 `json:\"price,omitempty\"`") && !code.contains("*float64"), "{code}");
        assert!(has(&generate(SAMPLE, &[], &[]), "Big ? `json:\"big\"`"), "unsettled fields show a question mark");
        let tree = parse(SAMPLE).unwrap();
        let open: Vec<&str> = tree
            .objects
            .iter()
            .flat_map(|o| &o.fields)
            .filter(|f| !Go.choices(innermost_ty(&f.node.ty)).is_empty())
            .map(|f| f.key.as_str())
            .collect();
        assert_eq!(open, ["nick", "big", "huge", "nothing", "mixed", "empty"]);
        let field = tree.objects[tree.root].fields.iter().find(|f| f.key == "nothing").unwrap();
        assert!(!Go.pointer(field, Some("any")) && !Go.pointer(field, None));
        assert!(Go.pointer(field, Some("string")), "null seen: a pointer unless made plain");
    }

    fn innermost_ty(ty: &Ty) -> &Ty {
        jsontypes::innermost(ty)
    }

    #[test]
    fn an_empty_object_has_nothing_to_generate() {
        assert_eq!(generate("{}", &[], &[]), "");
        assert_eq!(
            generate(r#"{"a": {}}"#, &[], &[]),
            "type Root struct {\n\tA A `json:\"a\"`\n}\n\ntype A struct{}\n"
        );
    }

    #[test]
    fn existing_names_are_found_and_refused() {
        let existing = "package p\n\nimport (\n\t\"fmt\"\n\tyaml \"gopkg.in/yaml.v3\"\n\t\"github.com/x/y/v2\"\n)\n\n\
            // Comment {\ntype A struct {\n\tB int\n}\n\ntype (\n\tC int\n\tD struct{ E int }\n)\n\nvar F, G = 1, 2\n\n\
            const (\n\tH = 1\n)\n\nfunc I() {\n\ttype J int\n}\n\nfunc (a A) K() {}\n";
        let defined = Go.defined(existing);
        let mut found: Vec<&str> = defined.iter().map(String::as_str).collect();
        found.sort();
        assert_eq!(found, ["A", "C", "D", "F", "G", "H", "I", "fmt", "y", "yaml"]);
        assert_eq!(Go.name_error("A", &defined), Some("Already defined in this file"));
        assert_eq!(Go.name_error("json", &defined), Some("Clashes with a type the generated code uses"));
        for bad in ["", "9a", "a b", "type", "_"] {
            assert_eq!(Go.name_error(bad, &defined), Some("Not a valid Go type name"), "{bad:?}");
        }
        assert_eq!(Go.name_error("Item", &defined), None);
        assert_eq!(Go.name_error("名前", &defined), None);
    }

    fn edit(text: &str, caret: &str, code: &str) -> String {
        let at = text.find(caret).unwrap_or_else(|| panic!("{caret}"));
        let (range, add) = Go.edit(text, at, code);
        format!("{}{}{}", &text[..range.start], add, &text[range.end..])
    }

    const RAW: &str = "type T struct {\n\tR json.RawMessage `json:\"r\"`\n}\n";
    const PLAIN_CODE: &str = "type T struct {\n\tN int64 `json:\"n\"`\n}\n";

    fn builds(dir: &Path, src: &str) {
        let diff = gofmt_diff(dir, "main.go", src);
        assert!(diff.is_empty(), "{diff}\n{src}");
        std::fs::write(dir.join("go.mod"), "module x\n\ngo 1.21\n").unwrap();
        let out = go(dir, &["build", "-o", "/dev/null", "."]);
        assert!(out.status.success(), "{}\n{src}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn the_block_goes_where_the_caret_is_and_the_import_with_it() {
        if !have("go") || !have("gofmt") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let uses = "var _ = fmt.Sprint\n";
        let base = format!(
            "package main\n\nimport (\n\t\"fmt\"\n\t\"os\"\n)\n\n// Doc.\ntype Old struct{{}}\n\nfunc main() {{\n\tfmt.Println(os.Args)\n\n\tx := 1\n\t_ = x\n}}\n\n{uses}"
        );
        builds(d, &base);

        let in_imports = edit(&base, "\"os\"", RAW);
        assert!(
            in_imports.contains("import (\n\t\"encoding/json\"\n\t\"fmt\"\n\t\"os\"\n)\n\ntype T struct"),
            "{in_imports}"
        );
        builds(d, &in_imports);

        let in_func = edit(&base, "x := 1", RAW);
        assert!(in_func.contains("_ = x\n}\n\ntype T struct"), "{in_func}");
        builds(d, &in_func);
        let blank_in_func = edit(&base, "\n\tx := 1", RAW);
        assert!(blank_in_func.contains("\n}\n\ntype T struct"), "{blank_in_func}");
        builds(d, &blank_in_func);

        let after_doc = edit(&base, "type Old", PLAIN_CODE);
        assert!(after_doc.contains("// Doc.\ntype Old struct{}\n\ntype T struct"), "{after_doc}");
        builds(d, &after_doc);
        let in_doc = edit(&base, "Doc.", PLAIN_CODE);
        assert_eq!(in_doc, after_doc);
        assert!(!in_doc.contains("encoding/json"), "no import for code that needs none");

        let at_blank = edit(&base, "\n\n// Doc", PLAIN_CODE);
        assert!(at_blank.contains(")\n\ntype T struct {\n\tN int64"), "{at_blank}");
        builds(d, &at_blank);
        let at_end = format!("{base}\n");
        let (range, add) = Go.edit(&at_end, at_end.len(), RAW);
        let appended = format!("{}{}{}", &at_end[..range.start], add, &at_end[range.end..]);
        builds(d, &appended);
        assert!(appended.ends_with("}\n"), "{appended}");
        let (range, add) = Go.edit(&base, base.len(), RAW);
        builds(d, &format!("{}{}{}", &base[..range.start], add, &base[range.end..]));
        let unterminated = base.trim_end().to_owned();
        let (range, add) = Go.edit(&unterminated, unterminated.len(), RAW);
        builds(d, &format!("{}{}{}", &unterminated[..range.start], add, &unterminated[range.end..]));
    }

    #[test]
    fn the_import_goes_into_the_right_place_of_any_file_head() {
        if !have("go") || !have("gofmt") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let cases = [
            ("package main\n", ""),
            ("package main\n\nfunc main() {}\n", ""),
            ("package main\nfunc main() {}\n", ""),
            ("package main\n\nimport \"os\"\n\nfunc main() { _ = os.Args }\n", ""),
            ("package main\n\nimport \"os\"\nimport \"fmt\"\n\nfunc main() { _, _ = os.Args, fmt.Sprint() }\n", ""),
            ("package main\n\nimport (\n\t\"encoding/json\"\n)\n\nvar _ = json.Valid\n\nfunc main() {}\n", ""),
            ("package main\n\nimport (\n\t\"strings\"\n)\n\nvar _ = strings.ToUpper\n\nfunc main() {}\n", ""),
            ("package main\n\nimport (\n)\n\nfunc main() {}\n", ""),
            (
                "package main\n\nimport (\n\t\"fmt\"\n\n\t\"golang.org/x/net/html\"\n)\n\nfunc main() { fmt.Println(html.EscapeString) }\n",
                "",
            ),
            ("package main\n\nimport (\n\t\"golang.org/x/net/html\"\n)\n\nfunc main() { _ = html.EscapeString }\n", ""),
            ("// Package main.\npackage main // trailing\n\n/* block */\nfunc main() {}\n", ""),
            ("/*\nlicense\npackage nope\n*/\npackage main\n\nfunc main() {}\n", ""),
            ("package main\n\nvar s = `\npackage nope\n`\n\nfunc main() {}\n", ""),
        ];
        for (src, _) in cases {
            let src = &src.replace("package main", "package p").replace("func main()", "func f()");
            let result = {
                let (range, add) = Go.edit(src, 0, RAW);
                format!("{}{}{}", &src[..range.start], add, &src[range.end..])
            };
            if src.contains("golang.org") {
                // Not resolvable offline: only the text is checked.
                let diff = gofmt_diff(d, "head.go", &result);
                assert!(diff.is_empty(), "{diff}\n{result}");
                assert!(result.contains("\t\"encoding/json\"\n"), "{result}");
                std::fs::remove_file(d.join("head.go")).unwrap();
                continue;
            }
            assert_eq!(result.matches("\"encoding/json\"").count(), 1, "{result}");
            builds(d, &result);
            let (range, add) = Go.edit(src, src.len(), RAW);
            let end = format!("{}{}{}", &src[..range.start], add, &src[range.end..]);
            builds(d, &end);
        }
    }

    const PROGRAM: &str = r#"package main

import (
	"bytes"
	enc "encoding/json"
	"fmt"
	"os"
	"reflect"
)

func main() {
	raw, _ := os.ReadFile(os.Args[1])
	var v VALUE
	dec := enc.NewDecoder(bytes.NewReader(raw))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&v); err != nil {
		fmt.Println("decode:", err)
		os.Exit(1)
	}
	out, _ := enc.Marshal(v)
	var a, b any
	_ = enc.Unmarshal(raw, &a)
	_ = enc.Unmarshal(out, &b)
	if !reflect.DeepEqual(a, b) {
		fmt.Println("differs:", string(out))
		os.Exit(1)
	}
}
"#;

    fn round_trip(sample: &str, value: &str, choice: &[(&str, &str, &str)]) {
        if !have("go") || !have("gofmt") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let code = generate(sample, choice, &[]);
        let head = "package main\n";
        let (range, add) = Go.edit(head, head.len(), &code);
        let types = format!("{}{}{}", &head[..range.start], add, &head[range.end..]);
        let diff = gofmt_diff(d, "types.go", &types);
        assert!(diff.is_empty(), "{diff}\n{types}");
        std::fs::write(d.join("main.go"), PROGRAM.replace("VALUE", value)).unwrap();
        std::fs::write(d.join("sample.json"), sample).unwrap();
        std::fs::write(d.join("go.mod"), "module x\n\ngo 1.21\n").unwrap();
        let out = go(d, &["run", ".", "sample.json"]);
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "{said}\n{types}");
    }

    #[test]
    fn a_nested_sample_round_trips_through_encoding_json() {
        round_trip(SAMPLE.replace(r#", "a,b": 1"#, "").as_str(), "Root", CHOICES);
    }

    #[test]
    fn a_list_of_objects_round_trips_and_keys_that_differ_by_case_keep_their_tags() {
        let sample = r#"[{"id": 1, "Id": 2, "ID": 3, "tags": ["a"]}, {"id": 4, "name": "n", "tags": ["b", "c"]}]"#;
        round_trip(sample, "[]Root", &[]);
        let code = generate(sample, &[], &[]);
        assert!(
            code.contains("`json:\"id\"`")
                && code.contains("`json:\"Id,omitempty\"`")
                && code.contains("`json:\"ID,omitempty\"`")
        );
    }

    #[test]
    fn go_reads_a_key_without_case_only_when_no_tag_matches_exactly() {
        round_trip(r#"{"a": 1, "A": 2, "aB": 3, "AB": 4, "ab": 5}"#, "Root", &[]);
    }

    #[test]
    fn what_gofmt_prints_is_what_the_formatter_prints() {
        if !have("gofmt") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let samples = [
            r#"{"a": 1, "long_name_here": "x", "z": {"q": [1], "w": null}}"#,
            r#"{"a,b": 1, "c": 2, "d,e": 3, "f": 4, "gg": 5}"#,
            r#"{"x": {}, "y": [{}], "名前": 1, "имя": [[1]], "k": [[{"a": 1}]]}"#,
            r#"{"only,bad": 1}"#,
            r#"{"n": [null, 1], "m": [1, null], "o": [{"a": null}]}"#,
        ];
        for s in samples {
            let code = generate(s, &[("Z", "w", "any"), ("O", "a", "any")], &[]);
            let diff = gofmt_diff(dir.path(), "t.go", &format!("package p\n\n{code}"));
            assert!(diff.is_empty(), "{diff}\n{code}");
        }
    }
}
