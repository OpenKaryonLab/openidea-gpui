//! Pure data of the Debug window: frame grouping, completion filtering and what is kept per project.

use ide_dap::DebugCompletion;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

const LIBRARY: [&str; 9] = [
    "/node_modules/",
    "/site-packages/",
    "/dist-packages/",
    "/.cargo/registry/",
    "/.rustup/",
    "/go/pkg/mod/",
    "/.m2/repository/",
    "/.gradle/caches/",
    "<node_internals>",
];
const HISTORY_MAX: usize = 50;
const COMPLETIONS_MAX: usize = 200;

pub struct Frame {
    pub index: usize,
    pub name: String,
    pub path: Option<std::path::PathBuf>,
    pub line: u32,
    pub library: bool,
}

pub enum Item {
    Frame(usize),
    Hidden(usize),
}

/// `frames.ts` `isLibraryFrame`.
pub fn is_library(hint: Option<&str>, path: Option<&Path>, root: Option<&Path>) -> bool {
    if matches!(hint, Some("subtle" | "deemphasize")) {
        return true;
    }
    let Some(path) = path else { return true };
    let text = path.to_string_lossy();
    if LIBRARY.iter().any(|l| text.contains(l))
        || ["/usr/", "/opt/", "/Library/", "/System/"].iter().any(|p| text.starts_with(p))
        || text.contains("/rustc/")
    {
        return true;
    }
    root.is_some_and(|r| !path.starts_with(r))
}

/// `frames.ts` `groupFrames`: a run of library frames collapses unless it is one frame, the first one or the selected one.
pub fn group(frames: &[Frame], selected: usize, show_all: bool) -> Vec<Item> {
    let mut out = Vec::new();
    let mut run = Vec::new();
    let flush = |out: &mut Vec<Item>, run: &mut Vec<usize>| {
        match run.len() {
            0 => {}
            1 => out.push(Item::Frame(run[0])),
            n => out.push(Item::Hidden(n)),
        }
        run.clear();
    };
    for (i, f) in frames.iter().enumerate() {
        if !f.library || show_all || i == 0 || i == selected {
            flush(&mut out, &mut run);
            out.push(Item::Frame(i));
        } else {
            run.push(i);
        }
    }
    flush(&mut out, &mut run);
    out
}

/// `create:22, main.rs`.
pub fn label(f: &Frame) -> String {
    let name = if f.path.is_some() { format!("{}:{}", f.name, f.line + 1) } else { f.name.clone() };
    match f.path.as_deref().and_then(Path::file_name) {
        Some(file) => format!("{name}, {}", file.to_string_lossy()),
        None => name,
    }
}

/// The identifier being typed before `caret`.
pub fn prefix(text: &str, caret: usize) -> &str {
    let before = &text[..caret];
    let start = before.char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == '$').last();
    &before[start.map_or(caret, |(i, _)| i)..]
}

/// `matchingCompletions`: the items that still match, exact case first, `_private` last, without repeats.
pub fn matching(items: &[DebugCompletion], prefix: &str) -> Vec<DebugCompletion> {
    let p = prefix.to_lowercase();
    let text = |i: &DebugCompletion| i.text.clone().unwrap_or_else(|| i.label.clone());
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<(usize, u8, &DebugCompletion)> = items
        .iter()
        .filter(|i| p.is_empty() || text(i).to_lowercase().starts_with(&p) || i.label.to_lowercase().starts_with(&p))
        .filter(|i| seen.insert((i.label.clone(), i.text.clone())))
        .enumerate()
        .map(|(n, i)| {
            let rank = if !p.starts_with('_') && i.label.starts_with('_') { 2 } else { 0 }
                + u8::from(!text(i).starts_with(prefix));
            (n, rank, i)
        })
        .collect();
    out.sort_by(|a, b| {
        let key = |i: &DebugCompletion| i.sort_text.clone().unwrap_or_else(|| i.label.clone());
        a.1.cmp(&b.1).then_with(|| key(a.2).cmp(&key(b.2))).then(a.0.cmp(&b.0))
    });
    out.into_iter().take(COMPLETIONS_MAX).map(|(_, _, i)| i.clone()).collect()
}

/// `text` with `item` in place of the identifier before `caret`, and the caret after it (byte offsets).
pub fn apply(text: &str, caret: usize, item: &DebugCompletion) -> (String, usize) {
    let start = caret - prefix(text, caret).len();
    let insert = item.text.as_deref().unwrap_or(&item.label);
    (format!("{}{insert}{}", &text[..start], &text[caret..]), start + insert.len())
}

const INLINE_SPAN: usize = 60;
const INLINE_PER_LINE: usize = 4;
const INLINE_WIDTH: usize = 40;

/// A value on one line, at most `max` characters (`values.ts` `inlineValue`).
pub fn one_line(value: &str, max: usize) -> String {
    let flat = value.split('\n').map(str::trim).collect::<Vec<_>>().join(" ");
    if flat.chars().count() > max {
        flat.chars().take(max - 1).chain(std::iter::once('\u{2026}')).collect()
    } else {
        flat
    }
}

/// Identifiers of a line of code, outside string literals, once each.
fn identifiers(line: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut quote = None;
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut Vec<String>| {
        if !word.is_empty() && !word.starts_with(|c: char| c.is_ascii_digit()) && !out.contains(word) {
            out.push(word.clone());
        }
        word.clear();
    };
    let mut escaped = false;
    for c in line.chars() {
        if let Some(q) = quote {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, c) if c == q => quote = None,
                _ => {}
            }
        } else if matches!(c, '"' | '\'' | '`') {
            flush(&mut word, &mut out);
            quote = Some(c);
        } else if c.is_alphanumeric() || c == '_' || c == '$' {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// The text after the end of a line of code: `name: value` of up to four known locals (`inlineValuesFor`).
pub fn inline_values(line: &str, locals: &[(String, String)]) -> Option<String> {
    let parts: Vec<String> = identifiers(line)
        .iter()
        .filter_map(|id| locals.iter().find(|(n, _)| n == id))
        .take(INLINE_PER_LINE)
        .map(|(n, v)| format!("{n}: {}", one_line(v, INLINE_WIDTH)))
        .collect();
    (!parts.is_empty()).then(|| format!("  {}", parts.join("  ")))
}

/// The inline values of the 60 lines up to and including the execution line `at` (0-based) of `text`.
pub fn inline_lines(text: &str, at: usize, locals: &[(String, String)]) -> Vec<(u32, String)> {
    text.split('\n')
        .enumerate()
        .take(at + 1)
        .skip(at.saturating_sub(INLINE_SPAN))
        .filter_map(|(i, line)| Some((i as u32, inline_values(line, locals)?)))
        .collect()
}

/// What the Debug window keeps for a project between sessions.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Saved {
    pub watches: Vec<String>,
    pub evaluate: Vec<String>,
    pub console: Vec<String>,
    /// Exception filter choices, `adapter:filter` to enabled.
    pub exceptions: BTreeMap<String, bool>,
}

impl Saved {
    /// Puts `expr` first in the history list `kind`, once, at most 50 entries.
    pub fn remember(list: &mut Vec<String>, expr: &str) {
        let expr = expr.trim();
        if expr.is_empty() {
            return;
        }
        list.retain(|h| h != expr);
        list.insert(0, expr.to_owned());
        list.truncate(HISTORY_MAX);
    }
}

type All = BTreeMap<String, Saved>;

pub fn load(path: &Path, root: &Path) -> Saved {
    let all: All = std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    all.get(root.to_string_lossy().as_ref()).cloned().unwrap_or_default()
}

pub fn save(path: &Path, root: &Path, saved: &Saved) {
    let mut all: All = std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    all.insert(root.to_string_lossy().into_owned(), saved.clone());
    let write = || -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, serde_json::to_vec(&all)?)
    };
    if let Err(e) = write() {
        tracing::warn!("debugger state not saved: {e}");
    }
}

/// Generic arguments that only repeat a default (the allocator, the hasher): `Vec<T, Global>` reads `Vec<T>`.
const DEFAULT_ARGUMENTS: [&str; 2] = ["Global", "RandomState"];

/// The type column's text: every path cut to its last segment and default arguments left out, so
/// `alloc::vec::Vec<alloc::string::String, alloc::alloc::Global>` reads `Vec<String>`.
pub fn short_type(full: &str) -> String {
    let full = msvc_names(full);
    let mut out = String::with_capacity(full.len());
    let mut word = String::new();
    let mut chars = full.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else if c == ':' && chars.peek() == Some(&':') && !word.is_empty() {
            chars.next();
            word.clear();
        } else {
            out.push_str(&std::mem::take(&mut word));
            out.push(c);
        }
    }
    out.push_str(&word);
    for default in DEFAULT_ARGUMENTS {
        out = out.replace(&format!(", {default}>"), ">").replace(&format!(", {default},"), ",");
    }
    out
}

/// `text` cut at the commas outside any brackets, the spaces after them dropped.
fn top_level_split(text: &str) -> Vec<&str> {
    let (mut depth, mut start, mut parts) = (0i32, 0, Vec::new());
    for (i, c) in text.char_indices() {
        match c {
            '<' | '(' | '[' => depth += 1,
            '>' | ')' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(text[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts
}

/// A type as the MSVC debug info names it (`enum2$<core::option::Option<i32> >`, `ref$<str$>`,
/// `Vec<i32,alloc::alloc::Global>`) written the way Rust does (`core::option::Option<i32>`, `&str`, `Vec<i32, Global>`).
fn msvc_names(full: &str) -> String {
    const MARKERS: [&str; 6] =
        ["enum2$<", "ref$<", "slice2$<", "str$", "alloc::alloc::Global", "hash::random::RandomState"];
    const WRAPPERS: [(&str, &str, &str); 9] = [
        ("enum2$<", "", ""),
        ("ref$<", "&", ""),
        ("ref_mut$<", "&mut ", ""),
        ("ptr_const$<", "*const ", ""),
        ("ptr_mut$<", "*mut ", ""),
        ("slice2$<", "[", "]"),
        ("tuple$<", "(", ")"),
        ("array$<", "[", "]"),
        ("dyn$<", "dyn ", ""),
    ];
    if !(MARKERS.iter().chain(WRAPPERS.iter().map(|(n, ..)| n)).any(|m| full.contains(m))) {
        return full.to_string();
    }
    let mut text = full.replace("str$", "str").replace(" >", ">");
    let mut spaced = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        spaced.push(c);
        if c == ',' && chars.peek().is_some_and(|n| !n.is_whitespace()) {
            spaced.push(' ');
        }
    }
    text = spaced;
    for (name, open, close) in WRAPPERS {
        while let Some(at) = text
            .match_indices(name)
            .map(|(i, _)| i)
            .find(|i| !text[..*i].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
        {
            let inner = at + name.len();
            let mut depth = 1;
            let end = text[inner..].char_indices().find_map(|(i, c)| {
                depth += i32::from(c == '<') - i32::from(c == '>');
                (depth == 0).then_some(inner + i)
            });
            let Some(end) = end else { break };
            let mut body = text[inner..end].to_string();
            if name == "array$<"
                && let Some(comma) = body.rfind(", ")
            {
                body.replace_range(comma..comma + 2, "; ");
            } else if name == "dyn$<" {
                body = top_level_split(&body).join(" + ");
            }
            text = format!("{}{open}{body}{close}{}", &text[..at], &text[end + 1..]);
        }
    }
    text
}

/// Whether a value of type `full` lists key-value pairs as its children (a Rust map's entries are `(K, V)`).
pub fn is_map(full: &str) -> bool {
    let short = short_type(full);
    ["HashMap<", "BTreeMap<", "IndexMap<"].iter().any(|m| short.starts_with(m))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_type_reads_without_paths_and_default_arguments() {
        use super::{is_map, short_type};
        assert_eq!(short_type("alloc::vec::Vec<alloc::string::String, alloc::alloc::Global>"), "Vec<String>");
        assert_eq!(
            short_type(concat!(
                "std::collections::hash::map::HashMap<alloc::string::String, int, ",
                "std::hash::random::RandomState, alloc::alloc::Global>"
            )),
            "HashMap<String, int>"
        );
        assert_eq!(short_type("core::option::Option<i32>"), "Option<i32>");
        assert_eq!(short_type("enum2$<core::option::Option<i32> >"), "Option<i32>");
        assert_eq!(short_type("alloc::vec::Vec<i32,alloc::alloc::Global>"), "Vec<i32>");
        assert_eq!(
            short_type("alloc::vec::Vec<enum2$<core::option::Option<i32> >,alloc::alloc::Global>"),
            "Vec<Option<i32>>"
        );
        assert_eq!(
            short_type("alloc::vec::Vec<enum2$<core::option::Option<ref$<str$> > >,alloc::alloc::Global>"),
            "Vec<Option<&str>>"
        );
        assert_eq!(
            short_type("enum2$<core::option::Option<enum2$<core::option::Option<i32> > > >"),
            "Option<Option<i32>>"
        );
        assert_eq!(short_type("ref$<slice2$<enum2$<core::option::Option<i32> > > >"), "&[Option<i32>]");
        assert_eq!(short_type("array$<u8,4>"), "[u8; 4]");
        assert_eq!(short_type("ref$<array$<alloc::string::String,4> >"), "&[String; 4]");
        assert_eq!(short_type("ref$<dyn$<core::fmt::Debug> >"), "&dyn Debug");
        assert_eq!(
            short_type(
                "alloc::boxed::Box<dyn$<core::error::Error,core::marker::Send,core::marker::Sync>,alloc::alloc::Global>"
            ),
            "Box<dyn Error + Send + Sync>"
        );
        assert_eq!(short_type("int[,]"), "int[,]");
        assert_eq!(short_type("std::vector<std::vector<int> >"), "vector<vector<int> >");
        assert_eq!(short_type("ref$<str$>"), "&str");
        assert_eq!(short_type("ref_mut$<slice2$<u8> >"), "&mut [u8]");
        assert_eq!(short_type("tuple$<alloc::string::String,i32>"), "(String, i32)");
        assert_eq!(
            short_type(
                "std::collections::hash::map::HashMap<alloc::string::String,i32,std::hash::random::RandomState>"
            ),
            "HashMap<String, i32>"
        );
        assert_eq!(short_type("(alloc::string::String, i32)"), "(String, i32)");
        assert_eq!(short_type("&[u8]"), "&[u8]");
        assert_eq!(short_type("int *"), "int *");
        assert_eq!(short_type("java.util.ArrayList"), "java.util.ArrayList");
        assert!(is_map("std::collections::hash::map::HashMap<i32, i32, std::hash::random::RandomState>"));
        assert!(!is_map("alloc::vec::Vec<i32, alloc::alloc::Global>"));
    }

    use super::*;
    use std::path::PathBuf;

    fn frame(i: usize, path: Option<&str>, library: bool) -> Frame {
        Frame { index: i, name: format!("f{i}"), path: path.map(PathBuf::from), line: 4, library }
    }

    #[test]
    fn library_frames_collapse_except_the_first_the_selected_and_single_ones() {
        let lib = |i| frame(i, Some("/x/node_modules/a.js"), true);
        let frames =
            [frame(0, Some("/p/a.rs"), false), lib(1), lib(2), lib(3), frame(4, Some("/p/b.rs"), false), lib(5)];
        let out = group(&frames, 4, false);
        let shape: Vec<_> = out
            .iter()
            .map(|i| match i {
                Item::Frame(n) => *n as i32,
                Item::Hidden(n) => -(*n as i32),
            })
            .collect();
        assert_eq!(shape, [0, -3, 4, 5]);
        assert!(group(&frames, 2, false).iter().all(|i| matches!(i, Item::Frame(_))));
        assert_eq!(group(&frames, 4, true).len(), 6);
        assert!(is_library(None, Some(Path::new("/p2/a.rs")), Some(Path::new("/p"))));
        assert!(!is_library(None, Some(Path::new("/p/a.rs")), Some(Path::new("/p"))));
        assert!(is_library(Some("subtle"), Some(Path::new("/p/a.rs")), Some(Path::new("/p"))));
        assert_eq!(label(&frame(0, Some("/p/a.rs"), false)), "f0:5, a.rs");
    }

    #[test]
    fn completions_narrow_with_the_prefix_and_apply_at_the_caret() {
        let item = |l: &str| DebugCompletion { label: l.into(), text: None, kind: None, detail: None, sort_text: None };
        let items = [item("_hidden"), item("count"), item("Count"), item("count"), item("other")];
        let labels: Vec<_> = matching(&items, "co").into_iter().map(|i| i.label).collect();
        assert_eq!(labels, ["count", "Count"]);
        assert_eq!(matching(&items, "").last().unwrap().label, "_hidden");
        assert_eq!(prefix("a + cou", 7), "cou");
        assert_eq!(apply("a + cou", 7, &item("count")), ("a + count".to_owned(), 9));
    }

    #[test]
    fn what_is_saved_comes_back_per_project() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("debugger.json");
        let saved = Saved { watches: vec!["a".into()], ..Saved::default() };
        save(&file, Path::new("/one"), &saved);
        save(&file, Path::new("/two"), &Saved::default());
        assert_eq!(load(&file, Path::new("/one")), saved);
        assert_eq!(load(&file, Path::new("/none")), Saved::default());
    }

    #[test]
    fn inline_values_follow_the_web_limits() {
        let locals: Vec<(String, String)> =
            ["a", "b", "c", "d", "e"].iter().map(|n| ((*n).to_owned(), format!("{n}\nv"))).collect();
        assert_eq!(inline_values("let x = a + b;", &locals).as_deref(), Some("  a: a v  b: b v"));
        assert_eq!(inline_values("f(a, b, c, d, e)", &locals).unwrap().matches(": ").count(), 4);
        assert_eq!(inline_values("print(\"a b\")", &locals), None);
        let long = [("n".to_owned(), "x".repeat(60))];
        assert_eq!(inline_values("n", &long).unwrap().chars().count(), 2 + 3 + 40);
        let text = "a\nb\nc\nd";
        assert_eq!(inline_lines(text, 2, &locals).iter().map(|l| l.0).collect::<Vec<_>>(), [0, 1, 2]);
    }

    #[test]
    fn history_keeps_each_expression_once_newest_first() {
        let mut h = vec!["a".to_owned(), "b".to_owned()];
        Saved::remember(&mut h, " b ");
        assert_eq!(h, ["b", "a"]);
    }
}
