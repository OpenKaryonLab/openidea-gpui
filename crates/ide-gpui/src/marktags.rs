//! Matching tags of HTML, XML and the templates built on them (`linkedTags.ts` of the web editor): renaming one tag
//! of a pair renames the other. The pair is looked up in the text before the edit, so it is found whatever was typed,
//! and a name that was deleted completely comes back in both tags.

use crate::jsxtags::Follow;
use std::ops::Range;

const MAX: usize = 1 << 20;

const VOID: [&str; 14] =
    ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];

/// Whether tags of `language` pair up; the value tells XML's rules (exact names, no void elements) from HTML's.
fn is_xml(language: &str) -> Option<bool> {
    match language {
        "xml" | "axaml" | "uxml" => Some(true),
        "html" | "vue" | "svelte" | "astro" | "php" | "twig" | "jinja-html" | "django-html" | "freemarker" => {
            Some(false)
        }
        _ => None,
    }
}

pub fn is_markup(language: &str) -> bool {
    is_xml(language).is_some()
}

fn in_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '-' | '.' | ':') || is_mark(c)
}

/// Combining marks, which `is_alphanumeric` leaves out.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{1ab0}'..='\u{1aff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe20}'..='\u{fe2f}')
}

struct Tag {
    /// The name, without `<` or `</`.
    name: Range<usize>,
    close: bool,
    /// `<br/>`, or a tag that lost its `>`.
    alone: bool,
}

/// What is skipped whole: comments, CDATA, instructions and the code of templates.
const SKIPPED: [(&str, &str); 10] = [
    ("<!--", "-->"),
    ("<![CDATA[", "]]>"),
    ("<?", "?>"),
    ("<!", ">"),
    ("<#--", "-->"),
    ("{{", "}}"),
    ("{%", "%}"),
    ("{#", "#}"),
    ("${", "}"),
    ("<%", "%>"),
];

/// The end of the skipped part starting at `at`, if one does. Unclosed, it runs to the end of the text.
fn skipped(text: &str, at: usize, xml: bool, svelte: bool) -> Option<usize> {
    let rest = &text[at..];
    let (open, close) = SKIPPED.iter().find(|(open, _)| rest.starts_with(open))?;
    if (xml && !open.starts_with('<')) || (svelte && *open == "{#") {
        return None;
    }
    Some(rest[open.len()..].find(close).map_or(text.len(), |i| at + open.len() + i + close.len()))
}

/// The tags of `text`.
fn tags(text: &str, xml: bool, svelte: bool) -> Vec<Tag> {
    let bytes = text.as_bytes();
    let mut out: Vec<Tag> = Vec::new();
    let mut i = 0;
    while let Some(at) = text[i..].find(['<', '{', '$']).map(|n| i + n) {
        if let Some(end) = skipped(text, at, xml, svelte) {
            i = end;
            continue;
        }
        if bytes[at] != b'<' {
            i = at + 1;
            continue;
        }
        let close = bytes.get(at + 1) == Some(&b'/');
        let from = at + if close { 2 } else { 1 };
        let len = text[from..].find(|c| !in_name(c)).unwrap_or(text.len() - from);
        let name = from..from + len;
        // `a < b` and FreeMarker's `<#if>` are no tags; `<>` is one whose name was deleted.
        let next = bytes.get(name.end);
        if !matches!(next, Some(b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')) || (len == 0 && next != Some(&b'>')) {
            i = name.end.max(at + 1);
            continue;
        }
        let (end, complete) = tag_end(text, name.end, xml, svelte);
        let selfclosing = !close && complete && bytes[end - 2] == b'/';
        let lower = text[name.clone()].to_ascii_lowercase();
        let void = !xml && VOID.contains(&lower.as_str());
        i = end;
        // The text of a script or a style is no markup.
        if !xml && !close && complete && !selfclosing && matches!(lower.as_str(), "script" | "style" | "textarea") {
            i = find_ignoring_case(text, end, &format!("</{lower}")).unwrap_or(text.len());
        }
        out.push(Tag { name, close, alone: !complete || selfclosing || void });
    }
    out
}

fn find_ignoring_case(text: &str, from: usize, what: &str) -> Option<usize> {
    let what = what.as_bytes();
    text.as_bytes()[from..].windows(what.len()).position(|w| w.eq_ignore_ascii_case(what)).map(|i| from + i)
}

/// Past the `>` of the tag whose attributes start at `at`, or the next `<` when it has none.
fn tag_end(text: &str, mut at: usize, xml: bool, svelte: bool) -> (usize, bool) {
    let bytes = text.as_bytes();
    let mut quote = None;
    let mut braces = 0usize;
    while at < bytes.len() {
        if (bytes[at] != b'<' || quote.is_none() || bytes.get(at + 1) == Some(&b'?'))
            && let Some(end) = text.is_char_boundary(at).then(|| skipped(text, at, xml, svelte)).flatten()
        {
            at = end;
            continue;
        }
        match (bytes[at], quote) {
            (b, Some(q)) if b == q => quote = None,
            (_, Some(_)) => {}
            (b @ (b'"' | b'\''), None) => quote = Some(b),
            (b'{', None) if svelte => braces += 1,
            (b'}', None) if svelte => braces = braces.saturating_sub(1),
            (b'>', None) if braces == 0 => return (at + 1, true),
            (b'<', None) if braces == 0 => return (at, false),
            _ => {}
        }
        at += 1;
    }
    (at, false)
}

/// The name of the tag paired with the one whose name holds `edit`, in a text both names of which still agree.
fn partner(text: &str, edit: &Range<usize>, xml: bool, svelte: bool) -> Option<(Range<usize>, Range<usize>)> {
    let tags = tags(text, xml, svelte);
    let me = tags.iter().position(|t| t.name.start <= edit.start && edit.end <= t.name.end)?;
    if tags[me].alone {
        return None;
    }
    let same = |a: &Tag, b: &Tag| {
        let (a, b) = (&text[a.name.clone()], &text[b.name.clone()]);
        if xml { a == b } else { a.eq_ignore_ascii_case(b) }
    };
    let mut open: Vec<usize> = Vec::new();
    for (i, tag) in tags.iter().enumerate().filter(|(_, t)| !t.alone) {
        if !tag.close {
            open.push(i);
            continue;
        }
        // An element left open inside this one ends with it.
        let Some(at) = open.iter().rposition(|&o| same(&tags[o], tag)) else { continue };
        let pair = open[at];
        open.truncate(at);
        if pair == me || i == me {
            let other = if pair == me { i } else { pair };
            return Some((tags[me].name.clone(), tags[other].name.clone()));
        }
    }
    None
}

/// An edit of `start..end` (the text it put there, replacing `deleted`) inside the name of a tag: the same edit for
/// the other tag of the pair.
pub fn rename_partner(language: &str, text: &str, start: usize, end: usize, deleted: &str) -> Option<Follow> {
    let xml = is_xml(language)?;
    let inserted = text.get(start..end)?;
    if text.len() > MAX || !deleted.chars().chain(inserted.chars()).all(in_name) {
        return None;
    }
    // Most typing is not in a tag's name; see that from the text before it.
    let before = text[..start].trim_end_matches(in_name);
    if !before.ends_with('<') && !before.ends_with("</") {
        return None;
    }
    let old = format!("{}{deleted}{}", &text[..start], &text[end..]);
    let (mine, other) = partner(&old, &(start..start + deleted.len()), xml, language == "svelte")?;
    let name = &text[mine.start..mine.end - deleted.len() + inserted.len()];
    let moved = |at: usize| if at >= start + deleted.len() { at - deleted.len() + inserted.len() } else { at };
    let range = moved(other.start)..moved(other.end);
    (text[range.clone()] != *name).then(|| Follow { range, insert: name.to_owned(), caret: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The edit as `[old|new]`; the text once the other tag follows.
    fn renamed(lang: &str, edited: &str) -> Option<String> {
        let open = edited.find('[').unwrap();
        let bar = open + edited[open..].find('|').unwrap();
        let close = bar + edited[bar..].find(']').unwrap();
        let (deleted, new) = (&edited[open + 1..bar], &edited[bar + 1..close]);
        let mut text = format!("{}{new}{}", &edited[..open], &edited[close + 1..]);
        let follow = rename_partner(lang, &text, open, open + new.len(), deleted)?;
        text.replace_range(follow.range, &follow.insert);
        Some(text)
    }

    #[test]
    fn renaming_one_tag_renames_its_pair() {
        for lang in ["html", "vue", "svelte", "php", "twig", "freemarker", "xml", "axaml", "uxml"] {
            let r = |t: &str| renamed(lang, t);
            assert_eq!(r("<d[|x]iv>a</div>").as_deref(), Some("<dxiv>a</dxiv>"), "{lang}");
            assert_eq!(r("<div a=\"1 > 0\">a</[div|span]>").as_deref(), Some("<span a=\"1 > 0\">a</span>"));
            assert_eq!(r("<di[v|]>a</div>").as_deref(), Some("<di>a</di>"));
            assert_eq!(r("<[div|p]><div>a</div></div>").as_deref(), Some("<p><div>a</div></p>"));
            assert_eq!(r("<b><[i|u]>a</i></b>").as_deref(), Some("<b><u>a</u></b>"));
            // Deleted completely, then named again from either side.
            assert_eq!(r("<[div|] id=\"a\">a</div>"), Some("< id=\"a\">a</>".into()));
            assert_eq!(r("<[|s]>a</>").as_deref(), Some("<s>a</s>"));
            assert_eq!(r("<>a</[|s]>").as_deref(), Some("<s>a</s>"));
        }
    }

    #[test]
    fn xml_names_are_whole_and_case_sensitive() {
        assert_eq!(renamed("xml", "<ns:a.b-[c|d]/><x/>"), None);
        assert_eq!(renamed("xml", "<ns:a-[c|d]>1</ns:a-c>").as_deref(), Some("<ns:a-d>1</ns:a-d>"));
        assert_eq!(renamed("xml", "<A[|b]>1</a>"), None);
        assert_eq!(renamed("html", "<DIV[|x]>1</div>").as_deref(), Some("<DIVx>1</DIVx>"));
        assert_eq!(renamed("xml", "<br[|x]>1</br>").as_deref(), Some("<brx>1</brx>"));
    }

    #[test]
    fn what_is_no_pair_stays() {
        for lang in ["html", "xml"] {
            for text in [
                "<div[|x]/><p></p></div>",
                "<div[|x]>a</span>",
                "<!-- <b[|x]> --></b>",
                "<div id=\"[|x]\">a</div>",
                "<div[| ]>a</div>",
                "<div[|>]>a</div>",
                "<a>1</a[|x]",
                "<p>a[|x]</p>",
            ] {
                assert_eq!(renamed(lang, text), None, "{lang}: {text}");
            }
        }
        assert_eq!(renamed("html", "<br[|x]>a</br>"), None);
        assert_eq!(renamed("html", "<script>a <b[|x]> c </b></script>"), None);
        assert_eq!(renamed("rust", "<a[|x]>1</a>"), None);
    }

    #[test]
    fn template_code_is_stepped_over() {
        assert_eq!(
            renamed("php", "<di[v|]><?php echo '</div>'; ?></div>").as_deref(),
            Some("<di><?php echo '</div>'; ?></di>")
        );
        assert_eq!(renamed("twig", "<b[|x]>{{ '</b>' }}</b>").as_deref(), Some("<bx>{{ '</b>' }}</bx>"));
        assert_eq!(
            renamed("freemarker", "<b[|x]><#if a><@m/></#if></b>").as_deref(),
            Some("<bx><#if a><@m/></#if></bx>")
        );
        assert_eq!(
            renamed("svelte", "<b[|x] on:click={() => a > 1}>{#if a}<i>1</i>{/if}</b>").as_deref(),
            Some("<bx on:click={() => a > 1}>{#if a}<i>1</i>{/if}</bx>")
        );
    }
}
