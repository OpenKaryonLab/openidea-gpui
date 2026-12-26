//! Completion in `.http` files: the method that starts a request, and the script API inside `< {% … %}` and
//! `> {% … %}` blocks. Where a request can start is also where its live templates apply.

use crate::templatehl::{address, http, request_method, script_open};
use std::ops::Range;

/// The context of the live templates that write a request.
pub const REQUEST: &str = "http-request";

/// An offered name; `insert` is a snippet.
#[derive(Debug, PartialEq)]
pub struct Item {
    pub label: &'static str,
    pub insert: String,
    /// The parameters of a method, in parentheses; none for a property or keyword.
    pub params: Option<String>,
    pub keyword: bool,
}

/// Whether the last line of `before` stands where a request line or directive is read: not inside a script, nor in the
/// headers or body below a request line.
pub(crate) fn at_directive(before: &str) -> bool {
    let (mut script, mut request) = (false, false);
    let mut free = true;
    for line in before.split('\n') {
        free = !script && !request;
        if line.trim_start().starts_with("###") {
            (script, request) = (false, false);
            continue;
        }
        let open = if script { None } else { script_open(line) };
        if script || open.is_some() {
            script = !line[open.map_or(0, |(at, _)| at)..].contains("%}");
        } else if request_method(line.trim_start()).is_some() || address(line.trim_start()) {
            request = true;
        }
    }
    free
}

/// Where the method typed at `offset` starts; none when no request can start on this line.
fn method_start(text: &str, offset: usize) -> Option<usize> {
    let before = &text[..offset];
    let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
    let word = line.trim_start_matches([' ', '\t']);
    let rest = text[offset..].split('\n').next().unwrap_or_default();
    (word.bytes().all(|b| b.is_ascii_alphabetic()) && rest.trim().is_empty() && at_directive(before))
        .then(|| offset - word.len())
}

/// Whether the live templates of requests apply at `offset`. Not on an indented line: the lines of the template would
/// take the indent, which a multipart boundary can't have.
pub fn starts_request(text: &str, offset: usize) -> bool {
    method_start(text, offset).is_some_and(|at| at == 0 || text.as_bytes()[at - 1] == b'\n')
}

/// A supported name: its parameters if it is a method, and the members of it or of its result.
struct Api(&'static str, Option<&'static str>, Members);
type Members = fn() -> &'static [Api];

const NONE: Members = || &[];

const fn property(name: &'static str, members: Members) -> Api {
    Api(name, None, members)
}

const fn method(name: &'static str, params: &'static str, members: Members) -> Api {
    Api(name, Some(params), members)
}

// These mirror the objects `ide-http` defines in script.rs and pre_request.rs, without the names that only report
// "not supported".
const GLOBALS: Members = || {
    const M: &[Api] = &[
        method("set", "name, value", NONE),
        method("get", "name", NONE),
        method("isEmpty", "", NONE),
        method("clear", "name", NONE),
        method("clearAll", "", NONE),
    ];
    M
};
const CONSOLE: Members = || {
    const M: &[Api] = &[method("log", "text", NONE)];
    M
};

const HANDLER: Members = || {
    const CLIENT: &[Api] = &[
        property("global", GLOBALS),
        method("test", "name, function", NONE),
        method("assert", "condition, message", NONE),
        method("log", "text", NONE),
        method("exit", "", NONE),
    ];
    const HEADERS: &[Api] = &[method("valueOf", "name", NONE), method("valuesOf", "name", NONE)];
    const CONTENT_TYPE: &[Api] = &[property("mimeType", NONE), property("charset", NONE)];
    const RESPONSE: &[Api] = &[
        property("status", NONE),
        property("statusText", NONE),
        property("body", NONE),
        property("headers", || HEADERS),
        property("contentType", || CONTENT_TYPE),
        method("cookies", "", NONE),
        method("cookiesByName", "name", NONE),
    ];
    const M: &[Api] = &[property("client", || CLIENT), property("response", || RESPONSE), property("console", CONSOLE)];
    M
};

const DIGEST: Members = || {
    const M: &[Api] = &[method("toHex", "", NONE), method("toBase64", "urlSafe", NONE)];
    M
};
const HASH: Members = || {
    const M: &[Api] = &[
        method("updateWithText", "text, encoding", HASH),
        method("updateWithHex", "data", HASH),
        method("updateWithBase64", "data, urlSafe", HASH),
        method("digest", "", DIGEST),
    ];
    M
};
const HMAC: Members = || {
    const M: &[Api] = &[
        method("withTextSecret", "secret, encoding", HMAC),
        method("withHexSecret", "data", HMAC),
        method("withBase64Secret", "data, urlSafe", HMAC),
        method("updateWithText", "text, encoding", HMAC),
        method("updateWithHex", "data", HMAC),
        method("updateWithBase64", "data, urlSafe", HMAC),
        method("digest", "", DIGEST),
    ];
    M
};

const PRE_REQUEST: Members = || {
    const CLIENT: &[Api] = &[property("global", GLOBALS), method("log", "text", NONE), method("exit", "", NONE)];
    const RAW: &[Api] = &[method("getRaw", "", NONE), method("tryGetSubstituted", "", NONE)];
    const HEADER: &[Api] =
        &[property("name", NONE), method("getRawValue", "", NONE), method("tryGetSubstitutedValue", "", NONE)];
    const HEADERS: &[Api] = &[method("all", "", NONE), method("findByName", "name", || HEADER)];
    const ENVIRONMENT: &[Api] = &[method("get", "name", NONE)];
    const REQUEST: &[Api] = &[
        property("method", NONE),
        property("url", || RAW),
        property("headers", || HEADERS),
        property("body", || RAW),
        method("cookiesByName", "name", NONE),
        property("environment", || ENVIRONMENT),
        property("variables", GLOBALS),
    ];
    const HMACS: &[Api] = &[
        method("sha1", "", HMAC),
        method("sha256", "", HMAC),
        method("sha384", "", HMAC),
        method("sha512", "", HMAC),
        method("md5", "", HMAC),
    ];
    const CRYPTO: &[Api] = &[
        method("sha1", "", HASH),
        method("sha256", "", HASH),
        method("sha384", "", HASH),
        method("sha512", "", HASH),
        method("md5", "", HASH),
        property("hmac", || HMACS),
    ];
    const M: &[Api] = &[
        property("client", || CLIENT),
        property("request", || REQUEST),
        property("crypto", || CRYPTO),
        property("console", CONSOLE),
    ];
    M
};

/// The kind of the inline script around the end of `before`: `<` runs before the request, `>` handles the response.
fn script_at(before: &str) -> Option<char> {
    let mut kind = None;
    for line in before.split('\n') {
        if line.trim_start().starts_with("###") {
            kind = None;
            continue;
        }
        let open = if kind.is_none() { script_open(line) } else { None };
        kind = kind.or(open.map(|(_, k)| k));
        if line[open.map_or(0, |(at, _)| at)..].contains("%}") {
            kind = None;
        }
    }
    kind
}

fn identifier(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$')
}

/// The names joined by dots that end `line`, each with whether it is called (its arguments hold no parentheses), and
/// the name being typed. None after something else than such a path.
fn path_before(line: &str) -> Option<(Vec<(&str, bool)>, &str)> {
    let typed = &line[line.trim_end_matches(identifier).len()..];
    let mut rest = line[..line.len() - typed.len()].trim_end();
    let mut steps = Vec::new();
    while let Some(before) = rest.strip_suffix('.') {
        let before = before.trim_end();
        let (named, called) = match before.strip_suffix(')') {
            Some(call) => (&call[..call.rfind(['(', ')']).filter(|i| call[*i..].starts_with('('))?], true),
            None => (before, false),
        };
        let name = &named[named.trim_end_matches(identifier).len()..];
        if name.is_empty() {
            return None;
        }
        steps.push((name, called));
        rest = named[..named.len() - name.len()].trim_end();
    }
    steps.reverse();
    Some((steps, typed))
}

fn script_items(text: &str, offset: usize, explicit: bool) -> Option<(Range<usize>, Vec<Item>)> {
    let before = &text[..offset];
    let line = &before[before.rfind('\n').map_or(0, |i| i + 1)..];
    let kind = script_at(before)?;
    let (steps, typed) = path_before(line)?;
    if steps.is_empty() && typed.is_empty() && !explicit {
        return None;
    }
    let (_, _, tokens) = http(text);
    let quoted = |name: &str| matches!(name, "string" | "comment");
    if offset > 0 && tokens.iter().any(|(r, name)| r.contains(&(offset - 1)) && quoted(name)) {
        return None;
    }
    let mut members = if kind == '<' { PRE_REQUEST } else { HANDLER };
    for (name, called) in steps {
        // A method's result is reached by calling it, a property's members by its name alone.
        members = members().iter().find(|api| api.0 == name && api.1.is_some() == called)?.2;
    }
    let called = text[offset..].starts_with('(');
    let items = members().iter().map(|Api(label, params, _)| Item {
        label,
        insert: match params {
            Some("") if !called => format!("{label}()"),
            Some(_) if !called => format!("{label}($1)$0"),
            _ => (*label).to_owned(),
        },
        params: params.map(|p| format!("({p})")),
        keyword: false,
    });
    let items: Vec<Item> = items.collect();
    (!items.is_empty()).then_some((offset - typed.len()..offset, items))
}

/// What an `.http` file offers at `offset`, and what it replaces. Without a typed character only when `explicit`.
pub fn complete(text: &str, offset: usize, explicit: bool) -> Option<(Range<usize>, Vec<Item>)> {
    if let Some(start) = method_start(text, offset) {
        if start == offset && !explicit {
            return None;
        }
        let items = ide_http::parse::METHODS.iter().map(|label| Item {
            label,
            insert: format!("{label} "),
            params: None,
            keyword: true,
        });
        return Some((start..offset, items.collect()));
    }
    script_items(text, offset, explicit)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Completes at `|`.
    fn at(text: &str, explicit: bool) -> Option<(Range<usize>, Vec<Item>)> {
        let offset = text.find('|').unwrap();
        complete(&text.replacen('|', "", 1), offset, explicit)
    }

    fn labels(text: &str) -> Option<Vec<&'static str>> {
        Some(at(text, false)?.1.iter().map(|i| i.label).collect())
    }

    fn pre(code: &str) -> String {
        format!("< {{%\n{code}\n%}}\nGET https://example.test/a\n")
    }

    fn handler(code: &str) -> String {
        format!("GET https://example.test/a\n\n> {{%\n{code}\n%}}\n")
    }

    #[test]
    fn each_kind_of_script_offers_what_it_supports() {
        assert_eq!(labels(&pre("client.|")).unwrap(), ["global", "log", "exit"]);
        assert_eq!(labels(&handler("client.|")).unwrap(), ["global", "test", "assert", "log", "exit"]);
        assert_eq!(
            labels(&pre("request.|")).unwrap(),
            ["method", "url", "headers", "body", "cookiesByName", "environment", "variables"]
        );
        assert_eq!(labels(&handler("request.|")), None);
        assert_eq!(labels(&pre("response.|")), None);
        assert!(labels(&handler("response.|")).unwrap().contains(&"status"));
        assert_eq!(labels(&pre("c|")).unwrap(), ["client", "request", "crypto", "console"]);
        assert_eq!(labels(&handler("c|")).unwrap(), ["client", "response", "console"]);
    }

    #[test]
    fn members_and_calls_are_followed() {
        assert_eq!(labels(&pre("request.variables.s|")).unwrap(), ["set", "get", "isEmpty", "clear", "clearAll"]);
        assert_eq!(
            labels(&pre("request.headers.findByName(\"a.b\").|")).unwrap(),
            ["name", "getRawValue", "tryGetSubstitutedValue"]
        );
        let digest = "crypto.hmac.sha256().withTextSecret(\"k\").digest().|";
        assert_eq!(labels(&pre(digest)).unwrap(), ["toHex", "toBase64"]);
        assert!(!labels(&pre("crypto.sha256().|")).unwrap().contains(&"withTextSecret"));
        // Not a call, not an object, or unknown.
        for code in ["crypto.sha256.|", "client.log.|", "request.nope.|", "my.client.|", "\"a\".|", "f(g()).|"] {
            assert_eq!(labels(&pre(code)), None, "{code}");
        }
        // What a property holds isn't known.
        assert_eq!(labels(&handler("response.body.|")), None);
    }

    #[test]
    fn strings_comments_and_the_rest_of_the_file_have_no_script_names() {
        assert_eq!(labels(&pre("const a = \"client.|\";")), None);
        assert_eq!(labels(&pre("// client.|")), None);
        assert_eq!(labels("GET https://client.|\n"), None);
        assert_eq!(labels(&format!("{}client.|", pre("let a"))), None);
        assert!(labels("GET https://example.test/a\n\n> {% client.| %}\n").unwrap().contains(&"test"));
        assert_eq!(labels(&pre("|")), None);
        assert!(at(&pre("|"), true).unwrap().1.iter().any(|i| i.label == "client"));
    }

    #[test]
    fn the_script_around_a_position() {
        let text = "< {% a %}\nGET /\n\n> {%\nb\n### next\nc";
        let at = |s: &str| script_at(&text[..text.find(s).unwrap()]);
        assert_eq!(at("a"), Some('<'));
        assert_eq!(at("GET"), None);
        assert_eq!(at("b"), Some('>'));
        assert_eq!(script_at(text), None);
    }

    #[test]
    fn a_method_takes_its_parentheses_along() {
        let insert = |code: &str, label: &str| {
            at(&pre(code), false).unwrap().1.into_iter().find(|i| i.label == label).unwrap().insert
        };
        assert_eq!(insert("client.l|", "log"), "log($1)$0");
        assert_eq!(insert("client.e|", "exit"), "exit()");
        assert_eq!(insert("client.l|(1)", "log"), "log");
        assert_eq!(insert("client.g|", "global"), "global");
    }

    #[test]
    fn a_method_starts_a_request() {
        let start = |text: &str| method_start(&text.replacen('|', "", 1), text.find('|').unwrap());
        assert_eq!(start("P|"), Some(0));
        assert_eq!(start("GET http://x/a\n\n### Next\nP|"), Some(25));
        assert_eq!(start("### Next\n# @name create\n\n  po|\n\n###\nGET http://x/b"), Some(27));
        assert_eq!(start("###\n< {% client.log(1) %}\n|"), Some(26));
        for text in [
            "POST http://x/a\nAcc|",
            "PROPFIND http://x/a\nAcc|",
            "POST http://x/a\n\nP|",
            "< {%\n  P|\n%}\nGET http://x/a",
            "# P|",
            "P| http://x/a",
        ] {
            assert_eq!(start(text), None, "{text}");
        }
        assert_eq!(labels("P|").unwrap()[..2], ["GET", "POST"]);
        assert_eq!(labels("|"), None);
    }

    #[test]
    fn templates_apply_where_an_unindented_request_can_start() {
        let starts = |text: &str| starts_request(&text.replacen('|', "", 1), text.find('|').unwrap());
        for text in ["|", "gtr|", "GET http://x/a\n\n### Next\ngtr|", "< {% client.log(1) %}\ngtr|"] {
            assert!(starts(text), "{text}");
        }
        for text in ["GET http://x/a\ngtr|", "# gtr|", "GET gtr|", "gtr| http://x/a", "### Next\n  gtr|"] {
            assert!(!starts(text), "{text}");
        }
    }
}
