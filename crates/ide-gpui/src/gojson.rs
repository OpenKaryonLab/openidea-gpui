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
const RESERVED: &[&str] = &["json"];

/// Go's predeclared identifiers, and `init`, which a package cannot declare as a type.
const PREDECLARED: &[&str] = &[
    "any",
    "append",
    "bool",
    "byte",
    "cap",
    "clear",
    "close",
    "comparable",
    "complex",
    "complex128",
    "complex64",
    "copy",
    "delete",
    "error",
    "false",
    "float32",
    "float64",
    "imag",
    "init",
    "int",
    "int16",
    "int32",
    "int64",
    "int8",
    "iota",
    "len",
    "make",
    "max",
    "min",
    "new",
    "nil",
    "panic",
    "print",
    "println",
    "real",
    "recover",
    "rune",
    "string",
    "true",
    "uint",
    "uint16",
    "uint32",
    "uint64",
    "uint8",
    "uintptr",
];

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
const OPEN_EMPTY: &[&str] = &["map[string]any", "json.RawMessage", "any", "struct{}"];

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
static JSON_IMPORT: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?:^|[\s(;])(?:([\p{L}_][\p{L}\p{Nd}_]*|\.)\s+)?"encoding/json""#));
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
    let Some(first) = chars.next() else { return String::new() };
    let mut upper = first.to_uppercase();
    // `ß` gives `SS` and `ΐ` a letter with marks: not one letter, so the original stays.
    let head = match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => first,
    };
    std::iter::once(head).chain(chars).collect()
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

/// The Go half of the dialog. `json` is the name the generated code uses for `encoding/json`: the file's own for
/// it, or a free one.
pub struct Go {
    json: String,
}

impl Go {
    /// For a file with the text `existing`.
    pub fn new(existing: &str) -> Self {
        Go { json: json_import(existing).0 }
    }

    fn qualify(&self, pick: &str) -> String {
        match pick.strip_prefix("json.") {
            Some(rest) => format!("{}.{rest}", self.json),
            None => pick.to_owned(),
        }
    }
}

/// The line without its comments: `//` to the end, and `/* */` that closes on the line (one that does not, to the
/// end); text in a string stays.
fn code_part(line: &str) -> String {
    let (mut quote, mut escaped) = (None, false);
    let mut out = String::new();
    let mut skip_to = 0;
    for (i, c) in line.char_indices() {
        if i < skip_to {
            continue;
        }
        match (quote, c) {
            (Some(_), _) if escaped => escaped = false,
            (Some('"' | '\''), '\\') => escaped = true,
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '/') if line[i..].starts_with("//") => return out,
            (None, '/') if line[i..].starts_with("/*") => match line[i + 2..].find("*/") {
                Some(n) => {
                    skip_to = i + 2 + n + 2;
                    out.push(' ');
                    continue;
                }
                None => return out,
            },
            _ => {}
        }
        out.push(c);
    }
    out
}

/// The name `encoding/json` has in the file and whether the file imports it; else the name it should be imported
/// as, which is `json` unless the file uses that name for something else.
fn json_import(text: &str) -> (String, bool) {
    let lines = lines(text);
    let header = Header::of(text, &lines);
    for &(k, end) in &header.imports {
        let code = (k..lines.len()).take_while(|&j| lines[j].start < end).filter(|&j| !lines[j].inside);
        for j in code {
            for c in JSON_IMPORT.captures_iter(&code_part(&text[lines[j].start..lines[j].end])) {
                match c.get(1).map(|m| m.as_str()) {
                    None => return ("json".to_owned(), true),
                    Some("_" | ".") => {}
                    Some(alias) => return (alias.to_owned(), true),
                }
            }
        }
    }
    let taken = declared(text);
    let name = ["json", "stdjson"]
        .into_iter()
        .map(str::to_owned)
        .chain((2..).map(|n| format!("stdjson{n}")))
        .find(|n| !taken.contains(n));
    (name.unwrap_or_default(), false)
}

/// Whether a field of this type holds an absent value by itself (an interface, a map or a raw message); a type still
/// to be picked counts, so that the preview shows no pointer to a question mark.
fn holds_absent(tree: &Tree, ty: &Ty, pick: Option<&str>) -> bool {
    match ty {
        Ty::Uint(_) | Ty::Big(_) | Ty::Unknown(_) => pick.is_none_or(|p| matches!(p, "any" | "json.RawMessage")),
        Ty::Object(i) if tree.objects[*i].fields.is_empty() => pick.is_none_or(|p| p != "struct{}"),
        _ => false,
    }
}

fn go_ty(go: &Go, tree: &Tree, ty: &Ty, names: &[String], pick: Option<&str>) -> String {
    match ty {
        Ty::Bool => "bool".into(),
        Ty::Int => "int64".into(),
        Ty::Float => "float64".into(),
        Ty::Str => "string".into(),
        Ty::Object(i) => match pick {
            Some(p) if tree.objects[*i].fields.is_empty() && p != "struct{}" => go.qualify(p),
            None if tree.objects[*i].fields.is_empty() => "?".into(),
            _ => names[*i].clone(),
        },
        Ty::Uint(_) | Ty::Big(_) | Ty::Unknown(_) => pick.map_or("?".to_owned(), |p| go.qualify(p)),
        Ty::List(item) => {
            let inner = go_ty(go, tree, &item.ty, names, pick);
            if item.nullable && !holds_absent(tree, &item.ty, pick) {
                format!("[]*{inner}")
            } else {
                format!("[]{inner}")
            }
        }
    }
}

/// The names the file declares at the top level (types, functions, variables, constants) and imports.
fn declared(existing: &str) -> HashSet<String> {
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
        declared(existing)
    }

    fn name_error(&self, name: &str, defined: &HashSet<String>) -> Option<&'static str> {
        if !TYPE_NAME.is_match(name) || name == "_" || KEYWORDS.contains(&name) {
            return Some("Not a valid Go type name");
        }
        if PREDECLARED.contains(&name) {
            return Some("Clashes with a predeclared Go name");
        }
        if RESERVED.contains(&name) || name == self.json {
            return Some("Clashes with a type the generated code uses");
        }
        defined.contains(name).then_some("Already defined in this file")
    }

    fn choices(&self, tree: &Tree, ty: &Ty) -> &'static [&'static str] {
        match ty {
            Ty::Object(i) if tree.objects[*i].fields.is_empty() => OPEN_EMPTY,
            Ty::Unknown(Why::Mixed) => OPEN_MIXED,
            Ty::Unknown(_) => OPEN,
            Ty::Uint(_) => OPEN_UINT,
            Ty::Big(_) => OPEN_BIG,
            _ => &[],
        }
    }

    fn pointer(&self, tree: &Tree, f: &Field, choice: Option<&str>) -> bool {
        (f.optional || f.node.nullable) && !holds_absent(tree, &f.node.ty, choice)
    }

    fn notes(&self, tree: &Tree, names: &[String]) -> Vec<(String, &'static str)> {
        let mut out = Vec::new();
        for i in order(tree) {
            let fields = &tree.objects[i].fields;
            let idents = field_names(fields.iter().map(|f| f.key.as_str()));
            for (n, f) in fields.iter().enumerate() {
                let base = field_name(&f.key);
                if idents[n] != base
                    && let Some(m) = idents.iter().position(|id| *id == base)
                {
                    out.push((
                        format!("{}: {} = {}, {} = {}", names[i], fields[m].key, idents[m], f.key, idents[n]),
                        "Keys with the same field name: the later one is numbered",
                    ));
                }
            }
        }
        out
    }

    fn declares(&self, tree: &Tree, picks: &Picks, object: usize) -> bool {
        !dropped(tree, picks).contains(&object)
    }

    fn render(&self, tree: &Tree, names: &[String], _option: bool) -> String {
        self.render_with(tree, names, false, &Picks::default())
    }

    fn render_with(&self, tree: &Tree, names: &[String], _option: bool, picks: &Picks) -> String {
        if tree.objects[tree.root].fields.is_empty() {
            return String::new();
        }
        let dropped = dropped(tree, picks);
        let mut structs = Vec::new();
        for i in order(tree).into_iter().filter(|i| !dropped.contains(i)) {
            let fields = &tree.objects[i].fields;
            let idents = field_names(fields.iter().map(|f| f.key.as_str()));
            let mut rows = Vec::new();
            for (n, (f, ident)) in fields.iter().zip(idents).enumerate() {
                let Some(tag) = tag(&f.key, f.optional) else {
                    rows.push(Row::Note(format!("{:?} cannot be written as a json tag, so it has no field", f.key)));
                    continue;
                };
                let pick = picks.choice.get(&(i, n)).map(String::as_str);
                let ty = go_ty(self, tree, &f.node.ty, names, pick);
                let nil =
                    holds_absent(tree, jsontypes::innermost(&f.node.ty), pick) && !matches!(f.node.ty, Ty::List(_));
                let pointer = (f.optional || f.node.nullable) && !nil && !picks.plain.contains(&(i, n));
                rows.push(Row::Field { name: ident, ty: if pointer { format!("*{ty}") } else { ty }, tag });
            }
            structs.push(text_of(&rows, &names[i]));
        }
        structs.join("\n")
    }

    fn edit(&self, text: &str, caret: usize, block: &str) -> Vec<(Range<usize>, String)> {
        let mut caret = caret.min(text.len());
        while !text.is_char_boundary(caret) {
            caret -= 1;
        }
        let lines = lines(text);
        let header = Header::of(text, &lines);
        let k = lines.iter().rposition(|l| l.start <= caret).unwrap_or(0);
        let l = &lines[k];
        let blank = text[l.start..l.end].trim().is_empty();
        let at = if l.depth == 0 && !l.inside && blank { l.start } else { item_end(text, &lines, k) };
        let at = at.max(header.floor());
        let (json, imported) = json_import(text);
        let block = &requalify(block, &self.json, &json);
        let needs = block.lines().filter(|l| !l.trim_start().starts_with("//")).any(|l| {
            l.split('`')
                .next()
                .is_some_and(|ty| ty.contains(&format!("{json}.RawMessage")) || ty.contains(&format!("{json}.Number")))
        });
        match (needs && !imported).then(|| header.import(text, &lines, at, &json)).flatten() {
            Some((ia, imp)) => {
                let joined = format!("{}{imp}{}", &text[..ia], &text[ia..]);
                let add = jsontypes::spaced(&joined, at + imp.len(), block);
                if ia == at { vec![(at..at, format!("{imp}{add}"))] } else { vec![(ia..ia, imp), (at..at, add)] }
            }
            None => vec![(at..at, jsontypes::spaced(text, at, block))],
        }
    }
}

/// The types that are not declared: an empty object is declared only where the user kept it as an empty struct.
fn dropped(tree: &Tree, picks: &Picks) -> HashSet<usize> {
    let mut dropped: HashSet<usize> =
        (0..tree.objects.len()).filter(|&i| i != tree.root && tree.objects[i].fields.is_empty()).collect();
    for (i, o) in tree.objects.iter().enumerate() {
        for (n, f) in o.fields.iter().enumerate() {
            if let Ty::Object(j) = jsontypes::innermost(&f.node.ty)
                && picks.choice.get(&(i, n)).is_some_and(|p| p == "struct{}")
            {
                dropped.remove(j);
            }
        }
    }
    dropped
}

/// `block` with the name `encoding/json` has in the file in place of the one it was rendered with.
fn requalify(block: &str, from: &str, to: &str) -> String {
    if from == to {
        return block.to_owned();
    }
    let word = Regex::new(&format!(r"\b{}\.(RawMessage|Number)\b", regex::escape(from))).expect("a fixed pattern");
    block
        .lines()
        .map(|l| match l.split_once('`') {
            Some((head, tags)) if !l.trim_start().starts_with("//") => {
                format!("{}`{tags}", word.replace_all(head, format!("{to}.$1")))
            }
            _ if l.trim_start().starts_with("//") => l.to_owned(),
            _ => word.replace_all(l, format!("{to}.$1")).into_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n")
        + if block.ends_with('\n') { "\n" } else { "" }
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

/// Whether the line starts a top-level declaration.
fn starts_item(text: &str, l: &Line) -> bool {
    l.depth == 0
        && !l.inside
        && l.code
        && ["type", "func", "var", "const", "import"].iter().any(|k| keyword(&text[l.start..l.end], k))
}

/// The offset after the declaration that line `from` is in, or for a comment or blank line the one that follows:
/// the last line with code before the next top-level declaration (or the end of the text), with the comment that
/// goes on after it.
fn item_end(text: &str, lines: &[Line], from: usize) -> usize {
    let from = (0..=from).rev().find(|&j| !lines[j].inside).unwrap_or(0);
    let Some(first) = (from..lines.len()).find(|&j| lines[j].code) else { return text.len() };
    let next = (first + 1..lines.len()).find(|&j| starts_item(text, &lines[j])).unwrap_or(lines.len());
    let mut last = (first..next).rfind(|&j| lines[j].code).unwrap_or(first);
    while last + 1 < next && lines[last + 1].inside {
        last += 1;
    }
    (lines[last].end + 1).min(text.len())
}

/// The offset after the declaration that starts at line `from`: the first line with code back at depth 0.
fn decl_end(text: &str, lines: &[Line], from: usize) -> usize {
    lines[from..].iter().find(|l| l.code && l.close == 0).map_or(text.len(), |l| (l.end + 1).min(text.len()))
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
            package_end: top("package").first().map(|&k| decl_end(text, lines, k)),
            imports: top("import").into_iter().map(|k| (k, decl_end(text, lines, k))).collect(),
        }
    }

    fn floor(&self) -> usize {
        self.imports.iter().map(|i| i.1).chain(self.package_end).max().unwrap_or(0)
    }

    /// Where `"encoding/json"` goes, as an offset and the text to put there, unless the file imports it. `at` is
    /// where the block goes, which is never before it.
    fn import(&self, text: &str, lines: &[Line], at: usize, json: &str) -> Option<(usize, String)> {
        let spec = |k: usize| &text[lines[k].start..lines[k].end];
        let quote = if json == "json" { format!("\"{IMPORT}\"") } else { format!("{json} \"{IMPORT}\"") };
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
            let path = |j: usize| {
                if !lines[j].code {
                    return None;
                }
                IMPORT_PATH.captures(&code_part(spec(j))).map(|c| c[1].to_owned())
            };
            let std = groups.iter().find(|g| {
                g.iter().any(|&j| path(j).is_some())
                    && g.iter().all(|&j| path(j).is_none_or(|p| !p.split('/').next().unwrap_or("").contains('.')))
            });
            let line = format!("\t{quote}\n");
            return Some(match std {
                Some(g) => match g.iter().find(|&&j| path(j).is_some_and(|p| p.as_str() >= IMPORT)) {
                    Some(&j) => {
                        // A comment directly above the spec stays with it.
                        let mut top = j;
                        while top > k + 1 && !lines[top - 1].code && !spec(top - 1).trim().is_empty() {
                            top -= 1;
                        }
                        (lines[top].start, line)
                    }
                    None => (lines[*g.iter().rfind(|&&j| path(j).is_some())?].end + 1, line),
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
        Go::new("").render_with(&tree, &names, false, &picks(&tree, choice, plain))
    }

    /// `block` added to `text` with the edits `Go::new(text)` asks for.
    fn go_edit(text: &str, caret: usize, block: &str) -> String {
        let edits = Go::new(text).edit(text, caret, block);
        let mut out = text.to_owned();
        for (range, add) in edits.into_iter().rev() {
            out.replace_range(range, &add);
        }
        out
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
            .filter(|f| !Go::new("").choices(&tree, innermost_ty(&f.node.ty)).is_empty())
            .map(|f| f.key.as_str())
            .collect();
        assert_eq!(open, ["nick", "big", "huge", "nothing", "mixed", "empty"]);
        let field = tree.objects[tree.root].fields.iter().find(|f| f.key == "nothing").unwrap();
        assert!(!Go::new("").pointer(&tree, field, Some("any")) && !Go::new("").pointer(&tree, field, None));
        assert!(Go::new("").pointer(&tree, field, Some("string")), "null seen: a pointer unless made plain");
    }

    fn innermost_ty(ty: &Ty) -> &Ty {
        jsontypes::innermost(ty)
    }

    #[test]
    fn an_empty_object_has_nothing_to_generate() {
        assert_eq!(generate("{}", &[], &[]), "");
        let kept = generate(r#"{"a": {}}"#, &[("Root", "a", "struct{}")], &[]);
        assert_eq!(kept, "type Root struct {\n\tA A `json:\"a\"`\n}\n\ntype A struct{}\n");
        let map = generate(r#"{"a": {}, "b": [{}]}"#, &[("Root", "a", "map[string]any"), ("Root", "b", "any")], &[]);
        assert!(has(&map, "A map[string]any `json:\"a\"`") && has(&map, "B []any `json:\"b\"`"), "{map}");
        assert!(!map.contains("struct{}"), "{map}");
        assert!(generate(r#"{"a": {}}"#, &[], &[]).contains("A ? "));
        let tree = parse(r#"{"a": {}}"#).unwrap();
        let field = &tree.objects[tree.root].fields[0];
        let options = Go::new("").choices(&tree, &field.node.ty);
        assert_eq!(options.last(), Some(&"struct{}"));
        assert!(!Go::new("").pointer(&tree, field, None));
    }

    #[test]
    fn existing_names_are_found_and_refused() {
        let existing = "package p\n\nimport (\n\t\"fmt\"\n\tyaml \"gopkg.in/yaml.v3\"\n\t\"github.com/x/y/v2\"\n)\n\n\
            // Comment {\ntype A struct {\n\tB int\n}\n\ntype (\n\tC int\n\tD struct{ E int }\n)\n\nvar F, G = 1, 2\n\n\
            const (\n\tH = 1\n)\n\nfunc I() {\n\ttype J int\n}\n\nfunc (a A) K() {}\n";
        let defined = Go::new("").defined(existing);
        let mut found: Vec<&str> = defined.iter().map(String::as_str).collect();
        found.sort();
        assert_eq!(found, ["A", "C", "D", "F", "G", "H", "I", "fmt", "y", "yaml"]);
        assert_eq!(Go::new("").name_error("A", &defined), Some("Already defined in this file"));
        assert_eq!(Go::new("").name_error("json", &defined), Some("Clashes with a type the generated code uses"));
        for bad in ["", "9a", "a b", "type", "_"] {
            assert_eq!(Go::new("").name_error(bad, &defined), Some("Not a valid Go type name"), "{bad:?}");
        }
        assert_eq!(Go::new("").name_error("Item", &defined), None);
        assert_eq!(Go::new("").name_error("名前", &defined), None);
    }

    fn edit(text: &str, caret: &str, code: &str) -> String {
        let at = text.find(caret).unwrap_or_else(|| panic!("{caret}"));
        go_edit(text, at, code)
    }

    const RAW: &str = "type T struct {\n\tR json.RawMessage `json:\"r\"`\n}\n";
    const PLAIN_CODE: &str = "type T struct {\n\tN int64 `json:\"n\"`\n}\n";

    fn builds(dir: &Path, src: &str) {
        let diff = gofmt_diff(dir, "main.go", src);
        assert!(diff.is_empty(), "{diff}\n{src}");
        std::fs::write(dir.join("go.mod"), "module x\n\ngo 1.21\n").unwrap();
        let out = go(dir, &["build", "-o", "built.exe", "."]);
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
        let appended = go_edit(&at_end, at_end.len(), RAW);
        builds(d, &appended);
        assert!(appended.ends_with("}\n"), "{appended}");
        builds(d, &go_edit(&base, base.len(), RAW));
        let unterminated = base.trim_end().to_owned();
        builds(d, &go_edit(&unterminated, unterminated.len(), RAW));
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
            let result = go_edit(src, 0, RAW);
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
            let end = go_edit(src, src.len(), RAW);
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
        let types = go_edit(head, head.len(), &code);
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
            let code =
                generate(s, &[("Z", "w", "any"), ("O", "a", "any"), ("Root", "x", "any"), ("Root", "y", "any")], &[]);
            let diff = gofmt_diff(dir.path(), "t.go", &format!("package p\n\n{code}"));
            assert!(diff.is_empty(), "{diff}\n{code}");
        }
    }

    fn two_edits(text: &str, caret: &str, code: &str) -> Vec<(Range<usize>, String)> {
        Go::new(text).edit(text, text.find(caret).unwrap(), code)
    }

    #[test]
    fn the_block_never_lands_inside_a_string_a_comment_or_an_expression() {
        if !have("go") || !have("gofmt") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let raw = "package p\n\nvar s = `{\n  \"n\": 1\n}`\n\nvar _ = s\n";
        for caret in ["s = `", "\"n\"", "}`"] {
            let out = go_edit(raw, raw.find(caret).unwrap(), PLAIN_CODE);
            assert!(out.contains("}`\n\ntype T struct {\n\tN int64 `json:\"n\"`\n}\n\nvar _ = s"), "{caret}\n{out}");
            builds(d, &out);
        }
        let cases = [
            ("package p\n\nconst s = \"a\" +\n\t\"b\"\n\nvar _ = s\n", "const"),
            ("package p\n\nconst s = \"a\" +\n\t\"b\" +\n\t\"c\"\n\nvar _ = s\n", "\"b\""),
            ("package p\n\nvar x = 1 /* a\nb */\n\nvar _ = x\n", "var x"),
            ("package p\n\nvar x = 1 /* a\nb */\n\nvar _ = x\n", "b */"),
        ];
        for (src, caret) in cases {
            let out = go_edit(src, src.find(caret).unwrap(), PLAIN_CODE);
            assert!(out.contains("\n\ntype T struct {\n\tN int64 `json:\"n\"`\n}\n\nvar _ = "), "{out}");
            builds(d, &out);
        }
    }

    #[test]
    fn the_import_and_the_block_are_two_edits_and_the_text_between_stays() {
        let src = "package p\n\nimport (\n\t\"fmt\"\n)\n\nfunc a() {\n\tfmt.Println(1)\n}\n\nfunc b() {\n\tfmt.Println(2)\n}\n";
        let edits = two_edits(src, "Println(2)", RAW);
        assert_eq!(edits.len(), 2);
        assert!(edits.iter().all(|(r, _)| r.is_empty()));
        assert!(edits[0].0.end < src.find("func a").unwrap() && edits[1].0.start > src.find("func b").unwrap());
        let mut out = src.to_owned();
        for (r, add) in edits.iter().rev() {
            out.replace_range(r.clone(), add);
        }
        let between = "func a() {\n\tfmt.Println(1)\n}\n\nfunc b() {\n\tfmt.Println(2)\n}\n\ntype T struct";
        assert!(out.contains(between), "{out}");
        let at_package = "package p\n";
        assert_eq!(Go::new(at_package).edit(at_package, 0, RAW).len(), 1, "one place: one edit");
    }

    #[test]
    fn encoding_json_is_used_under_the_name_the_file_allows() {
        if !have("go") || !have("gofmt") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let cases = [
            ("package p\n\nimport \"fmt\"\n\nvar json = fmt.Sprint(1)\n", "var json", "stdjson", true),
            (
                "package p\n\nimport (\n\t\"fmt\"\n\tjson \"strings\"\n)\n\nvar _ = fmt.Sprint(json.ToUpper(\"\"))\n",
                "var _",
                "stdjson",
                true,
            ),
            ("package p\n\nimport enc \"encoding/json\"\n\nvar _ = enc.Valid\n", "var _", "enc", false),
            (
                "package p\n\nimport (\"fmt\"; \"encoding/json\")\n\nvar _ = fmt.Sprint(json.Valid)\n",
                "var _",
                "json",
                false,
            ),
            (
                "package p\n\nimport (\n\t_ \"encoding/json\"\n\t\"fmt\"\n)\n\nvar _ = fmt.Sprint\n",
                "var _",
                "json",
                true,
            ),
            ("package p\n\nfunc json() {}\n", "func json", "stdjson", true),
        ];
        for (src, caret, name, adds) in cases {
            let go = Go::new(src);
            assert_eq!(go.json, name, "{src}");
            let picks = Picks { choice: [((0, 0), "json.RawMessage".to_owned())].into(), plain: Default::default() };
            let code = go.render_with(&parse(r#"{"r": null}"#).unwrap(), &["Root".to_owned()], false, &picks);
            assert!(code.contains(&format!("{name}.RawMessage")), "{code}");
            let out = go_edit(src, src.find(caret).unwrap(), &code);
            let count = |t: &str| t.matches("\"encoding/json\"").count();
            assert_eq!(count(&out), count(src) + usize::from(adds), "{out}");
            if !src.contains("; ") {
                builds(d, &out);
            }
        }
    }

    #[test]
    fn a_comment_above_an_import_keeps_its_place() {
        let src = "package p\n\nimport (\n\t\"bytes\"\n\t// Registers the pprof handlers.\n\t_ \"net/http/pprof\"\n)\n\nvar _ = 1\n";
        let out = go_edit(src, src.find("var _").unwrap(), RAW);
        assert!(
            out.contains("\t\"bytes\"\n\t\"encoding/json\"\n\t// Registers the pprof handlers.\n\t_ \"net"),
            "{out}"
        );
    }

    #[test]
    fn collisions_are_listed_and_names_that_are_not_ours_are_refused() {
        let tree = parse(r#"{"user_id": 1, "userId": 2, "UserID": 3}"#).unwrap();
        let notes = Go::new("").notes(&tree, &["Root".to_owned()]);
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(notes[0].0, "Root: user_id = UserID, userId = UserID2");
        let tree = parse(r#"{"a":1,"A":2,"A2":3}"#).unwrap();
        let notes = Go::new("").notes(&tree, &["Root".to_owned()]);
        let said: Vec<&str> = notes.iter().map(|n| n.0.as_str()).collect();
        assert_eq!(said, ["Root: a = A, A = A2", "Root: A = A2, A2 = A22"]);
        let go = Go::new("");
        for name in ["error", "int", "init", "nil", "true", "len", "byte", "any", "string"] {
            assert_eq!(go.name_error(name, &HashSet::new()), Some("Clashes with a predeclared Go name"), "{name}");
        }
        assert_eq!(go.name_error("main", &HashSet::new()), None);
    }

    #[test]
    fn a_letter_whose_capital_is_not_one_letter_stays() {
        assert_eq!(field_name("ßeta"), "Xßeta");
        for key in ["ßeta", "ΐ", "ǆx", "ŉ", "ﬁx", "ǰ", "ǅ"] {
            let name = field_name(key);
            assert!(UPPER.is_match(&name) && TYPE_NAME.is_match(&name), "{key} gives {name}");
        }
    }

    #[test]
    fn comments_and_indented_keywords_are_not_code() {
        if !have("go") || !have("gofmt") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let at = |src: &str, caret: &str| go_edit(src, src.find(caret).unwrap(), RAW);
        let commented = "package p\n\nimport (\n\t// \"encoding/json\"\n\t\"fmt\" // faster than \"encoding/json\"\n)\n\nvar _ = fmt.Sprint\n";
        let out = at(commented, "var _");
        assert_eq!(out.matches("\n\t\"encoding/json\"\n").count(), 1, "{out}");
        builds(d, &out);
        let only_comment = "package p\n\nimport (\n\t// Standard library.\n\n\t\"fmt\"\n)\n\nvar _ = fmt.Sprint\n";
        let out = at(only_comment, "var _");
        assert!(out.contains("\t\"encoding/json\"\n\t\"fmt\"\n)"), "{out}");
        builds(d, &out);
        let cont = "package p\n\nvar f =\n\tfunc() {}\n\nvar _ = f\n";
        let out = at(cont, "var f");
        assert!(out.contains("func() {}\n\ntype T struct"), "{out}");
    }

    #[test]
    fn an_empty_type_that_is_not_written_is_not_declared() {
        let tree = parse(r#"{"meta": {}}"#).unwrap();
        let go = Go::new("");
        let mut picks = Picks::default();
        let (root, meta) = (tree.root, 1 - tree.root);
        picks.choice.insert((root, 0), "map[string]any".to_owned());
        assert!(go.declares(&tree, &picks, root) && !go.declares(&tree, &picks, meta));
        picks.choice.insert((root, 0), "struct{}".to_owned());
        assert!(go.declares(&tree, &picks, meta));
    }

    #[test]
    fn an_import_ends_where_it_closes_and_a_comment_ends_where_it_closes() {
        let src = "package p\n\nimport \"fmt\"\n  var _ = fmt.Sprint\n";
        let lines = lines(src);
        let header = Header::of(src, &lines);
        assert_eq!(header.imports[0].1, src.find("  var").unwrap());
        assert_eq!(code_part("/* x */ \"encoding/json\" // y"), "  \"encoding/json\" ");
        assert_eq!(code_part("\"a // b\" /* c"), "\"a // b\" ");
        let commented = "package p\n\nimport (\n\t/* x */ \"encoding/json\"\n)\n";
        assert_eq!(json_import(commented), ("json".to_owned(), true));
    }

    #[test]
    fn negative_zero_and_huge_integers_are_floats_and_round_trip() {
        let sample = r#"{"z": -0, "h": 123456789012345678901234567890123456789012345678901, "b": -170141183460469231731687303715884105727, "u": 18446744073709551616}"#;
        let tree = parse(sample).unwrap();
        let kinds: Vec<&Ty> = tree.objects[tree.root].fields.iter().map(|f| &f.node.ty).collect();
        assert!(matches!(kinds[0], Ty::Float) && matches!(kinds[1], Ty::Float), "{kinds:?}");
        round_trip(sample, "Root", &[("Root", "b", "json.Number"), ("Root", "u", "json.Number")]);
    }

    #[test]
    fn names_that_fit_the_file_are_found_for_go() {
        let defined: HashSet<String> = ["Root".to_owned(), "Item".to_owned()].into();
        let tree = parse(r#"{"item": {"a": 1}, "items": [{"b": 1}]}"#).unwrap();
        let go = Go::new("");
        let names = jsontypes::fit_names(&go, &defined, tree.objects.iter().map(|o| &o.name));
        assert!(names.iter().all(|n| go.name_error(n, &defined).is_none()), "{names:?}");
    }
}
