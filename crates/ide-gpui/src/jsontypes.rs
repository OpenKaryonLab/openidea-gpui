//! Sample JSON to a tree of types, for the generators that turn a pasted sample into declarations (Rust structs
//! today). The reader keeps what a typed language needs and a JSON library drops: the order of the keys, a duplicate
//! key (the last value wins, the field is flagged), integers beyond `u64` as their text, and the line and column of
//! a syntax error. Nothing here knows a target language; [`Lang`] is what one provides to the dialog.

use std::collections::HashMap;

/// A syntax error of the sample, or a sample that is not an object or an array of objects; `line` and `column`
/// count from 1.
#[derive(Clone, Debug, PartialEq)]
pub struct JsonError {
    pub message: String,
    pub line: usize,
    pub column: usize,
}

impl std::fmt::Display for JsonError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (line {}, column {})", self.message, self.line, self.column)
    }
}

/// Why a value has no type of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// Only `null` was seen.
    Null,
    EmptyList,
    /// Values of different kinds under one key.
    Mixed,
    /// The key appears twice in one object.
    DuplicateKey,
    /// An object without a field: its type is a guess.
    EmptyObject,
    /// An integer beyond `u64`: few readers keep it exact.
    BigInteger,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ty {
    Bool,
    /// Fits `i64`.
    Int,
    /// Above `i64::MAX`, up to `u64::MAX`; the text of the first such number.
    Uint(String),
    /// Beyond `u64` and within `i128`, or integers of both kinds above; the text of the first such number.
    Big(String),
    Float,
    Str,
    Unknown(Why),
    /// An index into [`Tree::objects`].
    Object(usize),
    List(Box<Node>),
}

/// A type and whether `null` was seen where it stands.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub ty: Ty,
    pub nullable: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    /// The key as written.
    pub key: String,
    pub node: Node,
    /// Missing from some of the objects merged into this one.
    pub optional: bool,
    pub duplicate: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Object {
    /// The suggested type name, PascalCase from the key it is under.
    pub name: String,
    pub fields: Vec<Field>,
}

/// A place the sample does not decide the type of, by its path (`items[].price`).
#[derive(Clone, Debug, PartialEq)]
pub struct Flag {
    pub path: String,
    pub why: Why,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tree {
    pub objects: Vec<Object>,
    pub root: usize,
    pub flags: Vec<Flag>,
}

/// What a target language gives the dialog.
pub trait Lang {
    /// The grammar of the preview.
    fn syntax(&self) -> &'static str;
    /// The one checkbox of the language's output (Rust: serde derives), with the reason it is disabled.
    fn option(&self) -> Option<Choice>;
    /// The names the file already has at its top level (definitions and imports), collected once.
    fn defined(&self, existing: &str) -> std::collections::HashSet<String>;
    /// Why `name` cannot be a type name next to the names `defined` found.
    fn name_error(&self, name: &str, defined: &std::collections::HashSet<String>) -> Option<&'static str>;
    /// The declarations of `tree`, the types named `names` (by index into `tree.objects`).
    fn render(&self, tree: &Tree, names: &[String], option: bool) -> String;
    /// The title of the dialog.
    fn title(&self) -> &'static str {
        "Paste JSON as Structs"
    }
    /// Whether the sample starts as the clipboard's text; otherwise as the selection, when that is JSON.
    fn reads_clipboard(&self) -> bool {
        true
    }
    /// The types a field whose innermost type is `ty` can be given when the sample does not settle it; the field
    /// has to be given one before Insert. Empty: nothing to settle.
    fn choices(&self, _tree: &Tree, _ty: &Ty) -> &'static [&'static str] {
        &[]
    }
    /// Whether the field would be an optional value of its own kind (a pointer) that the user may make plain.
    fn pointer(&self, _tree: &Tree, _field: &Field, _choice: Option<&str>) -> bool {
        false
    }
    /// [`Lang::render`] with what the user settled on top of the names.
    fn render_with(&self, tree: &Tree, names: &[String], option: bool, _picks: &Picks) -> String {
        self.render(tree, names, option)
    }
    /// What to insert into `text` to add `block` for a caret at `caret`: byte ranges of `text` (ascending, not
    /// overlapping) and their replacements. The text between them stays as it is.
    fn edit(&self, text: &str, caret: usize, block: &str) -> Vec<(std::ops::Range<usize>, String)> {
        let (at, add) = insertion(text, caret, block);
        vec![(at..at, add)]
    }
    /// Remarks about the tree that are not a type (names that collide): what they are about, and the message.
    fn notes(&self, _tree: &Tree, _names: &[String]) -> Vec<(String, &'static str)> {
        Vec::new()
    }
    /// Whether `render_with` writes a declaration for the type `object`.
    fn declares(&self, _tree: &Tree, _picks: &Picks, _object: usize) -> bool {
        true
    }
    /// Whether the checkbox of `option` starts ticked.
    fn option_default(&self) -> bool {
        true
    }
}

/// What the user settled for fields, by `(object, field)` index into the tree: the type picked for a field the
/// sample leaves open, and the fields to keep as plain values.
#[derive(Clone, Debug, Default)]
pub struct Picks {
    pub choice: HashMap<(usize, usize), String>,
    pub plain: std::collections::HashSet<(usize, usize)>,
}

/// The type under the lists of `ty`.
pub fn innermost(ty: &Ty) -> &Ty {
    match ty {
        Ty::List(item) => innermost(&item.ty),
        _ => ty,
    }
}

pub struct Choice {
    pub label: &'static str,
    pub disabled: Option<&'static str>,
}

enum Value {
    Null,
    Bool,
    Int,
    Uint(String),
    Big(String),
    Float(bool),
    Str,
    Arr(Vec<Value>),
    Obj(Vec<(String, Value, bool)>),
}

struct Parser<'a> {
    text: &'a str,
    b: &'a [u8],
    i: usize,
}

impl Parser<'_> {
    fn err<T>(&self, at: usize, message: &str) -> Result<T, JsonError> {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        Err(position(self.text, at, message))
    }

    fn ws(&mut self) {
        while matches!(self.b.get(self.i), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, JsonError> {
        if depth > 200 {
            return self.err(self.i, "Nesting is too deep");
        }
        self.ws();
        match self.b.get(self.i) {
            None => self.err(self.i, "Unexpected end of the text"),
            Some(b'{') => self.object(depth),
            Some(b'[') => self.array(depth),
            Some(b'"') => self.string().map(|_| Value::Str),
            Some(b't') => self.word("true", Value::Bool),
            Some(b'f') => self.word("false", Value::Bool),
            Some(b'n') => self.word("null", Value::Null),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(_) => self.err(self.i, "Unexpected character"),
        }
    }

    fn word(&mut self, word: &str, value: Value) -> Result<Value, JsonError> {
        if self.text[self.i..].starts_with(word) {
            self.i += word.len();
            Ok(value)
        } else {
            self.err(self.i, "Unexpected character")
        }
    }

    fn object(&mut self, depth: usize) -> Result<Value, JsonError> {
        self.i += 1;
        let mut fields: Vec<(String, Value, bool)> = Vec::new();
        let mut seen: HashMap<String, usize> = HashMap::new();
        self.ws();
        if self.b.get(self.i) == Some(&b'}') {
            self.i += 1;
            return Ok(Value::Obj(fields));
        }
        loop {
            self.ws();
            if self.b.get(self.i) != Some(&b'"') {
                return self.err(self.i, "Expected a string key");
            }
            let key = self.string()?;
            self.ws();
            if self.b.get(self.i) != Some(&b':') {
                return self.err(self.i, "Expected ':'");
            }
            self.i += 1;
            let value = self.value(depth + 1)?;
            match seen.get(&key) {
                Some(&at) => {
                    fields[at].1 = value;
                    fields[at].2 = true;
                }
                None => {
                    seen.insert(key.clone(), fields.len());
                    fields.push((key, value, false));
                }
            }
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b'}') => {
                    self.i += 1;
                    return Ok(Value::Obj(fields));
                }
                _ => return self.err(self.i, "Expected ',' or '}'"),
            }
        }
    }

    fn array(&mut self, depth: usize) -> Result<Value, JsonError> {
        self.i += 1;
        let mut items = Vec::new();
        self.ws();
        if self.b.get(self.i) == Some(&b']') {
            self.i += 1;
            return Ok(Value::Arr(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.ws();
            match self.b.get(self.i) {
                Some(b',') => self.i += 1,
                Some(b']') => {
                    self.i += 1;
                    return Ok(Value::Arr(items));
                }
                _ => return self.err(self.i, "Expected ',' or ']'"),
            }
        }
    }

    fn hex4(&mut self, at: usize) -> Result<u32, JsonError> {
        let digits = self.text.get(self.i..self.i + 4).filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit()));
        let Some(digits) = digits else { return self.err(at, "Invalid \\u escape") };
        self.i += 4;
        Ok(u32::from_str_radix(digits, 16).unwrap_or(0))
    }

    fn string(&mut self) -> Result<String, JsonError> {
        let start = self.i;
        self.i += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.text[self.i..].chars().next() else { return self.err(start, "Unterminated string") };
            self.i += c.len_utf8();
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let at = self.i - 1;
                    let Some(e) = self.text[self.i..].chars().next() else {
                        return self.err(start, "Unterminated string");
                    };
                    self.i += e.len_utf8();
                    match e {
                        '"' | '\\' | '/' => out.push(e),
                        'b' => out.push('\u{8}'),
                        'f' => out.push('\u{c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let hi = self.hex4(at)?;
                            let ch = if (0xD800..0xDC00).contains(&hi) {
                                if !self.text[self.i..].starts_with("\\u") {
                                    return self.err(at, "Unpaired surrogate");
                                }
                                self.i += 2;
                                let lo = self.hex4(at)?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return self.err(at, "Unpaired surrogate");
                                }
                                char::from_u32(0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00))
                            } else {
                                char::from_u32(hi)
                            };
                            match ch {
                                Some(ch) => out.push(ch),
                                None => return self.err(at, "Unpaired surrogate"),
                            }
                        }
                        _ => return self.err(at, "Invalid escape"),
                    }
                }
                c if c < ' ' => return self.err(self.i - 1, "Control character in a string"),
                c => out.push(c),
            }
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.i;
        while self.b.get(self.i).is_some_and(u8::is_ascii_digit) {
            self.i += 1;
        }
        self.i - start
    }

    fn number(&mut self) -> Result<Value, JsonError> {
        let start = self.i;
        if self.b[self.i] == b'-' {
            self.i += 1;
        }
        match self.b.get(self.i) {
            Some(b'0') => self.i += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return self.err(self.i, "Invalid number"),
        }
        let mut float = false;
        if self.b.get(self.i) == Some(&b'.') {
            self.i += 1;
            float = true;
            if self.digits() == 0 {
                return self.err(self.i, "Invalid number");
            }
        }
        if matches!(self.b.get(self.i), Some(b'e' | b'E')) {
            self.i += 1;
            float = true;
            if matches!(self.b.get(self.i), Some(b'+' | b'-')) {
                self.i += 1;
            }
            if self.digits() == 0 {
                return self.err(self.i, "Invalid number");
            }
        }
        let text = &self.text[start..self.i];
        Ok(if float || text == "-0" {
            Value::Float(false)
        } else if text.parse::<i64>().is_ok() {
            Value::Int
        } else if text.parse::<u64>().is_ok() {
            Value::Uint(text.to_owned())
        } else if text.parse::<i128>().is_ok() {
            Value::Big(text.to_owned())
        } else {
            Value::Float(true)
        })
    }
}

fn position(text: &str, at: usize, message: &str) -> JsonError {
    let before = &text[..at];
    JsonError {
        message: message.to_owned(),
        line: before.matches('\n').count() + 1,
        column: before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1,
    }
}

#[derive(Clone, Debug)]
enum Shape {
    Null,
    Bool,
    Int,
    Uint(String),
    Big(String),
    Float(bool),
    Str,
    Mixed,
    List(Option<Box<Slot>>),
    Obj(Vec<FieldShape>),
}

#[derive(Clone, Debug)]
struct Slot {
    shape: Shape,
    nullable: bool,
}

#[derive(Clone, Debug)]
struct FieldShape {
    key: String,
    slot: Slot,
    optional: bool,
    duplicate: bool,
}

fn slot(value: &Value) -> Slot {
    let shape = match value {
        Value::Null => return Slot { shape: Shape::Null, nullable: true },
        Value::Bool => Shape::Bool,
        Value::Int => Shape::Int,
        Value::Uint(t) => Shape::Uint(t.clone()),
        Value::Big(t) => Shape::Big(t.clone()),
        Value::Float(huge) => Shape::Float(*huge),
        Value::Str => Shape::Str,
        Value::Arr(items) => {
            let merged = items.iter().map(slot).reduce(merge_slot);
            Shape::List(merged.map(Box::new))
        }
        Value::Obj(fields) => Shape::Obj(
            fields
                .iter()
                .map(|(key, v, duplicate)| FieldShape {
                    key: key.clone(),
                    slot: slot(v),
                    optional: false,
                    duplicate: *duplicate,
                })
                .collect(),
        ),
    };
    Slot { shape, nullable: false }
}

fn merge_slot(a: Slot, b: Slot) -> Slot {
    Slot { shape: merge(a.shape, b.shape), nullable: a.nullable || b.nullable }
}

fn merge(a: Shape, b: Shape) -> Shape {
    use Shape::*;
    match (a, b) {
        (Null, x) | (x, Null) => x,
        (Mixed, _) | (_, Mixed) => Mixed,
        (Bool, Bool) => Bool,
        (Str, Str) => Str,
        (Int, Int) => Int,
        (Float(a), Float(b)) => Float(a || b),
        (Uint(a), Uint(_)) => Uint(a),
        (Big(a), Big(_)) => Big(a),
        (Big(t), Int) | (Int, Big(t)) | (Big(t), Uint(_)) | (Uint(_), Big(t)) | (Int, Uint(t)) | (Uint(t), Int) => {
            Big(t)
        }
        (Float(huge), Int | Uint(_) | Big(_)) | (Int | Uint(_) | Big(_), Float(huge)) => Float(huge),
        (List(a), List(b)) => List(match (a, b) {
            (None, x) | (x, None) => x,
            (Some(a), Some(b)) => Some(Box::new(merge_slot(*a, *b))),
        }),
        (Obj(a), Obj(b)) => Obj(merge_fields(a, b)),
        _ => Mixed,
    }
}

fn merge_fields(a: Vec<FieldShape>, b: Vec<FieldShape>) -> Vec<FieldShape> {
    let mut index: HashMap<String, usize> = b.iter().enumerate().map(|(i, g)| (g.key.clone(), i)).collect();
    let mut b: Vec<Option<FieldShape>> = b.into_iter().map(Some).collect();
    let mut out = Vec::with_capacity(a.len());
    for mut f in a {
        match index.remove(&f.key).and_then(|i| b[i].take()) {
            Some(g) => {
                f.slot = merge_slot(f.slot, g.slot);
                f.optional |= g.optional;
                f.duplicate |= g.duplicate;
            }
            None => f.optional = true,
        }
        out.push(f);
    }
    out.extend(b.into_iter().flatten().map(|mut g| {
        g.optional = true;
        g
    }));
    out
}

/// `shipping_address` and `shippingAddress` and `shipping address` all give `ShippingAddress`.
pub fn pascal(key: &str) -> String {
    let mut out = String::new();
    let mut up = true;
    for c in key.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(if up { c.to_ascii_uppercase() } else { c });
            up = false;
        } else {
            up = true;
        }
    }
    if out.is_empty() {
        out.push_str("Data");
    } else if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'T');
    }
    out
}

/// Words that end in `s` but are no plurals, besides `-ss`, `-us` and `-sis`.
const NOT_PLURAL: [&str; 32] = [
    "alias",
    "ans",
    "atlas",
    "axios",
    "axis",
    "bias",
    "canvas",
    "chaos",
    "cls",
    "cosmos",
    "debris",
    "dns",
    "gas",
    "has",
    "his",
    "https",
    "iris",
    "kubernetes",
    "lens",
    "news",
    "pos",
    "postgres",
    "redis",
    "series",
    "species",
    "sys",
    "this",
    "tls",
    "yes",
    "census",
    "corpus",
    "campus",
];

/// Plurals of words that end in `e` where the ending alone says otherwise.
const KEEP_E: [&str; 15] = [
    "brownies",
    "caches",
    "calories",
    "cookies",
    "dies",
    "genies",
    "headaches",
    "lies",
    "movies",
    "niches",
    "pies",
    "rookies",
    "selfies",
    "ties",
    "zombies",
];

const CUT_ES: [&str; 22] = [
    "aliases", "atlases", "biases", "bonuses", "buses", "campuses", "canvases", "censuses", "corpuses", "focuses",
    "gases", "lenses", "nexuses", "radiuses", "statuses", "viruses", "echoes", "heroes", "potatoes", "tomatoes",
    "vetoes", "zeroes",
];

/// The name of a list's item type from the list's own: `Addresses` gives `Address`, `Items` `Item`.
pub fn singular(name: &str) -> String {
    // The last word of the name decides: `userAddresses`, `cache_entries`.
    let word = name.rfind('_').map_or(0, |i| i + 1).max(name.rfind(|c: char| c.is_uppercase()).unwrap_or(0));
    let (head, word) = name.split_at(word);
    let lower = word.to_lowercase();
    if lower.len() < 3 && name.len() > 2 && word.ends_with('s') && !name.ends_with("ss") && !name.ends_with("us") {
        // `IDs`
        return name[..name.len() - 1].to_owned();
    }
    if lower.len() < 3
        || ["ss", "us", "sis"].iter().any(|s| lower.ends_with(s))
        || NOT_PLURAL.contains(&lower.as_str())
        || lower.len() != word.len()
    {
        return name.to_owned();
    }
    let is = |words: &[&str]| words.contains(&lower.as_str());
    let ends = |ends: &[&str]| ends.iter().any(|s| lower.ends_with(s));
    let (cut, add) = if is(&KEEP_E) {
        (1, "")
    } else if ends(&["ies"]) {
        (3, "y")
    } else if is(&["analyses", "crises", "diagnoses", "hypotheses", "parentheses", "synopses", "syntheses", "theses"]) {
        (2, "is")
    } else if is(&["indices", "vertices"]) {
        (4, "ex")
    } else if is(&["matrices"]) {
        (3, "x")
    } else if is(&["quizzes"]) {
        (3, "")
    } else if ends(&["sses", "shes", "ches", "xes"]) || is(&CUT_ES) {
        (2, "")
    } else if is(&["calves", "halves", "leaves", "loaves", "shelves", "thieves", "wolves"]) {
        (3, "f")
    } else if is(&["knives", "lives", "wives"]) {
        (3, "fe")
    } else if ends(&["s"]) {
        (1, "")
    } else {
        (0, "")
    };
    format!("{head}{}{add}", &word[..word.len() - cut])
}

/// More types than this is a sample that is data (an object keyed by id), not a shape.
pub const MAX_TYPES: usize = 200;

struct Builder {
    objects: Vec<Object>,
    flags: Vec<Flag>,
    overflow: bool,
}

impl Builder {
    fn flag(&mut self, path: &str, why: Why) {
        self.flags.push(Flag { path: path.to_owned(), why });
    }

    fn node(&mut self, slot: &Slot, name: &str, path: &str) -> Node {
        let ty = match &slot.shape {
            Shape::Null => {
                self.flag(path, Why::Null);
                Ty::Unknown(Why::Null)
            }
            Shape::Mixed => {
                self.flag(path, Why::Mixed);
                Ty::Unknown(Why::Mixed)
            }
            Shape::Bool => Ty::Bool,
            Shape::Int => Ty::Int,
            Shape::Uint(t) => Ty::Uint(t.clone()),
            Shape::Big(t) => {
                self.flag(path, Why::BigInteger);
                Ty::Big(t.clone())
            }
            Shape::Float(huge) => {
                if *huge {
                    self.flag(path, Why::BigInteger);
                }
                Ty::Float
            }
            Shape::Str => Ty::Str,
            Shape::List(None) => {
                self.flag(path, Why::EmptyList);
                Ty::List(Box::new(Node { ty: Ty::Unknown(Why::EmptyList), nullable: false }))
            }
            Shape::List(Some(item)) => Ty::List(Box::new(self.node(item, &singular(name), &format!("{path}[]")))),
            Shape::Obj(fields) => Ty::Object(self.object(fields, name, path, false)),
        };
        Node { ty, nullable: slot.nullable }
    }

    fn object(&mut self, fields: &[FieldShape], name: &str, path: &str, root: bool) -> usize {
        let mut out = Vec::with_capacity(fields.len());
        for f in fields {
            let at = if path.is_empty() { f.key.clone() } else { format!("{path}.{}", f.key) };
            if f.duplicate {
                self.flag(&at, Why::DuplicateKey);
            }
            let node = self.node(&f.slot, &pascal(&f.key), &at);
            out.push(Field { key: f.key.clone(), node, optional: f.optional, duplicate: f.duplicate });
        }
        if fields.is_empty() && !root {
            self.flag(path, Why::EmptyObject);
        }
        // The same name and shape is one type; the same name and another shape gets the next number.
        for n in 1.. {
            let candidate = if n == 1 { name.to_owned() } else { format!("{name}{n}") };
            if !root && candidate == "Root" {
                continue;
            }
            match self.objects.iter().position(|o| o.name == candidate) {
                Some(i) if same_fields(&self.objects[i].fields, &out) => return i,
                Some(_) => {}
                None if self.objects.len() >= MAX_TYPES => {
                    self.overflow = true;
                    return 0;
                }
                None => {
                    self.objects.push(Object { name: candidate, fields: out });
                    return self.objects.len() - 1;
                }
            }
        }
        unreachable!()
    }
}

/// Whether two field lists are one shape: the sample text kept in `Uint` and `Big` does not tell shapes apart.
fn same_fields(a: &[Field], b: &[Field]) -> bool {
    fn same(a: &Node, b: &Node) -> bool {
        a.nullable == b.nullable
            && match (&a.ty, &b.ty) {
                (Ty::Uint(_), Ty::Uint(_)) | (Ty::Big(_), Ty::Big(_)) => true,
                (Ty::List(a), Ty::List(b)) => same(a, b),
                (a, b) => a == b,
            }
    }
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a.key == b.key && a.optional == b.optional && a.duplicate == b.duplicate && same(&a.node, &b.node)
        })
}

/// The types of the sample: an object, or an array of objects merged into one type named `Root`.
pub fn parse(text: &str) -> Result<Tree, JsonError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut p = Parser { text, b: text.as_bytes(), i: 0 };
    let value = p.value(0)?;
    p.ws();
    if p.i < text.len() {
        return p.err(p.i, "Unexpected data after the JSON value");
    }
    let start = text.len() - text.trim_start().len();
    let bad = || position(text, start, "The sample must be an object or an array of objects");
    let shape = match &value {
        Value::Obj(_) => slot(&value).shape,
        Value::Arr(items) if !items.is_empty() && items.iter().all(|v| matches!(v, Value::Obj(_))) => {
            items.iter().map(slot).reduce(merge_slot).map(|s| s.shape).ok_or_else(bad)?
        }
        _ => return Err(bad()),
    };
    let Shape::Obj(fields) = shape else { return Err(bad()) };
    let mut b = Builder { objects: Vec::new(), flags: Vec::new(), overflow: false };
    let root = b.object(&fields, "Root", "", true);
    if b.overflow {
        return Err(position(text, start, &format!("The sample has more than {MAX_TYPES} different types")));
    }
    Ok(Tree { objects: b.objects, root, flags: b.flags })
}

/// The objects of `tree` reachable from `ty`, in field order.
pub fn children(ty: &Ty) -> Vec<usize> {
    match ty {
        Ty::Object(i) => vec![*i],
        Ty::List(n) => children(&n.ty),
        _ => Vec::new(),
    }
}

/// The objects of `tree`, the root first, each before the ones it uses.
pub fn order(tree: &Tree) -> Vec<usize> {
    fn walk(tree: &Tree, i: usize, out: &mut Vec<usize>) {
        if out.contains(&i) {
            return;
        }
        out.push(i);
        for f in &tree.objects[i].fields {
            for c in children(&f.node.ty) {
                walk(tree, c, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(tree, tree.root, &mut out);
    out
}

/// The suggested names, each with `Type` (and a number) added when `lang` would reject it, so that the dialog
/// does not open with an error (a key `self` is the type `Self`).
pub fn fit_names<'a>(
    lang: &dyn Lang,
    defined: &std::collections::HashSet<String>,
    suggested: impl IntoIterator<Item = &'a String>,
) -> Vec<String> {
    let suggested: Vec<&String> = suggested.into_iter().collect();
    let mut taken: std::collections::HashSet<String> = suggested.iter().map(|s| (*s).clone()).collect();
    suggested
        .into_iter()
        .map(|s| {
            let mut name = s.clone();
            for n in 1.. {
                if lang.name_error(&name, defined).is_none() && (n == 1 || !taken.contains(&name)) {
                    break;
                }
                name = if n == 1 { format!("{s}Type") } else { format!("{s}Type{n}") };
            }
            taken.insert(name.clone());
            name
        })
        .collect()
}

/// The names to give the types after the sample is read again: an edited name stays with the type it was edited
/// on, found by its suggested name; the others take their new suggestion.
pub fn keep_renames(old_suggested: &[String], old_names: &[String], new_suggested: &[String]) -> Vec<String> {
    new_suggested
        .iter()
        .map(|s| {
            let kept = old_suggested.iter().zip(old_names).find(|(o, n)| *o == s && *n != s);
            kept.map_or_else(|| s.clone(), |(_, n)| n.clone())
        })
        .collect()
}

/// Whether a token (a raw string, a prefix `b` or `c` of one) may start at `i`: no word byte before it.
fn starts_token(b: &[u8], i: usize) -> bool {
    i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_')
}

enum Ev {
    /// A byte of code, and the bracket depth before it.
    Code { i: usize, byte: u8, depth: i32 },
    /// A comment, string or char literal.
    Skip { start: usize, end: usize },
}

/// Walks the code of `text` (Rust-like: `//` and nested `/* */` comments, strings, raw strings, char literals
/// against lifetimes). `f` returns true to stop. The depth of `{}()[]` at the end is returned.
fn scan(text: &str, mut f: impl FnMut(Ev) -> bool) -> i32 {
    let b = text.as_bytes();
    let (mut i, mut depth) = (0, 0i32);
    while i < b.len() {
        let skipped = match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => Some(text[i..].find('\n').map_or(b.len(), |n| i + n)),
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let (mut open, mut j) = (1, i + 2);
                while j < b.len() && open > 0 {
                    if b[j..].starts_with(b"/*") {
                        open += 1;
                        j += 2;
                    } else if b[j..].starts_with(b"*/") {
                        open -= 1;
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                Some(j)
            }
            b'"' => {
                let mut j = i + 1;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                Some((j + 1).min(b.len()))
            }
            b'r' if starts_token(b, i - usize::from(i > 0 && matches!(b[i - 1], b'b' | b'c'))) => {
                let hashes = b[i + 1..].iter().take_while(|c| **c == b'#').count();
                (b.get(i + 1 + hashes) == Some(&b'"')).then(|| {
                    let close = format!("\"{}", "#".repeat(hashes));
                    text[i + 2 + hashes..].find(&close).map_or(b.len(), |n| i + 2 + hashes + n + close.len())
                })
            }
            b'\'' => {
                let rest = &text[i + 1..];
                let mut chars = rest.chars();
                match (chars.next(), chars.next()) {
                    (Some('\\'), _) => rest.get(2..).and_then(|r| r.find('\'')).map(|n| i + 4 + n),
                    (Some(c), Some('\'')) => Some(i + 1 + c.len_utf8() + 1),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(end) = skipped {
            if f(Ev::Skip { start: i, end }) {
                return depth;
            }
            i = end.max(i + 1);
            continue;
        }
        if f(Ev::Code { i, byte: b[i], depth }) {
            return depth;
        }
        match b[i] {
            b'{' | b'(' | b'[' => depth += 1,
            b'}' | b')' | b']' => depth = (depth - 1).max(0),
            _ => {}
        }
        i += 1;
    }
    depth
}

/// `text` with everything but the code at bracket depth 0 blanked (comments, strings, bodies, groups), so that
/// offsets stay the same.
pub fn top_level(text: &str) -> String {
    let mut out = vec![b' '; text.len()];
    for (o, t) in out.iter_mut().zip(text.bytes()) {
        if t == b'\n' {
            *o = t;
        }
    }
    scan(text, |ev| {
        if let Ev::Code { i, byte, depth: 0 } = ev {
            out[i] = byte;
        }
        false
    });
    String::from_utf8(out).unwrap_or_default()
}

/// Whether the item that `head` starts (attributes and comments first) is one that a `;` ends even when braces
/// come before it: `const X: u32 = if a { 1 } else { 2 };`, `use a::{b, c};`.
fn ends_at_semicolon(head: &str) -> bool {
    let mut s = head;
    loop {
        s = s.trim_start();
        if let Some(r) = s.strip_prefix("//") {
            s = r.split_once('\n').map_or("", |(_, t)| t);
        } else if let Some(r) = s.strip_prefix("/*") {
            s = r.split_once("*/").map_or("", |(_, t)| t);
        } else if s.starts_with("#[") || s.starts_with("#![") {
            s = s.find(']').map_or("", |n| &s[n + 1..]);
        } else {
            break;
        }
    }
    if let Some(r) = s.strip_prefix("pub") {
        s = r.trim_start();
        if s.starts_with('(') {
            s = s.find(')').map_or("", |n| &s[n + 1..]).trim_start();
        }
    }
    ["const", "static", "use", "type"].iter().any(|k| {
        s.strip_prefix(k).is_some_and(|r| {
            let r = r.trim_start();
            r.len() < s.len() - k.len() && !["fn ", "unsafe ", "async ", "extern "].iter().any(|f| r.starts_with(f))
        })
    })
}

/// A `///` or `/** */` comment: it belongs to the item that follows.
fn is_outer_doc(comment: &str) -> bool {
    (comment.starts_with("///") && !comment.starts_with("////"))
        || (comment.starts_with("/**") && !comment.starts_with("/***") && comment != "/**/")
}

/// The offset after the last inner attribute or inner doc comment (`#![..]`, `//!`, `/*! */`) of the file head,
/// or 0: nothing can go before it.
fn head_end(text: &str) -> usize {
    let eol = |i: usize| text[i..].find('\n').map_or(text.len(), |n| i + n + 1);
    let (mut end, mut attr) = (0, false);
    scan(text, |ev| match ev {
        Ev::Skip { start, end: e } if !attr => {
            let rest = &text[start..];
            if rest.starts_with("//!") || rest.starts_with("/*!") {
                end = eol(e);
            }
            !(rest.starts_with("//") || rest.starts_with("/*"))
        }
        Ev::Skip { .. } => false,
        Ev::Code { i, byte, depth } => {
            if attr {
                if byte == b']' && depth == 1 {
                    (attr, end) = (false, eol(i));
                }
                false
            } else if byte.is_ascii_whitespace() {
                false
            } else {
                attr = text[i..].starts_with("#![");
                !attr
            }
        }
    });
    end
}

/// Whether the line starting at `line_start` is at the top level, outside comments and strings, and the offset
/// after the line where the first top-level item closing on or after that line closes (or the end of the text).
fn item_end(text: &str, line_start: usize) -> (bool, usize) {
    let eol = |i: usize| text[i..].find('\n').map_or(text.len(), |n| i + n + 1);
    let (mut top, mut decided, mut last_end, mut end, mut started) = (false, false, 0, None, false);
    let depth = scan(text, |ev| match ev {
        Ev::Skip { start, end } => {
            started |= start < line_start && is_outer_doc(&text[start..end]);
            if !decided && start < line_start && end > line_start {
                decided = true;
            }
            false
        }
        Ev::Code { i, byte, depth } => {
            if !decided && i >= line_start {
                (decided, top) = (true, depth == 0 && !started);
            }
            started |= i < line_start && !byte.is_ascii_whitespace();
            let closes =
                byte == b';' && depth == 0 || byte == b'}' && depth == 1 && !ends_at_semicolon(&text[last_end..i]);
            if closes && i >= line_start {
                end = Some(eol(i));
                return true;
            }
            if closes {
                (last_end, started) = (i + 1, false);
            }
            false
        }
    });
    if !decided {
        top = depth == 0 && !started && line_start >= text.len();
    }
    (top, end.unwrap_or(text.len()))
}

/// Where a block of top-level declarations goes and what to insert: before the caret's line when that line is
/// blank and at the top level (not inside an `impl`, a comment or a string), else after the line where the
/// top-level item holding the caret closes. The text is the block with the blank lines that keep it apart.
pub fn insertion(text: &str, caret: usize, block: &str) -> (usize, String) {
    let mut caret = caret.min(text.len());
    while !text.is_char_boundary(caret) {
        caret -= 1;
    }
    let line_start = text[..caret].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[caret..].find('\n').map_or(text.len(), |i| caret + i);
    let (top, end) = item_end(text, line_start);
    let at = if top && text[line_start..line_end].trim().is_empty() { line_start } else { end };
    let at = at.max(head_end(text));
    (at, spaced(text, at, block))
}

/// `block` with the blank lines that keep it apart from the text around `at`.
pub fn spaced(text: &str, at: usize, block: &str) -> String {
    let head = &text[..at];
    let mut add = String::new();
    if at == text.len() && !text.is_empty() && !text.ends_with('\n') {
        add.push('\n');
    }
    let before = head.strip_suffix('\n').unwrap_or(head).rsplit('\n').next().unwrap_or("");
    if !head.is_empty() && !before.trim().is_empty() {
        add.push('\n');
    }
    add.push_str(block);
    if !block.ends_with('\n') {
        add.push('\n');
    }
    if text[at..].lines().next().is_some_and(|l| !l.trim().is_empty()) {
        add.push('\n');
    }
    add
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{
        "id": 1,
        "type": "user",
        "profile": {"name": "Ann", "age": 30.5},
        "items": [{"sku": "a", "price": 1.5, "tags": []}, {"sku": "b", "note": null}, {"sku": "c", "note": "x"}],
        "nothing": null
    }"#;

    fn field<'a>(tree: &'a Tree, object: &str, key: &str) -> &'a Field {
        let o = tree.objects.iter().find(|o| o.name == object).unwrap_or_else(|| panic!("{object}"));
        o.fields.iter().find(|f| f.key == key).unwrap_or_else(|| panic!("{key}"))
    }

    #[test]
    fn the_sample_gives_nested_types_in_the_order_of_the_text() {
        let tree = parse(SAMPLE).unwrap();
        let keys: Vec<_> = tree.objects[tree.root].fields.iter().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, ["id", "type", "profile", "items", "nothing"]);
        let names: Vec<_> = order(&tree).iter().map(|i| tree.objects[*i].name.clone()).collect();
        assert_eq!(names, ["Root", "Profile", "Item"]);
        assert_eq!(field(&tree, "Profile", "age").node.ty, Ty::Float);
        let Ty::List(item) = &field(&tree, "Root", "items").node.ty else { panic!() };
        assert!(matches!(item.ty, Ty::Object(_)));
    }

    #[test]
    fn missing_and_null_are_kept_apart_and_only_the_unknown_is_flagged() {
        let tree = parse(SAMPLE).unwrap();
        let note = field(&tree, "Item", "note");
        assert!(note.optional && note.node.nullable && note.node.ty == Ty::Str);
        let price = field(&tree, "Item", "price");
        assert!(price.optional && !price.node.nullable);
        let sku = field(&tree, "Item", "sku");
        assert!(!sku.optional && !sku.node.nullable);
        let flags: Vec<_> = tree.flags.iter().map(|f| (f.path.as_str(), f.why)).collect();
        assert_eq!(flags, [("items[].tags", Why::EmptyList), ("nothing", Why::Null)]);
    }

    #[test]
    fn numbers_widen_and_big_integers_keep_their_text() {
        let tree = parse(r#"[{"a": 1, "b": 1, "c": 18446744073709551615, "d": 123456789012345678901234567890, "e": 1.0}, {"a": 2.5, "b": 18446744073709551615, "c": 1, "d": 1, "e": 1}]"#).unwrap();
        let ty = |k: &str| field(&tree, "Root", k).node.ty.clone();
        assert_eq!(ty("a"), Ty::Float);
        assert_eq!(ty("b"), Ty::Big("18446744073709551615".into()));
        assert_eq!(ty("c"), Ty::Big("18446744073709551615".into()));
        assert_eq!(ty("d"), Ty::Big("123456789012345678901234567890".into()));
        assert_eq!(ty("e"), Ty::Float);
        let one = parse(r#"{"x": 9223372036854775807, "y": 9223372036854775808}"#).unwrap();
        assert_eq!(one.objects[0].fields[0].node.ty, Ty::Int);
        assert_eq!(one.objects[0].fields[1].node.ty, Ty::Uint("9223372036854775808".into()));
    }

    #[test]
    fn mixed_kinds_are_flagged_and_a_duplicate_key_takes_the_last_value() {
        let tree = parse(r#"{"v": [1, "a"], "k": 1, "k": "two", "w": [[], [1]]}"#).unwrap();
        let root = &tree.objects[tree.root];
        assert_eq!(root.fields.iter().map(|f| f.key.as_str()).collect::<Vec<_>>(), ["v", "k", "w"]);
        let Ty::List(v) = &root.fields[0].node.ty else { panic!() };
        assert_eq!(v.ty, Ty::Unknown(Why::Mixed));
        assert_eq!(root.fields[1].node.ty, Ty::Str);
        assert!(root.fields[1].duplicate);
        let flags: Vec<_> = tree.flags.iter().map(|f| (f.path.as_str(), f.why)).collect();
        assert_eq!(flags, [("v[]", Why::Mixed), ("k", Why::DuplicateKey)]);
        let Ty::List(w) = &root.fields[2].node.ty else { panic!() };
        assert_eq!(w.ty, Ty::List(Box::new(Node { ty: Ty::Int, nullable: false })));
    }

    #[test]
    fn keys_that_differ_in_case_or_punctuation_stay_separate() {
        let tree = parse(r#"{"user_id": 1, "userId": 2, "user-id": 3}"#).unwrap();
        assert_eq!(tree.objects[0].fields.len(), 3);
    }

    #[test]
    fn equal_shapes_share_a_type_and_other_shapes_get_a_number() {
        let tree = parse(r#"{"a": {"x": 1}, "b": {"y": 1}, "list": [{"a": {"x": 2}}]}"#).unwrap();
        let names: Vec<_> = tree.objects.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(names, ["A", "B", "List", "Root"]);
        let tree = parse(r#"{"a": {"x": 1}, "list": [{"a": {"x": "s"}}]}"#).unwrap();
        let names: Vec<_> = tree.objects.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(names, ["A", "A2", "List", "Root"]);
        let tree = parse(r#"{"root": {"x": 1}}"#).unwrap();
        assert_eq!(tree.objects[tree.root].name, "Root");
        assert_eq!(tree.objects[0].name, "Root2");
    }

    #[test]
    fn syntax_errors_carry_their_position() {
        let e = parse("{\n  \"a\": 1,\n  \"b\": tru\n}").unwrap_err();
        assert_eq!((e.line, e.column), (3, 8), "{e}");
        let e = parse("{\"a\": 1,}").unwrap_err();
        assert_eq!((e.line, e.column), (1, 9), "{e}");
        let e = parse("{\"é\": [1 2]}").unwrap_err();
        assert_eq!((e.line, e.column), (1, 10), "{e}");
        assert!(parse("{\"a\": 1} x").is_err());
        assert!(parse("{\"a\": \"\\ud800\"}").is_err());
        assert!(parse(&"[".repeat(500)).is_err());
    }

    #[test]
    fn the_root_is_an_object_or_an_array_of_objects() {
        for bad in ["[]", "[1]", "[{}, 2]", "3", "\"s\"", "null", "  [1, 2]"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let e = parse("\n  [1]").unwrap_err();
        assert_eq!((e.line, e.column), (2, 3));
        assert!(parse("{}").is_ok());
        assert_eq!(parse("[{\"a\": 1}, {\"b\": 2}]").unwrap().objects[0].fields.len(), 2);
        assert_eq!(parse(r#"{"s": "a\u00e9\ud83d\ude00\n"}"#).unwrap().objects[0].fields[0].node.ty, Ty::Str);
    }

    #[test]
    fn a_suggestion_the_language_rejects_gets_type_added() {
        let rust = crate::jsonrust::Rust::new(false, false);
        let defined = ["Item".to_owned(), "ItemType".to_owned()].into();
        let tree = parse(r#"{"self": {"a": 1}, "option": {"b": 1}, "item": {"c": 1}, "String": {"d": 1}}"#).unwrap();
        let names = fit_names(&rust, &defined, tree.objects.iter().map(|o| &o.name));
        assert_eq!(names, ["SelfType", "OptionType", "ItemType2", "StringType", "Root"]);
        let tree = parse(r#"{"self": {"a": 1}, "selfType": {"b": 1}}"#).unwrap();
        let names = fit_names(&rust, &Default::default(), tree.objects.iter().map(|o| &o.name));
        assert_eq!(names, ["SelfType2", "SelfType", "Root"]);
    }

    #[test]
    fn names_come_from_keys() {
        assert_eq!(pascal("shipping_address"), "ShippingAddress");
        assert_eq!(pascal("shippingAddress"), "ShippingAddress");
        assert_eq!(pascal("1st"), "T1st");
        assert_eq!(pascal(""), "Data");
        assert_eq!(singular("Addresses"), "Address");
        assert_eq!(singular("Categories"), "Category");
        assert_eq!(singular("Items"), "Item");
        assert_eq!(singular("Status"), "Status");
        assert_eq!(singular("Data"), "Data");
        for (many, one) in [
            ("caches", "cache"),
            ("userCases", "userCase"),
            ("Movies", "Movie"),
            ("cache_entries", "cache_entry"),
            ("Analyses", "Analysis"),
            ("Matrices", "Matrix"),
            ("Vertices", "Vertex"),
            ("Statuses", "Status"),
            ("Boxes", "Box"),
            ("Leaves", "Leaf"),
            ("Kubernetes", "Kubernetes"),
            ("userSeries", "userSeries"),
            ("ids", "id"),
            ("IDs", "ID"),
        ] {
            assert_eq!(singular(many), one);
        }
    }

    fn placed(text: &str, caret: &str, block: &str) -> String {
        let (at, add) = insertion(text, text.find(caret).unwrap(), block);
        format!("{}{add}{}", &text[..at], &text[at..])
    }

    #[test]
    fn a_blank_caret_line_gets_the_block_before_it() {
        let text = "use a;\n\nfn main() {\n}\n";
        let out = placed(text, "\nfn", "struct S {}\n");
        assert_eq!(out, "use a;\n\nstruct S {}\n\nfn main() {\n}\n");
        let (at, add) = insertion("fn a() {}\n\n", 10, "struct S {}\n");
        assert_eq!((at, add.as_str()), (10, "\nstruct S {}\n"));
    }

    #[test]
    fn a_caret_in_an_item_gets_the_block_after_it() {
        let text = "fn a() {\n    let c = '}';\n    let s = \"};\"; // }\n    if x { y(); }\n}\nfn b() {}\n";
        let out = placed(text, "let s", "struct S {}\n");
        assert_eq!(
            out,
            "fn a() {\n    let c = '}';\n    let s = \"};\"; // }\n    if x { y(); }\n}\n\nstruct S {}\n\nfn b() {}\n"
        );
        let out = placed("use a::b;\nuse c;\n", "a::b", "struct S {}\n");
        assert_eq!(out, "use a::b;\n\nstruct S {}\n\nuse c;\n");
        let out = placed("fn a<'a>(x: &'a str) {\n}", "x:", "struct S {}\n");
        assert_eq!(out, "fn a<'a>(x: &'a str) {\n}\n\nstruct S {}\n");
        let out = placed("const X: &str = r#\"};\"#;\nfn b() {}\n", "const", "struct S {}\n");
        assert_eq!(out, "const X: &str = r#\"};\"#;\n\nstruct S {}\n\nfn b() {}\n");
    }

    fn placed_at(text: &str, caret: usize, block: &str) -> String {
        let (at, add) = insertion(text, caret, block);
        format!("{}{add}{}", &text[..at], &text[at..])
    }

    #[test]
    fn a_blank_line_inside_an_item_comment_or_string_is_not_the_top_level() {
        let text = "impl S {\n    fn a() {}\n\n    fn b() {}\n}\nfn z() {}\n";
        let out = placed_at(text, text.find("\n\n").unwrap() + 1, "struct T {}\n");
        assert_eq!(out, "impl S {\n    fn a() {}\n\n    fn b() {}\n}\n\nstruct T {}\n\nfn z() {}\n");
        let text = "/*\n\nx */\nfn z() {}\n";
        assert_eq!(placed_at(text, 3, "struct T {}\n"), "/*\n\nx */\nfn z() {}\n\nstruct T {}\n");
        let text = "const S: &str = \"a\n\nb\";\nfn z() {}\n";
        let out = placed_at(text, text.find("\n\n").unwrap() + 1, "struct T {}\n");
        assert_eq!(out, "const S: &str = \"a\n\nb\";\n\nstruct T {}\n\nfn z() {}\n");
        let text = "mod m {\n\n}\nfn z() {}\n";
        assert_eq!(placed_at(text, 8, "struct T {}\n"), "mod m {\n\n}\n\nstruct T {}\n\nfn z() {}\n");
    }

    #[test]
    fn the_block_goes_between_items_wherever_the_caret_is() {
        let raw = "const J: &str = r#\"\n{\"a\": [1,\n2]}\n\"#;\nfn z() {}\n";
        let cases = [
            raw,
            "fn f() {\n    let j = r#\"\n{\"a\": 1}\n\n\"#;\n    g(j);\n}\nfn z() {}\n",
            "const J: &str = \"{\n  \\\"a\\\": 1\n}\";\nfn z() {}\n",
            "fn f() {\n    let v = a\n        .b()\n        .c();\n    d(v);\n}\nfn z() {}\n",
            "const N: usize = [1, 2]\n    .len();\nfn z() {}\n",
            "const N: usize = [1, 2]\n\n    .len();\nfn z() {}\n",
            "fn f() {\n    one();\n\n    two();\n}\nfn z() {}\n",
            "/* a\n\n b */\nfn z() {}\n/* c\n d */\n",
            "#[derive(Debug)]\nstruct A {\n    x: u8,\n}\nfn z() {}\n",
            "#[derive(Debug)]\n#[allow(x)]\nstruct A;\nfn z() {}",
            "#[derive(Debug)]\n\nstruct A;\nfn z() {}\n",
            "const A: &[u8] = br#\"\n{}\n\n\"#;\nconst B: &[u8] = br\"\\\";\nconst C: &CStr = cr#\"\n\n\"#;\nfn z() {}\n",
            "fn f() {\n    let a = b\"x\n\n\";\n    let b = b'\"';\n    let c = c\"y\n\n\";\n    let d = b'\\'';\n}\nfn z() {}\n",
            "const A: &[u8] = br#\"a\";\n\n b\"#;\nconst C: &CStr = cr#\"a\";\n\n b\"#;\nfn z() {}\n",
            "\n//! a\nfn z() {}\n",
            "/*! a */\n\n/*! b */\nfn z() {}\n",
            "//! a\n\n//! b\n\nfn z() {}\n",
            "/*! a\n\n b */\n\nfn z() {}\n",
            "#![allow(x)]\n\n#![cfg_attr(a, doc = \"]\")]\n\nfn z() {}\n",
            "//! a\n#![allow(x)]",
            "/// d\n\nstruct A;\nfn z() {}\n",
            "/** d */\n\nstruct A;\nfn z() {}\n",
            "fn a() {}\n",
            "fn a() {}",
            "",
            "\n\nfn a() {}\n\n",
        ];
        fn attrs(f: &syn::File) -> usize {
            f.items
                .iter()
                .map(|i| match i {
                    syn::Item::Struct(s) if s.ident != "Gen" => s.attrs.len(),
                    syn::Item::Fn(f) => f.attrs.len(),
                    _ => 0,
                })
                .sum()
        }
        let mut bad = Vec::new();
        for text in cases {
            let first = syn::parse_file(text).unwrap();
            for caret in (0..=text.len()).filter(|c| text.is_char_boundary(*c)) {
                let out = placed_at(text, caret, "struct Gen {}\n");
                let ok = syn::parse_file(&out).is_ok_and(|file| {
                    let gen_count = file.items.iter().filter(|i| matches!(i, syn::Item::Struct(s) if s.ident == "Gen"));
                    gen_count.count() == 1 && file.items.len() == first.items.len() + 1 && attrs(&file) == attrs(&first)
                });
                if !ok {
                    bad.push(format!("caret {caret} of {text:?}: {out:?}"));
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    #[test]
    fn a_char_literal_does_not_swallow_the_next_byte() {
        let text = "fn a() {\n    s.split(',').next();\n    let c = '\\'';\n}\nfn b() {}\n";
        let out = placed_at(text, text.find("split").unwrap(), "struct T {}\n");
        assert_eq!(out, "fn a() {\n    s.split(',').next();\n    let c = '\\'';\n}\n\nstruct T {}\n\nfn b() {}\n");
    }

    #[test]
    fn const_static_and_use_end_at_their_semicolon() {
        let text = "const X: u32 = if a {\n    1\n} else {\n    2\n};\nfn b() {}\n";
        let out = placed_at(text, text.find("1\n").unwrap(), "struct T {}\n");
        assert_eq!(out, "const X: u32 = if a {\n    1\n} else {\n    2\n};\n\nstruct T {}\n\nfn b() {}\n");
        let text = "pub(crate) use a::{\n    b,\n    c,\n};\nfn z() {}\n";
        let out = placed_at(text, text.find("b,").unwrap(), "struct T {}\n");
        assert_eq!(out, "pub(crate) use a::{\n    b,\n    c,\n};\n\nstruct T {}\n\nfn z() {}\n");
        let text = "#[allow(x)]\nconst fn f() {\n    1\n}\nfn g() {}\n";
        let out = placed_at(text, text.find("1\n").unwrap(), "struct T {}\n");
        assert_eq!(out, "#[allow(x)]\nconst fn f() {\n    1\n}\n\nstruct T {}\n\nfn g() {}\n");
    }

    #[test]
    fn top_level_keeps_only_the_code_of_the_top() {
        let text = "use a::{B, C};\n// struct Gone;\nimpl X { type Item = u8; }\nstruct Top;\nconst S: &str = \"struct Str;\";\n";
        let top = top_level(text);
        assert_eq!(top.len(), text.len());
        assert!(top.contains("struct Top;") && top.contains("use a::"), "{top}");
        for gone in ["Gone", "Item", "Str", "B,"] {
            assert!(!top.contains(gone), "{gone}: {top}");
        }
    }

    #[test]
    fn a_big_integer_is_flagged_and_one_beyond_i128_or_minus_zero_is_a_float() {
        let tree = parse(r#"{"d": 123456789012345678901234567890}"#).unwrap();
        assert_eq!(tree.flags, [Flag { path: "d".into(), why: Why::BigInteger }]);
        let min = "-170141183460469231731687303715884105728";
        let long = "1".repeat(60);
        let tree = parse(&format!(r#"{{"a": {min}, "b": {min}1, "c": {long}, "d": -0, "e": [-0, 1]}}"#)).unwrap();
        let ty = |k: usize| tree.objects[0].fields[k].node.ty.clone();
        assert_eq!(ty(0), Ty::Big(min.into()));
        assert_eq!((ty(1), ty(2), ty(3)), (Ty::Float, Ty::Float, Ty::Float));
        assert_eq!(ty(4), Ty::List(Box::new(Node { ty: Ty::Float, nullable: false })));
        let tree = parse(&format!(r#"[{{"x": 18446744073709551616}}, {{"x": {long}}}]"#)).unwrap();
        assert_eq!(tree.objects[0].fields[0].node.ty, Ty::Float);
        assert_eq!(tree.flags, [Flag { path: "x".into(), why: Why::BigInteger }]);
        let tree = parse(&format!(r#"{{"a": {long}, "b": [{long}, 1.5], "c": [1, {long}], "d": -0}}"#)).unwrap();
        let flagged: Vec<_> = tree.flags.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(flagged, ["a", "b[]", "c[]"], "not for -0");
    }

    #[test]
    fn the_sample_text_of_a_big_number_does_not_make_a_new_shape() {
        let tree = parse(r#"{"a": {"x": 9223372036854775808, "y": [30000000000000000000000]}, "list": [{"a": {"x": 9223372036854775809, "y": [30000000000000000000001]}}]}"#).unwrap();
        let names: Vec<_> = tree.objects.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(names, ["A", "List", "Root"]);
    }

    #[test]
    fn edited_names_stay_with_their_type_when_the_sample_changes() {
        let strings = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let kept = keep_renames(
            &strings(&["Profile", "Item", "Root"]),
            &strings(&["Person", "Item", "Root"]),
            &strings(&["Tag", "Profile", "Item", "Root"]),
        );
        assert_eq!(kept, ["Tag", "Person", "Item", "Root"]);
    }

    #[test]
    fn too_many_types_is_an_error_and_many_plain_keys_are_not() {
        let many: Vec<String> = (0..250).map(|n| format!("\"k{n}\": {{\"a{n}\": 1}}")).collect();
        let e = parse(&format!("{{{}}}", many.join(","))).unwrap_err();
        assert!(e.message.contains("more than 200"), "{e}");
        let keys: Vec<String> = (0..20000).map(|n| format!("\"id{n}\": {n}")).collect();
        let tree = parse(&format!("[{{{}}}, {{{}}}]", keys.join(","), keys[..10000].join(","))).unwrap();
        assert_eq!(tree.objects[0].fields.len(), 20000);
        assert!(tree.objects[0].fields[19999].optional && !tree.objects[0].fields[0].optional);
    }

    #[test]
    fn a_bom_is_skipped_and_an_empty_object_is_flagged() {
        let tree = parse("\u{feff}{\"a\": {}, \"b\": [{}]}").unwrap();
        let flags: Vec<_> = tree.flags.iter().map(|f| (f.path.as_str(), f.why)).collect();
        assert_eq!(flags, [("a", Why::EmptyObject), ("b[]", Why::EmptyObject)]);
        assert!(parse("\u{feff}{}").unwrap().flags.is_empty());
        let e = parse("\u{feff}{\"a\": x}").unwrap_err();
        assert_eq!((e.line, e.column), (1, 7));
    }
}
