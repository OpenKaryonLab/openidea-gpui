//! The sections of a Python docstring as Markdown for Quick Documentation: reStructuredText and Epytext fields, Google and
//! NumPy sections, reStructuredText directives and literal blocks, and Sphinx roles.

use regex::Regex;
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// Sections in sections are read up to this depth.
const MAX_DEPTH: usize = 8;

type Lines = Vec<String>;

/// What the interface adds to the text of a docstring.
pub struct DocstringStyle<'a> {
    /// A heading of the IDE's (`Parameters`) in its language.
    pub heading: &'a dyn Fn(&str) -> String,
    /// The web page of a qualified name, for Sphinx roles.
    pub page: &'a dyn Fn(&str) -> Option<String>,
}

macro_rules! pattern {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).expect("valid pattern"));
    };
}

pattern!(FENCE, r"^ {0,3}(`{3,}|~{3,})(.*)$");
pattern!(FIELD, r"^\s*([:@])([A-Za-z][A-Za-z0-9_-]*)(?:\s+([^:\s][^:]*?))?:\s*(.*)$");
pattern!(GOOGLE_HEADER, r"^\s*([A-Za-z][A-Za-z ]*?):\s*$");
pattern!(NUMPY_HEADER, r"^\s*([A-Za-z][A-Za-z ]*?)\s*$");
pattern!(DASHES, r"^\s*-{3,}\s*$");
pattern!(UNDERLINE, r"^(\s*)(?:-{3,}|={3,})\s*$");
pattern!(DIRECTIVE, r"^\s*\.\.\s+([A-Za-z][\w-]*)::(?:\s+(.*))?\s*$");
pattern!(OPTION, r"^:[a-z][a-z-]*:(?:\s|$)");
pattern!(NAME, r"^\*{0,2}[\p{L}_][\p{L}\p{N}_.]*(?:\[[\p{L}\p{N}_. ,\[\]|?]*\])?$");
pattern!(TYPE, r"^[\p{L}\p{N}_. ,\[\]|?()]+$");
pattern!(EITHER, r"^[A-Za-z_][\w.]*\s+or\s+[A-Za-z_][\w.]*$");
pattern!(EXAMPLE_CODE, r"^\s*(?:\.\.\.|def |class |import |from |[A-Za-z_][\w.]*\s*=|[A-Za-z_][\w.]*\()");
pattern!(ROLE, r":([A-Za-z][\w-]*(?::[A-Za-z][\w-]*)*):`([^`\n]+)`");
pattern!(ROLE_TITLE, r"^(.+?)\s*<([^<>]+)>$");

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// A line of a Markdown indented code block, which is literal.
fn is_indented_code(line: &str) -> bool {
    indent_of(line) >= 4 || line.starts_with('\t')
}

fn is_blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// `lines` without the blank ones around them and the indentation they share.
fn dedent(lines: &[String]) -> Lines {
    let min = lines.iter().filter(|l| !is_blank(l)).map(|l| indent_of(l)).min().unwrap_or(0);
    lines.iter().map(|l| if is_blank(l) { String::new() } else { l[min..].to_owned() }).collect()
}

fn trimmed(lines: &[String]) -> &[String] {
    let Some(from) = lines.iter().position(|l| !is_blank(l)) else { return &[] };
    let to = lines.iter().rposition(|l| !is_blank(l)).unwrap_or(from);
    &lines[from..=to]
}

fn longest_ticks(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

fn code_span(text: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    let fence = "`".repeat(longest_ticks(text) + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };
    format!("{fence}{pad}{text}{pad}{fence}")
}

fn code_block(lines: &[String], language: &str) -> Lines {
    let ticks = lines.iter().map(|l| longest_ticks(l)).max().unwrap_or(0);
    let fence = "`".repeat(3.max(ticks + 1));
    [format!("{fence}{language}")].into_iter().chain(lines.iter().cloned()).chain([fence.clone()]).collect()
}

fn section(heading: &str, content: &[String]) -> Lines {
    let mut out = vec![format!("#### {heading}")];
    let content = trimmed(content);
    if !content.is_empty() {
        out.push(String::new());
        out.extend_from_slice(content);
    }
    out
}

/// The code fence a line opens or closes.
#[derive(Default)]
struct Fence(Option<(char, usize)>);

impl Fence {
    /// Whether `line` is part of a fenced block, its fences included.
    fn covers(&mut self, line: &str) -> bool {
        let found = FENCE.captures(line).map(|m| (m[1].chars().next().unwrap_or('`'), m[1].len(), m[2].to_owned()));
        match (self.0, found) {
            (Some((open, len)), Some((c, n, rest))) if c == open && n >= len && is_blank(&rest) => self.0 = None,
            (Some(_), _) => {}
            (None, Some((c, n, rest))) if c != '`' || !rest.contains('`') => self.0 = Some((c, n)),
            (None, _) => return false,
        }
        true
    }
}

/// The lines below `start` that are indented more than `base`, and the line after them.
fn indented(lines: &[String], start: usize, base: usize) -> (Lines, usize) {
    let inside = |l: &&String| is_blank(l) || indent_of(l) > base;
    let count = lines[start..].iter().take_while(inside).count();
    let body = trimmed(&lines[start..start + count]);
    if body.is_empty() { (Vec::new(), start) } else { (dedent(body), start + count) }
}

// --- fields: `:param x: …` and `@param x: …` ---

struct Field {
    name: String,
    arg: String,
    lines: Lines,
}

/// The heading a field is listed under; an empty one for the fields that give a type.
fn field_heading(name: &str) -> Option<&'static str> {
    Some(match name {
        "param" | "parameter" | "arg" | "argument" | "key" | "keyword" | "kwarg" | "kwparam" => "Parameters",
        "ivar" | "var" | "cvar" | "attribute" | "attr" => "Attributes",
        "return" | "returns" | "retval" => "Returns",
        "yield" | "yields" => "Yields",
        "raise" | "raises" | "except" | "exception" => "Raises",
        "note" | "notes" => "Note",
        "warn" | "warning" => "Warning",
        "see" | "seealso" => "See Also",
        "todo" => "Todo",
        "deprecated" => "Deprecated",
        "type" | "paramtype" | "argtype" | "vartype" | "rtype" | "returntype" | "ytype" => "",
        _ => return None,
    })
}

fn field(line: &str) -> Option<Field> {
    if ROLE.find(line.trim_start()).is_some_and(|m| m.start() == 0) {
        return None;
    }
    let m = FIELD.captures(line)?;
    let name = m[2].to_lowercase();
    field_heading(&name)?;
    let arg = m.get(3).map_or("", |a| a.as_str()).trim().to_owned();
    Some(Field { name, arg, lines: vec![m[4].to_owned()] })
}

/// What is listed under a heading: a label (`` `path` (`str`) ``) and its description.
type Item = (String, Lines);

fn list(items: &[Item], depth: usize, style: &DocstringStyle) -> Lines {
    let mut out = Vec::new();
    for (label, desc) in items {
        let desc = nested(trimmed(desc), depth, style);
        let first = match (label.is_empty(), desc.first()) {
            (false, Some(first)) => format!("{label}: {first}"),
            (false, None) => label.clone(),
            (true, first) => first.cloned().unwrap_or_default(),
        };
        out.push(format!("- {first}").trim_end().to_owned());
        out.extend(desc.iter().skip(1).map(|l| if is_blank(l) { String::new() } else { format!("    {l}") }));
    }
    out
}

/// `items` as a list, or as paragraphs when none has a label.
fn items(items: &[Item], depth: usize, style: &DocstringStyle) -> Lines {
    if items.iter().any(|(label, _)| !label.is_empty()) {
        return list(items, depth, style);
    }
    let mut out = Vec::new();
    for (_, desc) in items {
        append(&mut out, &nested(trimmed(desc), depth, style));
    }
    trimmed(&out).to_vec()
}

fn field_label(arg: &str, types: &BTreeMap<String, String>) -> String {
    let (kind, name) = match arg.rsplit_once(char::is_whitespace) {
        Some((kind, name)) if !kind.ends_with(',') && NAME.is_match(name) => (kind.trim(), name),
        _ => ("", arg),
    };
    match types.get(name).map_or(kind, String::as_str) {
        "" => code_span(name),
        kind => format!("{} ({})", code_span(name), code_span(kind)),
    }
}

fn fields(lines: &[String], start: usize, depth: usize, style: &DocstringStyle) -> Option<(Lines, usize)> {
    let indent = indent_of(&lines[start]);
    let mut found = vec![field(&lines[start])?];
    let mut next = start + 1;
    loop {
        let (body, after) = indented(lines, next, indent);
        if let Some(last) = found.last_mut() {
            last.lines.extend(body);
        }
        let more = after + lines[after..].iter().take_while(|l| is_blank(l)).count();
        match lines.get(more).filter(|l| indent_of(l) == indent).and_then(|l| field(l)) {
            Some(more_field) => found.push(more_field),
            None => {
                next = after;
                break;
            }
        }
        next = more + 1;
    }
    let mut types = BTreeMap::new();
    let mut results = BTreeMap::new();
    for f in found.iter().filter(|f| field_heading(&f.name) == Some("")) {
        let text = f.lines.iter().map(|l| l.trim()).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        let text = if text.is_empty() { f.arg.clone() } else { text };
        match f.name.as_str() {
            "rtype" | "returntype" => drop(results.insert("Returns", text)),
            "ytype" => drop(results.insert("Yields", text)),
            _ => drop(types.insert(f.arg.clone(), text)),
        }
    }
    let mut groups: Vec<(&str, Vec<Item>)> = Vec::new();
    for f in &found {
        let heading = field_heading(&f.name).filter(|h| !h.is_empty());
        let Some(heading) = heading else { continue };
        let item = match heading {
            "Parameters" | "Attributes" => (field_label(&f.arg, &types), f.lines.clone()),
            "Raises" => (code_span(&f.arg), f.lines.clone()),
            "Returns" | "Yields" => (String::new(), f.lines.clone()),
            _ if trimmed(&f.lines).is_empty() => (String::new(), vec![f.arg.clone()]),
            _ => (String::new(), f.lines.clone()),
        };
        match groups.iter_mut().find(|(h, _)| *h == heading) {
            Some((_, items)) => items.push(item),
            None => groups.push((heading, vec![item])),
        }
    }
    for (heading, kind) in results {
        let label = code_span(&kind);
        match groups.iter_mut().find(|(h, _)| *h == heading) {
            Some((_, items)) => items[0].0 = label,
            None => groups.push((heading, vec![(label, Vec::new())])),
        }
    }
    let mut out = Vec::new();
    for (heading, found) in groups {
        append(&mut out, &section(&(style.heading)(heading), &items(&found, depth, style)));
    }
    let out = trimmed(&out).to_vec();
    Some((if out.is_empty() { lines[start..next].to_vec() } else { out }, next))
}

// --- Google and NumPy sections ---

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    List,
    Returns,
    Prose,
    Example,
}

fn section_kind(name: &str) -> Option<Kind> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    Some(match name.as_str() {
        "args" | "arguments" | "params" | "parameters" | "keyword args" | "keyword arguments" | "other params"
        | "other parameters" | "attributes" | "methods" | "raises" | "exceptions" | "warns" => Kind::List,
        "returns" | "yields" | "receives" => Kind::Returns,
        "examples" | "example" => Kind::Example,
        "notes" | "note" | "see also" | "warnings" | "warning" | "references" | "todo" => Kind::Prose,
        _ => return None,
    })
}

struct Section {
    name: String,
    kind: Kind,
    body: Lines,
    next: usize,
}

fn google_header(line: &str) -> Option<(String, Kind)> {
    let name = GOOGLE_HEADER.captures(line)?[1].trim().to_owned();
    let kind = section_kind(&name)?;
    Some((name, kind))
}

fn google_section(lines: &[String], start: usize) -> Option<Section> {
    let (name, kind) = google_header(&lines[start])?;
    let below = &lines[start + 1..];
    // A blank line and a four-space block are Markdown code, not a section's body.
    let first = below.iter().position(|l| !is_blank(l))?;
    if first > 0 && is_indented_code(&below[first]) {
        return None;
    }
    let (body, next) = indented(lines, start + 1, indent_of(&lines[start]));
    (!body.is_empty()).then_some(Section { name, kind, body, next })
}

fn numpy_header(lines: &[String], at: usize) -> Option<(String, Kind)> {
    let name = NUMPY_HEADER.captures(&lines[at])?[1].to_owned();
    let kind = section_kind(&name)?;
    DASHES.is_match(lines.get(at + 1)?).then_some((name, kind))
}

fn numpy_section(lines: &[String], start: usize) -> Option<Section> {
    let (name, kind) = numpy_header(lines, start)?;
    let indent = indent_of(&lines[start]);
    let heading = |at: usize| {
        let under = lines.get(at + 1).and_then(|l| UNDERLINE.captures(l));
        under.is_some_and(|m| m[1].len() == indent)
            || DIRECTIVE.is_match(&lines[at])
            || google_header(&lines[at]).is_some()
    };
    let ends = |at: &usize| {
        let line = &lines[*at];
        !is_blank(line) && (indent_of(line) < indent || (indent_of(line) == indent && heading(*at)))
    };
    let next = (start + 2..lines.len()).find(ends).unwrap_or(lines.len());
    let body = dedent(trimmed(&lines[start + 2..next]));
    (!body.is_empty()).then_some(Section { name, kind, body, next })
}

/// Where `text`, outside brackets, has `found`.
fn top_level(text: &str, found: impl Fn(usize, char) -> bool) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in text.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 && found(i, c) => return Some(i),
            _ => {}
        }
    }
    None
}

fn names(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(at) = top_level(rest, |_, c| c == ',') {
        out.push(rest[..at].trim());
        rest = &rest[at + 1..];
    }
    out.push(rest.trim());
    out
}

/// `name (type)` split at the bracket the text ends with.
fn before_brackets(text: &str) -> Option<(&str, &str)> {
    let inner = text.trim().strip_suffix(')')?;
    let mut depth = 0;
    let open = inner.char_indices().rev().find(|(_, c)| {
        depth += match c {
            ')' => 1,
            '(' => -1,
            _ => 0,
        };
        depth < 0
    })?;
    Some((inner[..open.0].trim(), inner[open.0 + 1..].trim()))
}

fn google_label(left: &str) -> Option<String> {
    let all = |text: &str| {
        let names = names(text);
        let label = || names.iter().map(|n| code_span(n)).collect::<Vec<_>>().join(", ");
        names.iter().all(|n| NAME.is_match(n)).then(label)
    };
    match before_brackets(left) {
        Some((text, kind)) if !kind.is_empty() => Some(format!("{} ({})", all(text)?, code_span(kind))),
        _ => all(left),
    }
}

fn is_type(text: &str) -> bool {
    let text = text.trim();
    NAME.is_match(text) || EITHER.is_match(text) || (TYPE.is_match(text) && text.contains(['|', '[', ']', '(', ')']))
}

/// The entries of a Google section; none when it is prose.
fn google_entries(section: &Section) -> Option<Vec<Item>> {
    let methods = section.name.eq_ignore_ascii_case("methods");
    let mut out: Vec<Item> = Vec::new();
    for line in &section.body {
        let entry = (!is_blank(line) && indent_of(line) == 0).then(|| {
            let colon =
                top_level(line, |i, c| c == ':' && line[i + 1..].chars().next().is_none_or(char::is_whitespace));
            let (left, right) =
                colon.map_or((line.as_str(), None), |at| (line[..at].trim(), Some(line[at + 1..].trim())));
            let label = if methods && before_brackets(left).is_some_and(|(name, _)| NAME.is_match(name)) {
                Some(code_span(left))
            } else if right.is_some() {
                google_label(left).or_else(|| (section.kind == Kind::Returns && is_type(left)).then(|| code_span(left)))
            } else {
                let bare =
                    section.kind == Kind::Returns && !left.trim_end().ends_with(['.', '!', '?']) && is_type(left);
                bare.then(|| code_span(left))
            };
            label.map(|label| (label, vec![right.unwrap_or_default().to_owned()]))
        });
        match (entry.flatten(), out.last_mut()) {
            (Some(entry), _) => out.push(entry),
            (None, Some((_, desc))) => desc.push(line.clone()),
            // The first line is no entry: this is prose.
            (None, None) => return None,
        }
    }
    for (_, desc) in &mut out {
        let more = dedent(&desc.split_off(1));
        desc.extend(more);
    }
    Some(out)
}

fn numpy_entries(body: &[String]) -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    for line in body {
        if !is_blank(line) && indent_of(line) == 0 {
            let label = match line.split_once(':').map(|(name, kind)| (name.trim(), kind.trim())) {
                Some((name, kind)) if !name.is_empty() && !kind.is_empty() => {
                    format!("{} ({})", code_span(name), code_span(kind))
                }
                _ => code_span(line),
            };
            out.push((label, Vec::new()));
        } else if let Some((_, desc)) = out.last_mut() {
            desc.push(line.clone());
        }
    }
    out.into_iter().map(|(label, desc)| (label, dedent(&desc))).collect()
}

fn example(body: &[String], depth: usize, style: &DocstringStyle) -> Lines {
    if body.iter().any(|l| FENCE.is_match(l) || DIRECTIVE.is_match(l)) {
        return nested(body, depth, style);
    }
    match body.iter().position(|l| l.trim_start().starts_with(">>>")) {
        Some(at) => {
            let mut out = nested(&body[..at], depth, style);
            append(&mut out, &code_block(trimmed(&body[at..]), "python"));
            out
        }
        None if body.iter().any(|l| EXAMPLE_CODE.is_match(l)) => code_block(body, "python"),
        None => nested(body, depth, style),
    }
}

fn render(found: &Section, numpy: bool, depth: usize, style: &DocstringStyle) -> Lines {
    let content = match found.kind {
        Kind::Example => example(&found.body, depth, style),
        Kind::Prose => nested(&found.body, depth, style),
        _ if numpy => list(&numpy_entries(&found.body), depth, style),
        _ => match google_entries(found) {
            Some(entries) => list(&entries, depth, style),
            None => nested(&found.body, depth, style),
        },
    };
    section(&found.name, &content)
}

// --- directives and literal blocks ---

fn directive(lines: &[String], start: usize, depth: usize, style: &DocstringStyle) -> Option<(Lines, usize)> {
    let m = DIRECTIVE.captures(&lines[start])?;
    let arg = m.get(2).map_or("", |a| a.as_str()).trim().to_owned();
    let (body, next) = indented(lines, start + 1, indent_of(&lines[start]));
    let options = body.iter().take_while(|l| OPTION.is_match(l)).count();
    let heading = match &m[1] {
        "code-block" | "code" | "sourcecode" => {
            let code = trimmed(&body[options..]);
            return Some((if code.is_empty() { Vec::new() } else { code_block(code, &arg) }, next));
        }
        "math" => {
            let math = [vec![arg], body[options..].to_vec()].concat();
            let math = trimmed(&math);
            return Some((if math.is_empty() { Vec::new() } else { code_block(math, "math") }, next));
        }
        "admonition" if !arg.is_empty() => return Some((section(&arg, &nested(&body, depth, style)), next)),
        "note" | "admonition" => "Note",
        "warning" => "Warning",
        "important" => "Important",
        "tip" => "Tip",
        "caution" => "Caution",
        "danger" => "Danger",
        "attention" => "Attention",
        "error" => "Error",
        "hint" => "Hint",
        "todo" => "Todo",
        "seealso" => "See Also",
        "deprecated" => "Deprecated",
        "versionadded" => "Version Added",
        "versionchanged" => "Version Changed",
        _ => return None,
    };
    // A version is a paragraph of its own.
    let gap =
        if matches!(&m[1], "versionadded" | "versionchanged" | "deprecated") { vec![String::new()] } else { vec![] };
    let content = if arg.is_empty() { body } else { [vec![arg], gap, body].concat() };
    Some((section(&(style.heading)(heading), &nested(trimmed(&content), depth, style)), next))
}

/// `Example::` and the indented block below it.
fn literal(lines: &[String], start: usize) -> Option<(Lines, usize)> {
    let line = &lines[start];
    let intro = line.trim().strip_suffix("::").filter(|t| !t.starts_with(".."))?;
    let (body, next) = indented(lines, start + 1, indent_of(line));
    if body.is_empty() {
        return None;
    }
    let language = if body.iter().any(|l| l.trim_start().starts_with(">>>")) { "python" } else { "" };
    let mut out = if intro.is_empty() { Vec::new() } else { vec![format!("{intro}:"), String::new()] };
    out.extend(code_block(&body, language));
    Some((out, next))
}

// --- the text ---

fn append(out: &mut Lines, block: &[String]) {
    if !block.is_empty() {
        if out.last().is_some_and(|l| !is_blank(l)) {
            out.push(String::new());
        }
        out.extend_from_slice(block);
        out.push(String::new());
    }
}

fn nested(lines: &[String], depth: usize, style: &DocstringStyle) -> Lines {
    if depth >= MAX_DEPTH { lines.to_vec() } else { structured(lines, depth + 1, style) }
}

fn structured(lines: &[String], depth: usize, style: &DocstringStyle) -> Lines {
    let mut out = Vec::new();
    let mut fence = Fence::default();
    let (mut at, mut changed) = (0, false);
    while let Some(line) = lines.get(at) {
        let literal_line = fence.covers(line) || is_indented_code(line);
        let found = (!literal_line)
            .then(|| {
                fields(lines, at, depth, style)
                    .or_else(|| directive(lines, at, depth, style))
                    .or_else(|| google_section(lines, at).map(|s| (render(&s, false, depth, style), s.next)))
                    .or_else(|| numpy_section(lines, at).map(|s| (render(&s, true, depth, style), s.next)))
                    .or_else(|| literal(lines, at))
            })
            .flatten();
        match found {
            Some((block, next)) => {
                append(&mut out, &block);
                (at, changed) = (next, true);
            }
            None => {
                // A block has a blank line below it already.
                if literal_line || !is_blank(line) || !changed || out.last().is_some_and(|l| !is_blank(l)) {
                    out.push(line.clone());
                }
                at += 1;
            }
        }
    }
    if changed { trimmed(&out).to_vec() } else { out }
}

/// Whether a role (`class`, `py:func`) names Python code with a page of its own (`Some(true)`) or is shown as code; none
/// for a word that is no role.
fn role_links(role: &str) -> Option<bool> {
    let role = role.to_lowercase();
    let (domain, name) = role.rsplit_once(':').unwrap_or(("", &role));
    let python = matches!(domain, "" | "py" | "python" | "std");
    match name {
        "class" | "func" | "function" | "meth" | "method" | "attr" | "attribute" | "data" | "const" | "mod"
        | "module" | "exc" | "exception" | "obj" | "object" | "type" | "classmethod" | "staticmethod" | "property"
        | "decorator" | "member" | "var" | "variable" => Some(python),
        "ref" | "term" | "doc" | "download" | "numref" | "any" | "pep" | "rfc" | "keyword" | "math" | "code"
        | "literal" | "file" | "samp" | "kbd" | "command" | "option" | "envvar" | "program" | "regexp" | "makevar"
        | "mailheader" | "mimetype" | "newsgroup" | "manpage" | "guilabel" | "menuselection" | "dfn"
        | "title-reference" | "title" | "subscript" | "superscript" | "sub" | "sup" | "emphasis" | "strong" => {
            Some(false)
        }
        _ => None,
    }
}

/// ``:class:`~pathlib.Path` `` as a link to its page, or as code when none is known.
fn roles(line: &str, style: &DocstringStyle) -> String {
    let replaced = ROLE.replace_all(line, |m: &regex::Captures| {
        // In a code span it is text.
        let before = &line[..m.get(0).map_or(0, |m| m.start())];
        let content = m[2].trim();
        let Some(links) =
            role_links(&m[1]).filter(|_| before.matches('`').count().is_multiple_of(2) && !content.is_empty())
        else {
            return m[0].to_owned();
        };
        let titled = ROLE_TITLE.captures(content).filter(|_| !matches!(&m[1], "code" | "math" | "literal"));
        let (shown, target) = match &titled {
            Some(t) => (t[1].to_owned(), t.get(2).map_or("", |t| t.as_str()).trim()),
            None => match content.strip_prefix('~') {
                Some(name) => (name.rsplit('.').next().unwrap_or(name).to_owned(), name),
                None => (content.to_owned(), content),
            },
        };
        let name = target.trim_start_matches('~').trim_end_matches("()");
        match links.then(|| (style.page)(name)).flatten() {
            Some(url) => format!("[{}](<{url}>)", code_span(&shown)),
            None => code_span(&shown),
        }
    });
    replaced.into_owned()
}

/// The Markdown of a hover answer about Python code with the sections of its docstring as headings and lists.
pub fn python_docstring(markdown: &str, style: &DocstringStyle) -> String {
    let lines: Lines = markdown.lines().map(str::to_owned).collect();
    let mut fence = Fence::default();
    let mut out = String::with_capacity(markdown.len());
    for line in structured(&lines, 0, style) {
        out += &if fence.covers(&line) || is_indented_code(&line) && !line.trim_start().starts_with(':') {
            line
        } else {
            roles(&line, style)
        };
        out.push('\n');
    }
    if !markdown.ends_with('\n') {
        out.pop();
    }
    out
}

#[cfg(test)]
#[path = "python_docstring_tests.rs"]
mod tests;
