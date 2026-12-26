//! Show Context Actions (Alt+Enter) of the HTTP client: a request for the URL in a string or a configuration file, and
//! in an `.http` file, the parameters of a request on lines of their own.

use crate::backend::Backend;
use crate::editor::{DocEvent, DocView};
use crate::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState, RopeExt as _};
use gpui_kit::*;
use ide_core::LanguageId;
use ide_http::parse::HttpRequestBlock;
use ide_language::{Literal, LiteralKind};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a constant pattern")
}

// ---------------------------------------------------------------------------
// Generate Request in HTTP Client

/// Whether the URLs of `language` can be requests: not the requests themselves, nor XML, where most name a namespace.
pub fn has_urls(language: &str) -> bool {
    !matches!(language, "http" | "xml" | "axaml" | "uxml")
}

/// A URL needs no quotes here.
fn unquoted(language: &str) -> bool {
    matches!(language, "yaml" | "properties" | "dotenv")
}

/// `"…/$id"` is a variable; in all but Dart, not between single quotes.
fn dollar_names(language: &str) -> bool {
    const LANGUAGES: [&str; 9] =
        ["dart", "dotenv", "groovy", "kotlin", "perl", "php", "powershell", "scala", "shellscript"];
    LANGUAGES.contains(&language)
}

/// `{{id}}`, GitHub's `${{github.sha}}`, `{id}`, `${id}` and `#{id}`.
const VARIABLE: &str = r#"\$?\{\{[^{}\s"']+\}\}|[$#]?\{[0-9A-Za-z_.-]+\}"#;

/// The end of the URL whose scheme (`https:`, `https\:`) ends at `from` in `line`; none when nothing follows it.
fn url_end(line: &str, from: usize) -> Option<usize> {
    // An escape of JSON or `.properties`, a variable, or brackets: `ids[]`, `[::1]`, `Foo_(bar)`, `Products(${id})`.
    static PIECE: LazyLock<Regex> = LazyLock::new(|| {
        let word = "0-9A-Za-z_";
        regex(&format!(
            r"^(?:\\(?:u00(?:2[356bfBF]|3[adfADF]|40|7[eE])|[/:=#!&])|{VARIABLE}|\[(?:{VARIABLE}|[{word}.:,%-])*\]|\((?:{VARIABLE}|[{word}.:,%=-])*\))"
        ))
    });
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| regex(r"^(?i)https?\\?:"));
    static SLASHES: LazyLock<Regex> = LazyLock::new(|| regex(r"^(?:\\?/){2}"));
    let start = from + SLASHES.find(&line[from..])?.end();
    let mut at = start;
    while let Some(c) = line[at..].chars().next() {
        if let Some(piece) = PIECE.find(&line[at..]) {
            at += piece.end();
            continue;
        }
        let ends = c.is_whitespace()
            || matches!(c, '"' | '\'' | '`' | '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | '\\')
            || "，。；：！？、（）【】《》「」『』“”‘’".contains(c)
            // The next URL of a list: `https://a,https://b`.
            || matches!(c, ',' | ';' | '|') && SCHEME.is_match(&line[at + 1..]);
        if ends {
            break;
        }
        at += c.len_utf8();
    }
    (at > start).then_some(at)
}

/// Whether the URL goes on with what this can't read: `${a + b}`, `<id>`, PHP's `$user->id`, Swift's `\(id)`, `\u00e9`.
fn goes_on(rest: &str) -> bool {
    let mut chars = rest.chars();
    let next = |c: Option<char>, f: fn(char) -> bool| c.is_some_and(f);
    match chars.next() {
        Some('(' | '[' | '{') => true,
        Some('<') => next(chars.next(), |c| c != '/'),
        Some('>') => next(chars.next(), |c| c.is_ascii_alphanumeric() || c == '_'),
        Some('\\') => !next(chars.next(), |c| matches!(c, 'n' | 'r' | 't' | '0' | '"' | '\'' | '`' | '\\')),
        _ => false,
    }
}

/// `written` as an HTTP request has it: escapes decoded, interpolated names as `{{name}}`.
fn request_url(written: &str, language: &str, quote: Option<char>) -> Option<String> {
    static UNICODE: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)\\u([0-9a-f]{4})"));
    static NAMES: LazyLock<Regex> = LazyLock::new(|| regex(r"\$?(\{\{[^{}]+\}\})|([$#]?)\{([0-9A-Za-z_.-]+)\}"));
    static DOLLAR: LazyLock<Regex> = LazyLock::new(|| regex(r"\$([A-Za-z_][0-9A-Za-z_]*)(\[)?"));
    static URL: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^https?://[^/?#]"));
    let url = written.trim_end_matches([',', '.', ';', ':', '!', '?', '|']);
    let url = UNICODE.replace_all(url, |c: &regex::Captures| {
        u32::from_str_radix(&c[1], 16).ok().and_then(char::from_u32).map(String::from).unwrap_or_default()
    });
    // Attribute values of HTML and JSX.
    let url = url.replace('\\', "").replace("&amp;", "&");
    let url = NAMES.replace_all(&url, |c: &regex::Captures| match c.get(1) {
        Some(variable) => variable.as_str().to_owned(),
        // `#{id}` is a variable in Ruby; elsewhere `#` starts the fragment.
        None if &c[2] == "#" && !matches!(language, "ruby" | "elixir") => format!("#{{{{{}}}}}", &c[3]),
        None => format!("{{{{{}}}}}", &c[3]),
    });
    let mut url = url.into_owned();
    if dollar_names(language) && (quote != Some('\'') || language == "dart") {
        // An element, such as PHP's `$user[id]`.
        if DOLLAR.captures_iter(&url).any(|c| c.get(2).is_some()) {
            return None;
        }
        url = DOLLAR.replace_all(&url, "{{$1}}").into_owned();
    }
    // A bare `%` is a format's placeholder (`/users/%d`): the value is only known at run time.
    let escaped = |rest: &str| rest.len() >= 2 && rest.bytes().take(2).all(|b| b.is_ascii_hexdigit());
    (URL.is_match(&url) && url.split('%').skip(1).all(escaped)).then_some(url)
}

/// The URL around `offset`, as an HTTP request writes it. `literals` are the strings and comments of the text; none
/// for a language without a grammar.
pub fn request_url_at(text: &str, offset: usize, language: &str, literals: Option<&[Literal]>) -> Option<String> {
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)\bhttps?\\?:"));
    if !has_urls(language) {
        return None;
    }
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line = text[start..].split('\n').next()?;
    let mut from = 0;
    let (begin, end) = loop {
        let scheme = SCHEME.find_at(line, from)?;
        from = scheme.end();
        if let Some(end) = url_end(line, from) {
            from = end;
            if (start + scheme.start()..=start + end).contains(&offset) {
                break (scheme.start(), end);
            }
        }
    };
    if goes_on(&line[end..]) {
        return None;
    }
    let literal = literals.unwrap_or_default().iter().find(|l| (l.start..l.end).contains(&(start + begin)));
    match literal.map(|l| l.kind) {
        Some(LiteralKind::Comment) => return None,
        Some(LiteralKind::String) => {}
        None if !unquoted(language) => return None,
        None if literals.is_none() && line.trim_start().starts_with(['#', '!']) => return None,
        None => {}
    }
    let quote = literal.and_then(|l| text[l.start..].chars().next()).filter(|c| matches!(c, '"' | '\'' | '`'));
    request_url(&line[begin..end], language, quote)
}

/// Generate Request in HTTP Client on a URL.
pub struct UrlRequest {
    pub backend: Backend,
    pub view: WeakEntity<DocView>,
    pub language: String,
}

impl CodeActionProvider for UrlRequest {
    fn id(&self) -> SharedString {
        "http-url-request".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let rope = state.read(cx).text();
        let row = rope.offset_to_point(range.start).row;
        let line = rope.slice(rope.line_start_offset(row)..rope.line_end_offset(row)).to_string();
        if !range.is_empty() || !line.to_ascii_lowercase().contains("http") {
            return Task::ready(Ok(Vec::new()));
        }
        let (text, language) = (rope.to_string(), self.language.clone());
        let task = self.backend.call(cx, move |host, _| async move {
            let literals = host.syntax().literals(&LanguageId::new(&language), &text);
            Ok(request_url_at(&text, range.start, &language, literals.as_deref()))
        });
        cx.spawn(async move |_| {
            let url = task.await.ok().flatten();
            let action = url.map(|url| lsp_types::CodeAction {
                title: crate::locale::text("Generate Request in HTTP Client").to_string(),
                kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
                data: Some(url.into()),
                ..Default::default()
            });
            Ok(action.into_iter().collect())
        })
    }

    fn perform_code_action(
        &self,
        _: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        if let Some(url) = action.data.as_ref().and_then(|d| d.as_str()).map(str::to_owned) {
            let view = self.view.clone();
            // The editor calls this inside its own update.
            cx.defer(move |cx| {
                view.update(cx, |_, cx| cx.emit(DocEvent::UrlRequest(url))).ok();
            });
        }
        Task::ready(Ok(()))
    }
}

// ---------------------------------------------------------------------------
// Parameters on separate lines. The request sent stays the same: `ide-http` joins the lines again.

type Edits = Vec<(usize, usize, String)>;

/// The matches of `pattern` in `text` outside `{{variables}}`.
fn outside_variables<'a>(text: &'a str, pattern: &str) -> Vec<regex::Match<'a>> {
    let found = regex(&format!(r"\{{\{{.*?\}}\}}|{pattern}"));
    found.find_iter(text).filter(|m| !m.as_str().starts_with("{{")).collect()
}

/// The byte range of the lines `first..=last`, without the last line break.
fn lines(text: &str, first: u32, last: u32) -> Option<Range<usize>> {
    let start = |n: u32| match n {
        0 => Some(0),
        n => text.match_indices('\n').nth(n as usize - 1).map(|(i, _)| i + 1),
    };
    let last = start(last)?;
    Some(start(first)?..text[last..].find('\n').map_or(text.len(), |i| last + i))
}

/// Where the request target that starts at `from` ends, as `ide_http::parse` reads it.
fn target_end(text: &str, from: usize) -> usize {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| regex(r"\s+HTTP/\S*\s*$"));
    let (mut end, mut at, mut open) = (from, from, false);
    for (i, line) in text[from..].split('\n').enumerate() {
        let trimmed = line.trim();
        let goes_on = line.starts_with([' ', '\t'])
            && !trimmed.is_empty()
            && (open || trimmed.starts_with(['?', '&', '/']))
            && crate::templatehl::script_open(trimmed).is_none();
        if i > 0 && !goes_on {
            break;
        }
        if let Some(version) = VERSION.find(line) {
            return at + version.start();
        }
        end = at + line.trim_end().len();
        open = trimmed.ends_with(['?', '&']);
        at += line.len() + 1;
    }
    end
}

/// The query as `…?`, then `name=value&` on a line of its own for each parameter.
fn query_edits(text: &str, block: &HttpRequestBlock, offset: usize, indent: &str) -> Option<Edits> {
    let from = lines(text, block.line, block.line)?.start;
    let target = &text[from..target_end(text, from)];
    // At the end of a line this would read as the protocol version.
    if target.contains(" HTTP/") || target.contains("\tHTTP/") {
        return None;
    }
    let wrap = r"(?:[ \t]*\n[ \t]*)?";
    let marks = outside_variables(target, &format!("{wrap}[?&]{wrap}|#"));
    let query = marks.iter().position(|m| m.as_str().contains('?'))?;
    let fragment = marks.iter().position(|m| m.as_str() == "#").unwrap_or(marks.len());
    if fragment < query {
        return None;
    }
    let mark = marks[query].start() + marks[query].as_str().find('?')?;
    if offset < from + mark || offset > from + target.len() {
        return None;
    }
    // A later `?` is part of a value. At the start of a line, a space would be lost, and `###`, `> {%` and `%}` would
    // not be part of the URL.
    let can_start = |rest: &str| {
        let mut chars = rest.chars();
        let (first, second) = (chars.next(), chars.next());
        let marker = matches!(first, Some('<' | '>')) && second.is_some_and(char::is_whitespace);
        first.is_some_and(|c| !c.is_whitespace() && c != '#') && !marker && !rest.starts_with("%}")
    };
    let separators: Vec<_> = marks[query..fragment]
        .iter()
        .enumerate()
        .filter(|(i, m)| (*i == 0 || m.as_str().contains('&')) && can_start(&target[m.end()..]))
        .map(|(_, m)| m)
        .collect();
    if !separators.iter().any(|m| m.as_str() == "&") {
        return None;
    }
    let edit = |m: &&regex::Match| (from + m.start(), from + m.end(), format!("{}\n{indent}", m.as_str().trim()));
    Some(separators.iter().map(edit).collect())
}

/// The body as `name = value &` on a line of its own for each parameter.
fn form_edits(text: &str, block: &HttpRequestBlock, offset: usize) -> Option<Edits> {
    static MARKER: LazyLock<Regex> = LazyLock::new(|| regex(r"(?:^|[&\n])\s*(?:###|[<>]|%\})"));
    let media = block.content_type.as_deref()?.split(';').next()?.trim();
    if !media.eq_ignore_ascii_case("application/x-www-form-urlencoded") {
        return None;
    }
    let range = lines(text, block.body_start_line?, block.body_end_line?)?;
    if offset < range.start || offset > range.end {
        return None;
    }
    let body = &text[range.clone()];
    // At the start of a line these would read as a separator, a file, a response handler or the end of a script.
    if MARKER.is_match(body) {
        return None;
    }
    let mut edits = Edits::new();
    let mut separate = true;
    // The whitespace that `ide_http` drops around `&` and the first `=` of a parameter.
    for m in outside_variables(body, r"[ \t\n\x0c]*[&=][ \t\n\x0c]*") {
        let last = m.end() == body.len();
        let ampersand = m.as_str().contains('&');
        if !ampersand {
            let equals = m.start() + m.as_str().find('=')?;
            let parameter = body[..equals].rfind('&').map_or(0, |i| i + 1);
            if body[parameter..equals].contains('=') {
                continue;
            }
        }
        if ampersand && !last && !m.as_str().contains('\n') {
            separate = false;
        }
        let insert = match () {
            _ if ampersand && last => " &",
            _ if ampersand => " &\n",
            _ if last || body[m.end()..].starts_with('&') => " =",
            _ => " = ",
        };
        edits.push((range.start + m.start(), range.start + m.end(), insert.to_owned()));
    }
    (!separate).then_some(edits)
}

/// What can be put on separate lines at `offset`: the title and the edits. Nothing in a file that does not parse.
pub fn separations(text: &str, offset: usize, indent: &str) -> Vec<(&'static str, Edits)> {
    let line = text[..offset].matches('\n').count() as u32;
    let blocks = ide_http::parse::requests(text).unwrap_or_default();
    let Some(block) = blocks.iter().find(|b| b.kind == "request" && b.line <= line && line <= b.end_line) else {
        return Vec::new();
    };
    let query = query_edits(text, block, offset, indent).map(|e| ("Put query parameters on separate lines", e));
    let form = form_edits(text, block, offset).map(|e| ("Put form-urlencoded parameters on separate lines", e));
    query.into_iter().chain(form).collect()
}

pub struct Separate {
    pub indent: String,
}

impl CodeActionProvider for Separate {
    fn id(&self) -> SharedString {
        "http-separate-parameters".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        if !range.is_empty() {
            return Task::ready(Ok(Vec::new()));
        }
        let (text, indent) = (state.read(cx).text().to_string(), self.indent.clone());
        cx.background_spawn(async move {
            let stamp = stamp(&text);
            let action = |(title, edits): (&str, Edits)| {
                let caret = crate::phpintent::moved(range.start, &edits);
                let carried = Carried { stamp, edits, select: (caret, caret), also: None };
                lsp_types::CodeAction {
                    title: crate::locale::text(title).to_string(),
                    kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
                    data: serde_json::to_value(carried).ok(),
                    ..Default::default()
                }
            };
            Ok(separations(&text, range.start, &indent).into_iter().map(action).collect())
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        crate::pyintent::perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// The URL of the request for `text` with the caret at `|`.
    fn url(text: &str, language: &str) -> Option<String> {
        static SYNTAX: LazyLock<ide_language::Syntax> = LazyLock::new(ide_language::Syntax::new);
        let offset = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let literals = SYNTAX.literals(&LanguageId::new(language), &text);
        request_url_at(&text, offset, language, literals.as_deref())
    }

    #[test]
    fn a_url_in_a_string_or_configuration_file_is_found() {
        for (language, text) in [
            ("java", r#"class A { String u = "https://api.example.com/us|ers?page=2"; }"#),
            ("kotlin", r#"val u = "https://api.example.com/us|ers?page=2""#),
            ("python", r#"u = "https://api.example.com/us|ers?page=2""#),
            ("ruby", "u = 'https://api.example.com/us|ers?page=2'"),
            ("go", "package a\nvar u = \"https://api.example.com/us|ers?page=2\""),
            ("php", "<?php $u = 'https://api.example.com/us|ers?page=2';"),
            ("typescript", "const u = `https://api.example.com/us|ers?page=2`;"),
            ("json", r#"{ "u": "https://api.example.com/us|ers?page=2" }"#),
            ("yaml", "u: https://api.example.com/us|ers?page=2 # note"),
            ("yaml", r#"u: "https://api.example.com/us|ers?page=2""#),
            ("toml", r#"u = "https://api.example.com/us|ers?page=2""#),
            ("properties", "u=https://api.example.com/us|ers?page=2"),
            ("dotenv", "U=https://api.example.com/us|ers?page=2"),
        ] {
            assert_eq!(
                url(text, language).as_deref(),
                Some("https://api.example.com/users?page=2"),
                "{language}: {text}"
            );
        }
    }

    #[test]
    fn comments_code_and_unreadable_urls_offer_nothing() {
        for (language, text) in [
            ("java", "class A { // https://api.example.com/us|ers\n}"),
            ("python", "# https://api.example.com/us|ers"),
            ("yaml", "a: 1 # https://api.example.com/us|ers"),
            ("properties", "# https://api.example.com/us|ers"),
            ("xml", r#"<a xmlns="https://api.example.com/us|ers"/>"#),
            ("json", r#"{ "u": "ftp://api.example.com/us|ers" }"#),
            ("json", r#"{ "u": "https://|" }"#),
            ("json", r#"{ "u": "https://a.example.com/x", "v|": 1 }"#),
            ("go", "package a\nvar u = \"https://a.example.com/us|ers/%d/posts\""),
            ("python", r#"u = "https://a.example.com/us|ers/%(id)s""#),
            ("json", r#"{ "u": "https://a.example.com/us|ers/<id>/posts" }"#),
            ("json", r#"{ "u": "https://a.example.com/c|af\u00e9/x" }"#),
            ("json", r#"{ "u": "https://a.example.com/x|\u0020and more" }"#),
            ("json", r#"{ "u": "https://a.example.com/x|?q=[a b]&c=1" }"#),
            ("typescript", "const u = `https://a.example.com/us|ers/${page + 1}/x`;"),
            ("php", r#"<?php $u = "https://a.example.com/us|ers/$user[id]";"#),
            ("php", r#"<?php $u = "https://a.example.com/us|ers/$user->id";"#),
        ] {
            assert_eq!(url(text, language), None, "{language}: {text}");
        }
    }

    #[test]
    fn the_url_at_the_caret_of_several() {
        let json = |text: &str| url(&format!(r#"{{ "u": "{text}" }}"#), "json").unwrap();
        assert_eq!(json("|http://a.example.com/1 http://b.example.com/2"), "http://a.example.com/1");
        assert_eq!(json("http://a.example.com/1| http://b.example.com/2"), "http://a.example.com/1");
        assert_eq!(json("http://a.example.com/1 http://b.exa|mple.com/2"), "http://b.example.com/2");
        let list = |text: &str| url(text, "dotenv").unwrap();
        assert_eq!(list("O=https://a.exam|ple.com,https://b.example.com"), "https://a.example.com");
        assert_eq!(list("O=https://a.example.com;https://b.exam|ple.com"), "https://b.example.com");
        assert_eq!(
            list("O=https://a.example.com/log|in?next=https://b.example.com"),
            "https://a.example.com/login?next=https://b.example.com"
        );
    }

    #[test]
    fn interpolated_names_become_variables() {
        for (language, text, wanted) in [
            (
                "typescript",
                "const u = `https://${ho|st}/users/${user.id}/posts`;",
                "https://{{host}}/users/{{user.id}}/posts",
            ),
            ("typescript", "const u = `https://a.b/Prod|ucts(${id})/x`;", "https://a.b/Products({{id}})/x"),
            ("typescript", r#"const u = "https://a.b/us|ers?$top=1";"#, "https://a.b/users?$top=1"),
            ("python", r#"u = f"https://a.b/us|ers/{user_id}""#, "https://a.b/users/{{user_id}}"),
            ("python", r##"u = f"https://a.b/|#{section}""##, "https://a.b/#{{section}}"),
            ("ruby", r##"u = "https://a.b/us|ers/#{id}""##, "https://a.b/users/{{id}}"),
            ("json", r#"{ "u": "https://a.b/us|ers/{{id}}" }"#, "https://a.b/users/{{id}}"),
            ("kotlin", r#"val u = "https://a.b/us|ers/$id/posts""#, "https://a.b/users/{{id}}/posts"),
            ("php", r#"<?php $u = "https://a.b/us|ers/$id";"#, "https://a.b/users/{{id}}"),
            ("php", "<?php $u = 'https://a.b/us|ers?$top=1';", "https://a.b/users?$top=1"),
            ("dotenv", "U=https://$HOST/us|ers", "https://{{HOST}}/users"),
            ("yaml", "u: https://a.b/|${{github.sha}}/x", "https://a.b/{{github.sha}}/x"),
        ] {
            assert_eq!(url(text, language).as_deref(), Some(wanted), "{language}: {text}");
        }
    }

    #[test]
    fn escapes_are_decoded_and_the_url_ends_where_the_text_goes_on() {
        assert_eq!(
            url(r#"{ "u": "https:\/\/a.example.com\/us|ers?a=1\u0026b=2" }"#, "json").unwrap(),
            "https://a.example.com/users?a=1&b=2"
        );
        assert_eq!(
            url(r#"const a = <a href="https://a.example.com/us|ers?a=1&amp;b=2" />;"#, "typescriptreact").unwrap(),
            "https://a.example.com/users?a=1&b=2"
        );
        assert_eq!(
            url(r"u=https\://a.example.com/us|ers?a\=1", "properties").unwrap(),
            "https://a.example.com/users?a=1"
        );
        for (text, wanted) in [
            ("See https://a.example.com/us|ers.", "https://a.example.com/users"),
            ("(https://a.example.com/us|ers)", "https://a.example.com/users"),
            (r"https://a.example.com/us|ers\n", "https://a.example.com/users"),
            ("https://a.example.com/Foo_(b|ar)", "https://a.example.com/Foo_(bar)"),
            (
                "https://a.example.com/us|ers?ids[]=1&filter[name]=x&only=[1,2]",
                "https://a.example.com/users?ids[]=1&filter[name]=x&only=[1,2]",
            ),
            ("http://[::1]:8080/us|ers", "http://[::1]:8080/users"),
        ] {
            assert_eq!(url(&format!(r#"{{ "u": "{text}" }}"#), "json").as_deref(), Some(wanted), "{text}");
        }
    }

    /// `text`, the caret at `|`, once the only offered action is made.
    fn separated(text: &str) -> Option<(&'static str, String)> {
        let offset = text.find('|').unwrap();
        let mut text = text.replacen('|', "", 1);
        let mut found = separations(&text, offset, "    ");
        assert!(found.len() < 2, "{text}");
        let (title, edits) = found.pop()?;
        for (from, to, insert) in edits.into_iter().rev() {
            text.replace_range(from..to, &insert);
        }
        Some((title, text))
    }

    #[test]
    fn query_parameters_get_lines_of_their_own() {
        for (before, after) in [
            (
                "GET https://example.com:8080/get?firstname=John&last|name=Doe&town=Freetown\nAccept: */*",
                "GET https://example.com:8080/get?\n    firstname=John&\n    lastname=Doe&\n    town=Freetown\nAccept: */*",
            ),
            ("https://example.com/?a=1|&b=2", "https://example.com/?\n    a=1&\n    b=2"),
            ("GET /x?a=1|&b=2 HTTP/1.1", "GET /x?\n    a=1&\n    b=2 HTTP/1.1"),
            ("GET {{host?a&b}}/x?a={{b&c}}|&{{d}}=2", "GET {{host?a&b}}/x?\n    a={{b&c}}&\n    {{d}}=2"),
            ("GET /x?a=1|&b=2#c&d", "GET /x?\n    a=1&\n    b=2#c&d"),
            ("GET /x?a=b?c|&d=2", "GET /x?\n    a=b?c&\n    d=2"),
            ("GET /x?a|&&b&", "GET /x?\n    a&\n    &\n    b&"),
            ("GET /x?a=1|&b=2& c=3", "GET /x?\n    a=1&\n    b=2& c=3"),
            ("GET /x?a=1|&b=2&###", "GET /x?\n    a=1&\n    b=2&###"),
            ("GET /x?a=1&\n\tb=2|&c=3\nA: b", "GET /x?\n    a=1&\n    b=2&\n    c=3\nA: b"),
            ("GET /x\n  /y\n  ?a=1|&b=2\n  &c=3\nA: b&c", "GET /x\n  /y?\n    a=1&\n    b=2&\n    c=3\nA: b&c"),
            ("GET /a?a=1&b=2\n###\nGET /b?c=3|&d=4", "GET /a?a=1&b=2\n###\nGET /b?\n    c=3&\n    d=4"),
        ] {
            let wanted = ("Put query parameters on separate lines", after.to_owned());
            assert_eq!(separated(before), Some(wanted), "{before}");
        }
        for text in [
            "GET /|x?a=1&b=2",
            "GET /x?a=1&b=2\nA|: b&c",
            "GET /x?a=1&b=2 HTTP|/1.1",
            "GET /x?a=1|",
            "GET /x?a=1|&",
            "GET /x?q=a HTTP/2|&b=2",
            "GET /x|&a=1&b=2",
            "GET /x#?a=1|&b=2",
            "GET /x?\n  a=1|&\n  b=2",
            "GET /x\n  ?a=1|\n  &b=2",
        ] {
            assert_eq!(separated(text), None, "{text}");
        }
    }

    #[test]
    fn form_parameters_get_lines_of_their_own() {
        let head = "POST https://example.com/post\nContent-Type: Application/x-www-form-urlencoded; charset=UTF-8\n\n";
        for (before, after) in [
            ("key1=value1&ke|y2=value2&key3=value3", "key1 = value1 &\nkey2 = value2 &\nkey3 = value3"),
            ("a=|&b&&c=1&", "a = &\nb &\n &\nc = 1 &"),
            ("a=b=c|&d=e==", "a = b=c &\nd = e=="),
            ("a={{x=1&y}}|&{{n=m}}=2", "a = {{x=1&y}} &\n{{n=m}}=2"),
            ("a = 1 &\nb=2|& c = 3", "a = 1 &\nb = 2 &\nc = 3"),
        ] {
            let wanted = ("Put form-urlencoded parameters on separate lines", format!("{head}{after}"));
            assert_eq!(separated(&format!("{head}{before}")), Some(wanted), "{before}");
        }
        let plain = "POST /x\nContent-Type: text/plain\n\na=1|&b=2";
        assert_eq!(separated(plain), None);
        for body in
            ["a=1|", "a=1|&\nb=2", "a=1|&<=2", ">=1|&b=2", "a=1|&%}=2", "a=1|&###b=2", "a=1|&b=2&\n< ./rest.txt"]
        {
            assert_eq!(separated(&format!("{head}{body}")), None, "{body}");
        }
    }
}
