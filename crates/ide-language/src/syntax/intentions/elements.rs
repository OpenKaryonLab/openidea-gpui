//! IDEA's context actions on tags: Split current tag, Expand tag, Convert text to CDATA and
//! back, Replace attribute with tag and back. Pure functions over the text and the caret; `intentions` lists what
//! applies.

use super::{Ask, Change, Intention};
use crate::syntax::markup::{Dialect, Doc, Element, Kind, Token, is_void};
use regex_lite::Regex;
use std::sync::LazyLock;

macro_rules! regex {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).unwrap());
    };
}

const OPEN: &str = "<![CDATA[";
const CLOSE: &str = "]]>";

/// The namespace of `x:` in every XAML file.
const XAML: &str = "http://schemas.microsoft.com/winfx/";

pub(super) fn find(ask: &Ask, out: &mut Vec<Intention>) {
    let Some(caret) = ask.caret() else { return };
    let xaml = ask.text.contains(XAML);
    out.extend(intentions(ask.lang, ask.text, caret, xaml, &ask.style.unit).into_iter().map(Intention::from));
}

/// The titles and edits of the actions at `caret`. `xaml` files keep their attributes: `<Button.Content>` is a
/// property there, not another element. `unit` is one level of indentation.
fn intentions(language: &str, text: &str, caret: usize, xaml: bool, unit: &str) -> Vec<(&'static str, Change)> {
    let Some(dialect) = Dialect::of(language) else { return Vec::new() };
    let doc = Doc::parse(text, dialect);
    let mut out = Vec::new();
    let mut add = |title, change: Option<Change>| out.extend(change.map(|c| (title, c)));
    if matches!(language, "xml" | "axaml" | "uxml" | "html" | "vue" | "svelte") {
        add("Split current tag", split(&doc, caret, language));
    }
    if matches!(language, "xml" | "axaml" | "uxml" | "html" | "vue" | "svelte" | "astro") {
        add("Expand tag", around(&doc, caret, |e| expand(&doc, e, caret, dialect)));
    }
    if dialect == Dialect::Xml {
        add("Convert text to CDATA", to_cdata(&doc, caret));
        add("Convert CDATA to text", to_text(&doc, caret));
    }
    if language == "xml" && !xaml {
        add("Replace attribute with tag", attribute_to_tag(&doc, caret, unit));
        add("Replace tag with attribute", tag_to_attribute(&doc, caret));
    }
    out
}

/// `f` on the innermost element at the character after the caret, else at the one before it.
fn around(doc: &Doc<'_>, caret: usize, f: impl Fn(usize) -> Option<Change>) -> Option<Change> {
    [false, true]
        .into_iter()
        .filter_map(|before| doc.element_at(doc.token_at(caret, before)?))
        .find_map(|element| f(element).map(|c| c.around(caret)))
}

fn blank(text: &str) -> bool {
    text.chars().all(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
}

// Attributes that identify one element, so the new one goes without them.
regex!(XML_ID, r"^(id|xml:id|x:Name)\s*=");
regex!(ID, r"(?i)^(id|:id|v-bind:id|\[id\]|\[attr\.id\]|\{id\})\s*(=|$)");
// Attributes that two elements in a row can't share: a branch of v-if, a slot, an Angular template reference.
regex!(HTML_UNIQUE, r"^#");
regex!(VUE_UNIQUE, r"^(v-else(-if)?\s*(=|$)|v-slot|#)");
regex!(SVELTE_UNIQUE, r"^slot\s*=");
regex!(REFERENCE, r"^&(#?\w+);");

fn split(doc: &Doc<'_>, caret: usize, language: &str) -> Option<Change> {
    let at = doc.token_at(caret, false)?;
    let token = &doc.tokens[at];
    let text = &doc.text[token.range.clone()];
    if token.kind != Kind::Text || blank(text) {
        return None;
    }
    // A reference can't be cut in two.
    let line = doc.text[token.range.start..caret].rfind('&').map(|i| token.range.start + i);
    if let Some(amp) = line
        && REFERENCE.find(&doc.text[amp..]).is_some_and(|m| amp + m.end() > caret)
    {
        return None;
    }
    let element = token.parent?;
    let (open, name) = (doc.open(element), doc.name(element));
    if open.kind != Kind::Open || !open.complete || !doc.close(element)?.complete {
        return None;
    }
    let xml = Dialect::of(language) == Some(Dialect::Xml);
    // An XML document has one root, and a Vue file has one block of a kind.
    if (xml || language == "vue") && doc.elements[element].parent.is_none() {
        return None;
    }
    if !xml {
        if ["html", "body", "title"].iter().any(|n| name.eq_ignore_ascii_case(n)) {
            return None;
        }
        // The caret may be in a template block or expression that the tags would cut in two.
        let template = |i: usize| match doc.tokens[i].kind {
            Kind::Text => {
                let text = &doc.text[doc.tokens[i].range.clone()];
                text.contains(['{', '}']) || text.contains("%>")
            }
            Kind::Other => true,
            _ => false,
        };
        if doc.children(element).any(template) {
            return None;
        }
    }
    let attributes: Vec<&str> = open.attrs.iter().map(|a| &doc.text[a.range.clone()]).collect();
    let unique: Option<&Regex> = match language {
        "html" => Some(&HTML_UNIQUE),
        "vue" => Some(&VUE_UNIQUE),
        "svelte" => Some(&SVELTE_UNIQUE),
        _ => None,
    };
    if unique.is_some_and(|u| attributes.iter().any(|a| u.is_match(a))) {
        return None;
    }
    let id: &Regex = if xml { &XML_ID } else { &ID };
    let copied = attributes.into_iter().filter(|a| !id.is_match(a));
    let opening = std::iter::once(name).chain(copied).collect::<Vec<_>>().join(" ");
    let insert = format!("</{name}><{opening}>");
    Some(Change { caret: caret + insert.len(), edits: vec![(caret..caret, insert)] })
}

fn expand(doc: &Doc<'_>, element: usize, caret: usize, dialect: Dialect) -> Option<Change> {
    let tag = doc.open(element);
    // The element of an HTML `<div/>` goes on after the tag.
    if tag.kind != Kind::Empty || caret > tag.range.end || doc.close(element).is_some() {
        return None;
    }
    let name = doc.name(element);
    // A name that goes on with an expression, as Razor's `<h@level />`.
    if !doc.text[tag.name.end..].starts_with(|c: char| c.is_whitespace() || c == '/') || name.contains('@') {
        return None;
    }
    // `<Link/>` is a component where names are case-sensitive, and a void element in HTML.
    let void = match dialect {
        Dialect::Xml => false,
        Dialect::Component => is_void(name),
        Dialect::Html => is_void(&name.to_ascii_lowercase()),
    };
    if void {
        return None;
    }
    let from = tag.range.end - 2;
    let line = doc.text[..from].rfind('\n').map_or(0, |i| i + 1);
    let before = &doc.text[line..from];
    // The space of `<Foo />` goes; the indentation of a `/>` on its own line stays.
    let spaces = if before.trim().is_empty() { 0 } else { before.len() - before.trim_end().len() };
    Some(Change { edits: vec![(from - spaces..tag.range.end, format!("></{name}>"))], caret: 0 })
}

/// The run of tokens of `kind` around the caret in an element that is closed after it.
fn run(doc: &Doc<'_>, caret: usize, kind: Kind) -> Option<Vec<usize>> {
    let fits = |i: usize| {
        let t = &doc.tokens[i];
        t.kind == kind && t.complete && t.parent.is_some()
    };
    let at = [false, true].into_iter().filter_map(|b| doc.token_at(caret, b)).find(|&i| fits(i))?;
    let first = (0..=at).rev().take_while(|&i| fits(i)).last()?;
    let last = (at..doc.tokens.len()).take_while(|&i| fits(i)).last()?;
    doc.tokens.get(last + 1)?;
    doc.close(doc.tokens[at].parent?)?;
    Some((first..=last).collect())
}

/// The character `&name;` stands for. `None` for an entity the DTD declares, for a number that is no XML character,
/// and for a carriage return, which a parser reads as a line feed in CDATA.
fn dereference(name: &str) -> Option<char> {
    let code = match name {
        "lt" => return Some('<'),
        "gt" => return Some('>'),
        "amp" => return Some('&'),
        "quot" => return Some('"'),
        "apos" => return Some('\''),
        _ => name.strip_prefix('#')?,
    };
    let code = match code.strip_prefix('x') {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => code.parse().ok()?,
    };
    char::from_u32(code).filter(|c| matches!(c, '\t' | '\n' | ' '..='\u{fffd}' | '\u{10000}'..))
}

fn to_cdata(doc: &Doc<'_>, caret: usize) -> Option<Change> {
    let run = run(doc, caret, Kind::Text)?;
    let (from, to) = (doc.tokens[run[0]].range.start, doc.tokens[*run.last()?].range.end);
    let text = &doc.text[from..to];
    if text.trim().is_empty() {
        return None;
    }
    let mut edits = vec![(from..from, OPEN.to_owned())];
    let (mut before, mut at) = (String::new(), 0);
    while let Some(c) = text[at..].chars().next() {
        let (len, char, reference) = if c != '&' {
            (c.len_utf8(), c, false)
        } else if let Some(m) = REFERENCE.captures(&text[at..]) {
            (m[0].len(), dereference(&m[1])?, true)
        } else if text[at + 1..].starts_with(|c: char| c.is_alphanumeric() || matches!(c, '#' | '_' | ':')) {
            return None;
        } else {
            (1, '&', false)
        };
        // `]]>` would end the section, so another one starts before its `>`.
        let split = if char == '>' && before.ends_with("]]") { "]]><![CDATA[" } else { "" };
        if reference {
            edits.push((from + at..from + at + len, format!("{split}{char}")));
        } else if !split.is_empty() {
            edits.push((from + at..from + at, split.to_owned()));
        }
        before.push(char);
        at += len;
    }
    edits.push((to..to, CLOSE.to_owned()));
    Some(Change { edits, caret: 0 }.around(caret))
}

fn to_text(doc: &Doc<'_>, caret: usize) -> Option<Change> {
    let run = run(doc, caret, Kind::Cdata)?;
    let first = doc.tokens[run[0]].range.start;
    let mut before: String = doc.text[..first].chars().rev().take(2).collect::<Vec<_>>().into_iter().rev().collect();
    let mut edits = Vec::new();
    for &i in &run {
        let range = &doc.tokens[i].range;
        let (start, end) = (range.start + OPEN.len(), range.end - CLOSE.len());
        edits.push((range.start..start, String::new()));
        for (at, c) in doc.text[start..end].char_indices() {
            let escaped = match c {
                '<' => "&lt;",
                '>' => "&gt;",
                '&' => "&amp;",
                _ => continue,
            };
            edits.push((start + at..start + at + 1, escaped.to_owned()));
        }
        edits.push((end..range.end, String::new()));
        before.push_str(&doc.text[start..end]);
    }
    // `]]` may now meet a `>` in the text after the section, and text must not have `]]>`.
    let after = doc.tokens[*run.last()?].range.end;
    let brackets = before.chars().rev().take(2).take_while(|&c| c == ']').count();
    let rest = &doc.text[after..];
    let missing = (2 - brackets.min(2)..=2).find(|&n| rest.starts_with(&format!("{}>", &"]]"[..n])));
    if let Some(n) = missing {
        edits.push((after + n..after + n + 1, "&gt;".to_owned()));
    }
    Some(Change { edits, caret: 0 }.around(caret))
}

/// Namespace declarations, `xml:space`, `xsi:type` and the like have a meaning only as attributes.
fn reserved(name: &str) -> bool {
    name == "xmlns" || ["xmlns:", "xml:", "xsi:"].iter().any(|p| name.starts_with(p))
}

/// The indentation of the line at `pos`; `None` when something else is before `pos` on it.
fn indentation(text: &str, pos: usize) -> Option<&str> {
    let line = &text[text[..pos].rfind('\n').map_or(0, |i| i + 1)..pos];
    blank(line).then_some(line)
}

/// Whether `xml:space` makes the whitespace in `element` part of its data.
fn preserves_space(doc: &Doc<'_>, element: usize) -> bool {
    std::iter::successors(Some(element), |&e| doc.elements[e].parent)
        .find_map(|e| {
            let attr = doc.open(e).attrs.iter().find(|a| &doc.text[a.name.clone()] == "xml:space")?;
            Some(doc.text[attr.value.clone()?].trim_matches(['"', '\'']) == "preserve")
        })
        .unwrap_or(false)
}

/// Whether `element` has both its tags, or closes itself.
fn whole(doc: &Doc<'_>, element: usize) -> bool {
    let open = doc.open(element);
    open.complete && (open.kind == Kind::Empty || doc.close(element).is_some_and(|c| c.complete))
}

fn attribute_to_tag(doc: &Doc<'_>, caret: usize, unit: &str) -> Option<Change> {
    let (element, tag, attr) = [false, true].into_iter().find_map(|before| {
        let token = doc.token_at(caret, before)?;
        let element = doc.elements.iter().position(|e| e.open == token)?;
        let tag: &Token = &doc.tokens[token];
        let at =
            |r: &std::ops::Range<usize>| if before { r.start < caret && caret <= r.end } else { r.contains(&caret) };
        Some((element, tag, tag.attrs.iter().find(|a| at(&a.range))?))
    })?;
    let name = &doc.text[attr.name.clone()];
    let quoted = &doc.text[attr.value.clone()?];
    let quote = quoted.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    // An unfinished value, a bare `&`, or a `<`, which would start a tag.
    if reserved(name) || !whole(doc, element) || quoted.len() < 2 || !quoted.ends_with(quote) || quoted.contains('<') {
        return None;
    }
    if quoted.match_indices('&').any(|(i, _)| !REFERENCE.is_match(&quoted[i..])) {
        return None;
    }
    // A parser reads a line break or tab in an attribute as a space; text must not have `]]>`.
    let value = quoted[1..quoted.len() - 1].replace("\r\n", " ").replace(['\r', '\n', '\t'], " ");
    let value = value.replace("]]>", "]]&gt;");
    let added = if value.is_empty() { format!("<{name}/>") } else { format!("<{name}>{value}</{name}>") };

    // The space before the attribute goes with it.
    let from = doc.text[..attr.range.start].trim_end().len();
    let mut edits = vec![(from..attr.range.end, String::new())];
    let empty = tag.kind == Kind::Empty;
    let body = if empty { "" } else { &doc.text[tag.range.end..doc.close(element)?.range.start] };
    let own = indentation(doc.text, tag.range.start);
    let (mut before, mut after) = (String::new(), String::new());
    let first_text = body.find(|c| !matches!(c, ' ' | '\t' | '\r' | '\n'));
    if preserves_space(doc, element) {
    } else if let Some(line) = first_text.and_then(|i| body[..i].rfind('\n').map(|n| &body[n + 1..i])) {
        before = format!("\n{line}");
    } else if let (Some(own), None) = (own, first_text) {
        before = format!("\n{own}{unit}");
        if !body.contains('\n') {
            after = format!("\n{own}");
        }
    }
    let insert = format!("{before}{added}{after}");
    let end = if empty {
        // The attributes end where the last of them does; the space before `/>` goes.
        let end = doc.text[..tag.range.end - 2].trim_end().len();
        let owner = doc.name(element);
        edits.push((end..tag.range.end, format!(">{insert}</{owner}>")));
        end + 1
    } else {
        edits.push((tag.range.end..tag.range.end, insert));
        tag.range.end
    };
    let caret = end - (attr.range.end - from) + before.len() + 1;
    Some(Change { edits, caret })
}

fn tag_to_attribute(doc: &Doc<'_>, caret: usize) -> Option<Change> {
    let element = [false, true].into_iter().find_map(|before| {
        let token = doc.token_at(caret, before)?;
        let name = &doc.tokens[token].name;
        let hit = if before { name.start < caret && caret <= name.end } else { name.contains(&caret) };
        hit.then(|| doc.element_of_tag(token)).flatten()
    })?;
    let Element { parent, .. } = doc.elements[element];
    let parent = parent?;
    let (open, name) = (doc.open(element), doc.name(element));
    if !whole(doc, element) || !whole(doc, parent) || reserved(name) || !open.attrs.is_empty() {
        return None;
    }
    // A declared entity may be a file or have tags, which an attribute can't refer to.
    let body = match doc.close(element) {
        Some(close) => &doc.text[open.range.end..close.range.start],
        None => "",
    };
    let fits = |i: usize| {
        body[i..].starts_with('&')
            && REFERENCE
                .captures(&body[i..])
                .is_some_and(|m| m[1].starts_with('#') || matches!(&m[1], "lt" | "gt" | "amp" | "quot" | "apos"))
    };
    // An attribute's value has no line breaks or tabs: a parser reads them as spaces.
    if body.contains(['<', '\r', '\n', '\t']) || !body.match_indices('&').all(|(i, _)| fits(i)) {
        return None;
    }
    let owner = doc.open(parent);
    for i in doc.children(parent) {
        let token = &doc.tokens[i];
        match token.kind {
            Kind::Open | Kind::Empty => {
                let e = doc.element_of_tag(i)?;
                if e != element && doc.name(e) == name {
                    return None;
                }
            }
            Kind::Comment => {}
            // In `<p>some <b>bold</b> text</p>` the tag's place matters.
            _ if !blank(&doc.text[token.range.clone()]) => return None,
            _ => {}
        }
    }
    if owner.attrs.iter().any(|a| &doc.text[a.name.clone()] == name) {
        return None;
    }
    // The new attribute goes after the others, on its own line if the last one is.
    let space = match owner.attrs.last().and_then(|a| indentation(doc.text, a.range.start)) {
        Some(indent) => format!("\n{indent}"),
        None => " ".to_owned(),
    };
    let at = owner.attrs.last().map_or(owner.name.end, |a| a.range.end);
    let insert = format!("{space}{name}=\"{}\"", body.replace('"', "&quot;"));

    let (mut from, mut to) = (open.range.start, doc.close(element).unwrap_or(open).range.end);
    let line_end = doc.text[to..].find('\n').map_or(doc.text.len(), |i| to + i);
    let preserved = preserves_space(doc, parent);
    if !preserved
        && blank(&doc.text[to..line_end])
        && let Some(own) = indentation(doc.text, from)
    {
        let line = from - own.len();
        if line > 0 {
            (from, to) = (line - 1, line_end);
        }
    }
    let close = doc.close(parent)?;
    let rest = format!("{}{}", &doc.text[owner.range.end..from], &doc.text[to..close.range.start]);
    let empty = rest.is_empty() || (!preserved && blank(&rest) && rest.contains('\n'));
    let edits = if empty {
        vec![(at..close.range.end, format!("{insert}/>"))]
    } else {
        vec![(at..at, insert), (from..to, String::new())]
    };
    Some(Change { edits, caret: at + space.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` marks the caret; the text and the caret after `title`, or `None` when it isn't offered.
    fn on(language: &str, title: &str, marked: &str) -> Option<String> {
        let caret = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let found = intentions(language, &text, caret, false, "  ");
        found.into_iter().find(|(t, _)| *t == title).map(|(_, c)| c.marked(&text))
    }

    #[test]
    fn splits_the_tag_around_the_caret() {
        let split = |l, t| on(l, "Split current tag", t);
        assert_eq!(split("html", "<p>a|b</p>").as_deref(), Some("<p>a</p><p>|b</p>"));
        assert_eq!(
            split("html", "<p id=\"x\" class='c' hidden>a|b</p>").as_deref(),
            Some("<p id=\"x\" class='c' hidden>a</p><p class='c' hidden>|b</p>")
        );
        assert_eq!(split("xml", "<r><a>x|&lt;</a></r>").as_deref(), Some("<r><a>x</a><a>|&lt;</a></r>"));
        // An entity, the root of a document, a tag, blank text, a template expression.
        assert_eq!(split("xml", "<r><a>x&l|t;</a></r>"), None);
        assert_eq!(split("xml", "<r>a|b</r>"), None);
        assert_eq!(split("html", "<p|>ab</p>"), None);
        assert_eq!(split("html", "<p> | </p>"), None);
        assert_eq!(split("html", "<title>a|b</title>"), None);
        assert_eq!(split("vue", "<template><p>{{ a| }}</p></template>"), None);
        assert_eq!(split("vue", "<template><p v-else>a|b</p></template>"), None);
        assert_eq!(split("vue", "<template>a|b</template>"), None);
        assert_eq!(
            split("svelte", "<p {id} {hidden}>a|b</p>").as_deref(),
            Some("<p {id} {hidden}>a</p><p {hidden}>|b</p>")
        );
        assert_eq!(split("html", "<p>a|b"), None);
    }

    #[test]
    fn expands_empty_tags() {
        let expand = |l, t| on(l, "Expand tag", t);
        assert_eq!(expand("xml", "<r><a| b='1' /></r>").as_deref(), Some("<r><a| b='1'></a></r>"));
        assert_eq!(expand("html", "<di|v/>").as_deref(), Some("<di|v></div>"));
        assert_eq!(expand("html", "<di|v/>text</div>"), None);
        assert_eq!(expand("html", "<div><di|v/>text</div>").as_deref(), Some("<div><di|v></div>text</div>"));
        assert_eq!(expand("html", "<b|r/>"), None);
        assert_eq!(expand("html", "<Li|nk/>"), None);
        assert_eq!(expand("svelte", "<Li|nk/>").as_deref(), Some("<Li|nk></Link>"));
        assert_eq!(expand("vue", "<Foo\n  a=\"1\"|\n/>").as_deref(), Some("<Foo\n  a=\"1\"|\n></Foo>"));
    }

    #[test]
    fn converts_text_to_cdata_and_back() {
        let cdata = |t| on("xml", "Convert text to CDATA", t);
        let text = |t| on("xml", "Convert CDATA to text", t);
        assert_eq!(cdata("<a>x &lt;| y &amp;</a>").as_deref(), Some("<a><![CDATA[x <| y &]]></a>"));
        assert_eq!(cdata("<a>a]]&gt;|b</a>").as_deref(), Some("<a><![CDATA[a]]]]><![CDATA[>|b]]></a>"));
        assert_eq!(cdata("<a>x & y|</a>").as_deref(), Some("<a><![CDATA[x & y|]]></a>"));
        assert_eq!(cdata("<a>&custom;|</a>"), None);
        assert_eq!(cdata("<a>&#13;|</a>"), None);
        assert_eq!(cdata("<a>&#x41;|</a>").as_deref(), Some("<a><![CDATA[A|]]></a>"));
        assert_eq!(cdata("<a> | </a>"), None);
        assert_eq!(cdata("<a>x|"), None);
        assert_eq!(text("<a><![CDATA[x <| y &]]></a>").as_deref(), Some("<a>x &lt;| y &amp;</a>"));
        assert_eq!(text("<a><![CDATA[a]]]]><![CDATA[>|b]]></a>").as_deref(), Some("<a>a]]&gt;|b</a>"));
        assert_eq!(text("<a><![CDATA[|x]]]]>></a>").as_deref(), Some("<a>|x]]&gt;</a>"));
        assert_eq!(text("<a><![CDATA[|x"), None);
        assert_eq!(on("html", "Convert text to CDATA", "<a>x|</a>"), None);
    }

    #[test]
    fn replaces_an_attribute_with_a_tag() {
        let tag = |t| on("xml", "Replace attribute with tag", t);
        assert_eq!(tag("<a i|d=\"1\"/>").as_deref(), Some("<a>\n  <|id>1</id>\n</a>"));
        assert_eq!(tag("<r><a x=\"2\" i|d=\"1\"/></r>").as_deref(), Some("<r><a x=\"2\"><|id>1</id></a></r>"));
        assert_eq!(
            tag("<a id=\"|1\" b='2'>\n    <c/>\n</a>").as_deref(),
            Some("<a b='2'>\n    <|id>1</id>\n    <c/>\n</a>")
        );
        assert_eq!(tag("<a id=\"|\">x</a>").as_deref(), Some("<a><|id/>x</a>"));
        assert_eq!(tag("<a xml|ns=\"x\"/>"), None);
        assert_eq!(tag("<a i|d=\"a & b\"/>"), None);
        assert_eq!(tag("<a i|d=\"1\">"), None);
    }

    #[test]
    fn replaces_a_tag_with_an_attribute() {
        let attr = |t| on("xml", "Replace tag with attribute", t);
        assert_eq!(attr("<a>\n  <i|d>1 \"2\"</id>\n</a>").as_deref(), Some("<a |id=\"1 &quot;2&quot;\"/>"));
        assert_eq!(
            attr("<a b=\"1\">\n  <i|d>1</id>\n  <c/>\n</a>").as_deref(),
            Some("<a b=\"1\" |id=\"1\">\n  <c/>\n</a>")
        );
        assert_eq!(attr("<a id=\"0\"><i|d>1</id></a>"), None);
        assert_eq!(attr("<a><i|d>1</id><id/></a>"), None);
        assert_eq!(attr("<a>text <i|d>1</id></a>"), None);
        assert_eq!(attr("<a><i|d x=\"1\">1</id></a>"), None);
        assert_eq!(attr("<a><i|d><b/></id></a>"), None);
        assert_eq!(attr("<i|d>1</id>"), None);
    }
}
