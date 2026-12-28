//! What Go to Declaration and cmd-click follow where no language server has a definition, in every language: the
//! server's document links (HTML `href`, Markdown links, JSON `$schema`…), and without one the URLs of the text and the
//! paths it quotes (`open("data/x.csv")`, `[text](guide.md#setup)`). A `#fragment` leads to its line, its Markdown
//! heading or the element with that id.

use crate::links::cjk_punctuation;
use fancy_regex::Regex as Fancy;
use gpui_kit::component::input::{Rope, RopeExt as _};
use ide_core::{DocId, Pos};
use ide_host::Host;
use regex::Regex;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// A place a link leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Url(String),
    /// A file, with the place its fragment names, or a folder.
    Path(PathBuf, Option<Pos>),
    /// A link whose file does not exist: following it says so.
    Missing(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Written {
    Url(String),
    /// A path that still has to be looked up.
    Path(String),
}

/// Unquoted characters that end a URL.
macro_rules! url_end {
    () => {
        concat!(r#"\s"'`<>()\[\]{}"#, cjk_punctuation!())
    };
}
macro_rules! url_char {
    () => {
        concat!("[^", url_end!(), "]")
    };
}
macro_rules! url_last {
    () => {
        concat!("[^", url_end!(), ",.;:!?]")
    };
}
macro_rules! group_char {
    () => {
        concat!(r"(?!https?://|mailto:)", url_char!())
    };
}
/// Balanced parentheses, around no other URL.
macro_rules! url_group {
    () => {
        concat!(r"\((?:", group_char!(), r"|\((?:", group_char!(), r")*\))*\)")
    };
}
/// Parentheses right after punctuation are not part of the URL: `/Foo_(bar)` is whole, `/Foo.(bar)` ends at `Foo`.
macro_rules! url_part {
    () => {
        concat!("[,.;:!?]*", url_last!(), "(?:", url_group!(), ")*")
    };
}
static URL: LazyLock<Fancy> = LazyLock::new(|| {
    Fancy::new(concat!(
        r"(?<![A-Za-z0-9_])(?:https?://[^",
        url_end!(),
        r"/?#]+(?:[/#](?:",
        url_group!(),
        ")*(?:",
        url_part!(),
        r")*|\?(?:",
        url_part!(),
        ")+)|(?:https?://|mailto:)",
        url_char!(),
        "+",
        url_last!(),
        ")"
    ))
    .unwrap()
});
static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""([^"\\\n]*)"|'([^'\\\n]*)'|`([^`\\\n]*)`"#).unwrap());
/// Unquoted targets: Markdown `[x](path)` / `![x](path "title")`, CSS `url(path)`.
static BARE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\]\(([^()\s]+)(?:\s+"[^"]*")?\)|\burl\(\s*([^()'"\s]+)\s*\)"#).unwrap());
/// A JSP expression for the web application's context path at the start of a URL
/// (`${pageContext.request.contextPath}/js/a.js`, `<%= request.getContextPath() %>/js/a.js`): what follows is served from
/// the web content folder's root, as a `/` path is.
static CONTEXT_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\$\{\s*pageContext\.request\.contextPath\s*\}|<%=\s*request\.getContextPath\(\)\s*%>)/").unwrap()
});
/// A Terraform path from its module's folder, without interpolations after it: `"${path.module}/user.tftpl"`.
static MODULE_PATH: LazyLock<Fancy> =
    LazyLock::new(|| Fancy::new(r#""\$\{\s*path\.module\s*\}(/(?:[^"\\$%\n]|[$%](?!\{))+)""#).unwrap());

const MAX_PATH: usize = 260;

/// Whether a string literal looks like a file path rather than prose or an identifier.
fn looks_like_path(value: &str) -> bool {
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z][\w+.-]*:").unwrap());
    static FILE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?-u)^\.{0,2}[\w@~-][\w.@~-]*\.[A-Za-z0-9]{1,8}$").unwrap());
    let strange = |c: char| c.is_whitespace() || matches!(c, '<' | '>' | '|' | '*' | '?');
    if value.is_empty() || value.len() > MAX_PATH || SCHEME.is_match(value) || value.contains(strange) {
        return false;
    }
    let bare = value.split('#').next().unwrap_or_default();
    bare.contains('/') || FILE.is_match(bare)
}

/// The URL or the path at byte `col` of `line`, and where it stands.
fn written_at(line: &str, col: usize) -> Option<(Range<usize>, Written)> {
    let inside = |r: &Range<usize>| r.start <= col && col <= r.end;
    for found in URL.find_iter(line) {
        let Ok(found) = found else { break };
        if inside(&found.range()) {
            return Some((found.range(), Written::Url(found.as_str().to_owned())));
        }
    }
    for found in MODULE_PATH.captures_iter(line) {
        let Some(path) = found.ok().and_then(|f| f.get(1)) else { break };
        if inside(&path.range()) {
            // It has no query, fragment or percent escapes: those characters belong to the file name.
            let name = path.as_str().replace('%', "%25").replace('?', "%3F").replace('#', "%23");
            return Some((path.range(), Written::Path(format!(".{name}"))));
        }
    }
    // Each string, and whether a fragment alone is a link there.
    let quoted = QUOTED.captures_iter(line).filter_map(|m| {
        let value = m.iter().skip(1).flatten().next()?;
        let before = line[..value.start() - 1].trim_end();
        let href = before.strip_suffix('=').map(str::trim_end).is_some_and(|b| {
            let name = b.rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or_default();
            name.eq_ignore_ascii_case("href")
        });
        Some((value.range(), href))
    });
    let bare = BARE.captures_iter(line).filter_map(|m| {
        let markdown = m.get(1).is_some();
        Some((m.get(1).or_else(|| m.get(2))?.range(), markdown))
    });
    for (range, fragment) in quoted.chain(bare) {
        let value = &line[range.clone()];
        if let Some(root) = CONTEXT_PATH.find(value) {
            let start = range.start + root.end() - 1;
            let path = value[root.end() - 1..].split(['?', '#']).next().unwrap_or_default();
            let own = start..start + path.len();
            if looks_like_path(path) {
                if inside(&own) {
                    return Some((own, Written::Path(path.to_owned())));
                }
                continue;
            }
        }
        let local = fragment && value.len() > 1 && value.starts_with('#') && !value.contains(char::is_whitespace);
        if inside(&range) && (looks_like_path(value) || local) {
            return Some((range.clone(), Written::Path(value.to_owned())));
        }
    }
    None
}

/// Where the URL or the path at byte `col` of `line` stands.
pub fn span(line: &str, col: usize) -> Option<Range<usize>> {
    written_at(line, col).map(|(range, _)| range)
}

/// `text` with its percent escapes read; `None` when they are no text.
fn decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(text.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The attribute of the element a browser scrolls to for `#fragment`: the first one with that `id`, else the first
/// `<a name>`. Any other `id` or `name`, then a commented-out one, counts only when there is none.
fn element_offset(text: &str, fragment: &str) -> Option<usize> {
    static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--(?:-?>|.*?(?:-->|$))").unwrap());
    let value = format!(r#"\s*=\s*["']?{}["'\s>]"#, regex::escape(fragment));
    let find = |pattern: String, text: &str| {
        let found = Regex::new(&pattern).ok()?.captures(text)?;
        Some(found.get(1)?.end())
    };
    // Not `data-id`, `:id`, `[id]` or a URL's `?id=`.
    let id = format!(r"(^|[^\w:.?&;-])(?:xml:)?[iI][dD]{value}");
    let named = format!(r#"(<[aA](?:\s(?:"[^"<]*"|'[^'<]*'|[^"'<>])*?)?\s)[nN][aA][mM][eE]{value}"#);
    let any = format!(r"((?-u:\b))(?:id|name){value}");
    let visible = COMMENT.replace_all(text, |m: &regex::Captures| " ".repeat(m[0].len()));
    find(id, &visible)
        .or_else(|| find(named, &visible))
        .or_else(|| find(any.clone(), &visible))
        .or_else(|| find(any, text))
}

/// The byte offset a `#fragment` names in `text` of `path`: `L12[,5]`, a Markdown heading, an element id or the start of
/// `L12-L20`.
fn fragment_offset(host: &Host, text: &str, path: &Path, fragment: &str) -> Option<usize> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^L(\d+)(?:[,:C](\d+))?$").unwrap());
    static LINES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^L(\d+)(?:C(\d+))?-L?\d+(?:C\d+)?$").unwrap());
    let start = |row: usize| match row {
        0 => 0,
        _ => text.match_indices('\n').nth(row - 1).map_or(text.len(), |(at, _)| at + 1),
    };
    let position = |m: regex::Captures| {
        let row = m[1].parse::<usize>().ok()?.checked_sub(1)?.min(text.matches('\n').count());
        let col = m.get(2).map_or(0, |c| c.as_str().parse::<usize>().unwrap_or(usize::MAX).saturating_sub(1));
        let line = text[start(row)..].lines().next().unwrap_or_default();
        Some(start(row) + line.char_indices().nth(col).map_or(line.len(), |(at, _)| at))
    };
    if let Some(line) = LINE.captures(fragment) {
        return position(line);
    }
    let language = host.languages.detect(path, None);
    let heading = matches!(language.as_str(), "markdown" | "mdx")
        .then(|| host.syntax().markdown_anchor_line(text, fragment, language.as_str() == "mdx"))
        .flatten();
    if let Some(row) = heading {
        return Some(start(row));
    }
    element_offset(text, fragment).or_else(|| LINES.captures(fragment).and_then(position))
}

/// Where the link in `path` to the file `target` leads: the place of the fragment in it, when there is one.
async fn file(host: &Host, window: &str, target: PathBuf, fragment: Option<String>) -> Target {
    let Some(fragment) = fragment.filter(|f| !f.is_empty()) else { return Target::Path(target, None) };
    let Ok(text) = ide_host::ops::fs::fs_read_text(host, window, target.clone()).await else {
        return Target::Path(target, None);
    };
    let at = fragment_offset(host, &text, &target, &fragment);
    let pos = at.map(|at| crate::lsp::pos_at(&Rope::from(text.as_str()), at));
    Target::Path(target, pos)
}

/// Looks up a path written in `from`; `None` when nothing has it.
async fn resolve(host: &Host, window: &str, from: &Path, value: &str) -> Option<Target> {
    if let Some(fragment) = value.strip_prefix('#') {
        return Some(file(host, window, from.to_path_buf(), Some(decoded(fragment)?)).await);
    }
    let found = ide_host::ops::nav::fs_resolve_reference(host, window, from.into(), value.to_owned()).await;
    let target = found.ok().flatten()?.into_path_buf();
    let fragment = value.split('#').nth(1).map(|raw| decoded(raw).unwrap_or_else(|| raw.to_owned()));
    Some(file(host, window, target, fragment).await)
}

/// The link at byte `offset` of `text`, the document `doc` at `path`: the server's, else what the text names there.
pub async fn at(
    host: &Host,
    window: &str,
    doc: DocId,
    path: &Path,
    text: &Rope,
    offset: usize,
) -> Option<(Range<usize>, Target)> {
    let own_text = ide_core::is_virtual_uri(&path.to_string_lossy());
    let row = text.offset_to_point(offset).row;
    let start = text.line_start_offset(row);
    let line = text.slice(start..text.line_end_offset(row)).to_string();
    let written = written_at(&line, offset - start).map(|(r, w)| (start + r.start..start + r.end, w));

    let links = match host.require_trust(window) {
        Ok(()) => ide_host::ops::lsp::lsp_document_links(host, window, doc).await.unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let link = links.into_iter().find_map(|link| {
        let place = crate::lsp::offset_of(text, link.range.start)..crate::lsp::offset_of(text, link.range.end);
        (place.start <= offset && offset <= place.end && (link.path.is_some() || link.url.is_some()))
            .then_some((place, link))
    });
    if let Some((place, link)) = link {
        let Some(target) = link.path else { return Some((place, Target::Url(link.url?))) };
        // Opening a share signs in to its server.
        if !ide_vfs::content_path_allowed(&target, &[path]) {
            return None;
        }
        if tokio::fs::metadata(&target).await.is_ok() {
            // A workspace package the server reaches through `node_modules` opens where it lives in the project.
            let real = match target.as_ref() == path {
                true => None,
                false => ide_host::ops::nav::fs_real_project_path(host, window, target.clone()).await.ok().flatten(),
            };
            let target = real.unwrap_or(target).into_path_buf();
            return Some((place, file(host, window, target, link.fragment).await));
        }
        // Servers resolve `/x` against the file system or the workspace; web roots (`public/`) are ours.
        if let Some((range, Written::Path(value))) = written.filter(|_| !own_text)
            && let Some(found) = resolve(host, window, path, &value).await
        {
            return Some((range, found));
        }
        let shown = text.slice(place.clone()).to_string();
        return Some((place, Target::Missing(shown)));
    }
    match written? {
        (range, Written::Url(url)) => Some((range, Target::Url(url))),
        (range, Written::Path(value)) if !own_text => Some((range, resolve(host, window, path, &value).await?)),
        _ => None,
    }
}

const MISSING: &str = "openidea-missing:";

fn encoded(text: &str, keep: &[u8]) -> String {
    text.bytes()
        .map(|b| match b.is_ascii_alphanumeric() || keep.contains(&b) {
            true => (b as char).to_string(),
            false => format!("%{b:02X}"),
        })
        .collect()
}

/// The target as the address the editor hands back when it is followed.
pub fn uri(target: &Target) -> Option<lsp_types::Uri> {
    match target {
        Target::Url(url) => {
            let written = encoded(url, b"-._~:/?#[]@!$&'()*+,;=%");
            written.parse().or_else(|_| encoded(url, b"-._~:/?#@!$&'()*+,;=").parse()).ok()
        }
        Target::Path(path, _) => crate::lsp::uri_of(path),
        Target::Missing(value) => format!("{MISSING}{}", encoded(value, b"-._~")).parse().ok(),
    }
}

/// The web or mail address in `uri`, or the missing file it stands for.
pub fn followed(uri: &str) -> Option<Target> {
    if let Some(value) = uri.strip_prefix(MISSING) {
        return Some(Target::Missing(decoded(value)?));
    }
    ["https:", "http:", "mailto:"].iter().any(|s| uri.starts_with(s)).then(|| Target::Url(uri.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// What stands at the `|` in `source`.
    fn at(source: &str) -> Option<(String, Written)> {
        let col = source.find('|').expect("a caret");
        let line = source.replacen('|', "", 1);
        written_at(&line, col).map(|(range, written)| (line[range].to_owned(), written))
    }

    fn url(source: &str) -> Option<String> {
        match at(source) {
            Some((place, Written::Url(url))) => {
                assert_eq!(place, url);
                Some(url)
            }
            _ => None,
        }
    }

    fn path(source: &str) -> Option<String> {
        match at(source) {
            Some((_, Written::Path(path))) => Some(path),
            _ => None,
        }
    }

    #[test]
    fn a_url_ends_before_the_punctuation_after_it() {
        for (source, expected) in [
            ("// see https://exa|mple.com/a?b=1.", "https://example.com/a?b=1"),
            ("// 参见 https://exa|mple.com/a，然后重试", "https://example.com/a"),
            ("(https://exa|mple.com/a)", "https://example.com/a"),
            ("[a](https://exa|mple.com/a)[b](https://example.com/b)", "https://example.com/a"),
            ("a { background: url(https://exa|mple.com/a.png) }", "https://example.com/a.png"),
            ("https://exa|mple.com/a(see below)", "https://example.com/a"),
            ("https://exa|mple.com/a_(b.", "https://example.com/a_"),
            ("https://exa|mple.com(mirror)", "https://example.com"),
            ("mailto:me@exa|mple.com(work)", "mailto:me@example.com"),
            ("https://exa|mple.com/a.(see)", "https://example.com/a"),
            ("https://exa|mple.com/a(https://example.com/b)", "https://example.com/a"),
            ("https://example.com/a(https://exa|mple.com/b)", "https://example.com/b"),
            ("https://exa|mple.com/a(or:https://example.com/b)", "https://example.com/a"),
            ("https://exa|mple.com/a(mailto:me@example.com)", "https://example.com/a"),
            ("https://exa|mple.com/a_(b)[Docs]", "https://example.com/a_(b)"),
        ] {
            assert_eq!(url(source).as_deref(), Some(expected), "{source}");
        }
    }

    #[test]
    fn a_url_keeps_its_balanced_parentheses() {
        for (source, expected) in [
            ("// https://en.wikipedia.org/wiki/Fo|o_(bar)", "https://en.wikipedia.org/wiki/Foo_(bar)"),
            ("// (see https://en.wikipedia.org/wiki/Fo|o_(bar)).", "https://en.wikipedia.org/wiki/Foo_(bar)"),
            ("[Foo](https://en.wikipedia.org/wiki/Foo_(b|ar)) and (more)", "https://en.wikipedia.org/wiki/Foo_(bar)"),
            ("\"https://example.com/a?x=(1)&y|=2\"", "https://example.com/a?x=(1)&y=2"),
            ("https://example.com/a_((b)_c)/d|, e", "https://example.com/a_((b)_c)/d"),
            (
                "https://example.com/S.html#equals(java.lang.Obj|ect)",
                "https://example.com/S.html#equals(java.lang.Object)",
            ),
            ("https://example.com/S.html#length|().", "https://example.com/S.html#length()"),
        ] {
            assert_eq!(url(source).as_deref(), Some(expected), "{source}");
        }
    }

    #[test]
    fn quoted_and_markdown_paths_are_links() {
        for (source, expected) in [
            ("df = open(\"data/x|.csv\")", Some("data/x.csv")),
            ("<link href='sty|le.css'>", Some("style.css")),
            ("See [theme](css/the|me.css#L1) now", Some("css/theme.css#L1")),
            (".a { background: url(img/lo|go.svg); }", Some("img/logo.svg")),
            ("[artist::order](#Artist-or|der)", Some("#Artist-order")),
            ("<a href=\"#Artist-or|der\">order</a>", Some("#Artist-order")),
            ("const color = \"#ff|f\"", None),
            ("<a id=\"Artist-or|der\">", None),
            ("url(#ic|on)", None),
            ("log(\"do|ne\")", None),
            ("log(\"hello wor|ld.txt\")", None),
            ("f(\"utf|-8\")", None),
        ] {
            assert_eq!(path(source).as_deref(), expected, "{source}");
        }
        for (value, expected) in [("main", false), ("http://x", false), ("../a/b", true), ("logo.svg#icon", true)] {
            assert_eq!(looks_like_path(value), expected, "{value}");
        }
    }

    #[test]
    fn a_context_or_module_path_starts_at_its_folder() {
        for (source, expected) in [
            (
                "<script src=\"${pageContext.request.contextPath }/resource/js/te|st.js?version=<%=version%>\"></script>",
                Some("/resource/js/test.js"),
            ),
            ("<link href=\"<%= request.getContextPath() %>/css/si|te.css\">", Some("/css/site.css")),
            ("<script src=\"${pageContext.req|uest.contextPath}/js/a.js\">", None),
            ("<a href=\"${pageContext.request.context|Path}\">", None),
            (
                "user_data = templatefile(\"${path.module}/tpl/us|er.tftpl\", { name = \"web\" })",
                Some("./tpl/user.tftpl"),
            ),
            ("source_dir = \"${ path.module }/../sr|c\"", Some("./../src")),
            ("a = file(\"${path.module}/a.sh\") + file(\"${path.module}/b.|sh\")", Some("./b.sh")),
            ("a = \"${base64encode(file(\"${path.module}/in|it.sh\"))}\"", Some("./init.sh")),
            ("a = file(\"${path.module}/my no|tes #1 100%.txt\")", Some("./my notes %231 100%25.txt")),
        ] {
            assert_eq!(path(source).as_deref(), expected, "{source}");
        }
        for source in [
            "file(\"${path.mo|dule}/a.sh\")",
            "file(\"${path.module}/${var.env}/a.|sh\")",
            "file(\"${path.module}/%{ if x }a%{ endif }.|sh\")",
            "file(\"$${path.module}/a.|sh\")",
            "file(\"${path.modules}/a.|sh\")",
            "file(\"${path.module}|\")",
            "file(\"${path.module}/|\")",
        ] {
            assert!(!path(source).is_some_and(|p| p.starts_with("./")), "{source}");
        }
    }

    #[test]
    fn a_fragment_finds_the_element_a_browser_scrolls_to() {
        // The place is where the `|` stands.
        for source in [
            "<meta name=\"intro\">\n<h2 |id=\"intro\">",
            "<a name=\"intro\"></a>\n<h2 |id=\"intro\">",
            "<li data-id=\"intro\">\n<h2 |id=\"intro\">",
            "<li :id=\"intro\">\n<h2 |id=\"intro\">",
            "<!-- <h2 id=\"intro\">\nOld</h2> -->\n<h2 |id=\"intro\">",
            "<p id=\"intro-2\">\n<h2 |id=\"intro\">",
            "<h1 ID=\"Intro\">\n<h2 |ID=\"intro\">",
            "<h1 class=\"intro\">\n<h2 class=\"x\"|id=\"intro\">",
            "<meta name=\"intro\">\n<a title=\"a > b\" |name=\"intro\">",
            "<meta name=\"intro\">\n<A |NAME=intro>",
            "<!-- <p id=\"intro\"> -->\n<a |name=\"intro\">",
            "<a |name=\"intro\"></a>\n<!-- <p id=\"intro\">",
            "<!--><p |id=\"intro\"><!-- --><a name=\"intro\">",
            "<a |name=\"intro\"></a>\n<a href=\"view?id=intro\">",
            "<!-- <p id=\"intro\"> -->\n<xs:element |name=\"intro\">",
            "<!-- <p |id=\"intro\"> -->",
            "<section |xml:id=\"intro\">",
            "[|id=\"intro\"]\n== Intro",
            "<p {{attrs}}|id=\"intro\">",
            "<a href=\"<?= $url ?>\" |name=\"intro\">",
            "<a class=\"x\"|name=\"intro\">",
        ] {
            assert_eq!(element_offset(&source.replacen('|', "", 1), "intro"), source.find('|'), "{source}");
        }
        assert_eq!(element_offset("x", "nope"), None);
    }

    #[test]
    fn an_address_survives_the_editor() {
        let there_and_back = |t: Target| followed(uri(&t).expect("an address").as_str());
        for url in ["https://example.com/a?b=1#c", "mailto:me@example.com", "http://example.com/Foo_(bar)"] {
            assert_eq!(there_and_back(Target::Url(url.into())), Some(Target::Url(url.into())));
        }
        assert_eq!(
            there_and_back(Target::Url("https://example.com/план|100%".into())),
            Some(Target::Url("https://example.com/%D0%BF%D0%BB%D0%B0%D0%BD%7C100%25".into()))
        );
        let missing = Target::Missing("docs/нет такого.md".into());
        assert_eq!(there_and_back(missing.clone()), Some(missing));
        assert_eq!(followed("file:///tmp/a"), None);
    }
}
