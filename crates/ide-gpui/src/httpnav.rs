//! Go to Declaration on the URL of a request in an `.http` file: the handlers of the endpoints it reaches, matched by
//! method and path.

use ide_core::{IdeResult, Location, Pos};
use ide_host::Host;
use ide_host::ops::routes::{self, Endpoint};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

/// The request line at a position: its method and the path of its URL.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub method: String,
    pub path: String,
    /// The path in the text; the whole URL when it has none.
    pub range: Range<usize>,
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a constant pattern")
}

fn standard(method: &str) -> bool {
    ide_http::parse::METHODS.contains(&method)
}

/// The request whose URL covers `offset`.
pub fn target_at(text: &str, offset: usize) -> Option<Target> {
    static LINE: LazyLock<Regex> = LazyLock::new(|| regex(r"^\s*(?:([A-Z][A-Z0-9_-]*)\s+)?(\S+)"));
    static ORIGIN: LazyLock<Regex> = LazyLock::new(|| regex(r"^(?:https?://[^/\s?#]+|\{\{[^}]+\}\})"));
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line = text[start..].split('\n').next()?;
    let found = LINE.captures(line)?;
    let (method, url) = (found.get(1).map(|m| m.as_str()), found.get(2)?);
    // `NOTE: /a` in a body: an extension method has to stand where a request starts.
    if method.is_some_and(|m| !standard(m)) && !crate::httpedit::at_directive(&text[..start]) {
        return None;
    }
    // A `{{host}}` variable stands for the scheme and host only before a path.
    let origin = ORIGIN.find(url.as_str()).map(|m| m.end());
    let origin = origin.filter(|end| url.as_str().starts_with("http") || url.as_str()[*end..].starts_with('/'));
    if origin.is_none() && !(method.is_some() && url.as_str().starts_with('/')) {
        return None;
    }
    let (from, to) = (start + url.start(), start + url.end());
    if offset < from || offset > to {
        return None;
    }
    let from_path = from + origin.unwrap_or(0);
    let path = text[from_path..to].split(['?', '#']).next().unwrap_or_default();
    Some(Target {
        method: method.unwrap_or("GET").to_owned(),
        path: if path.is_empty() { "/" } else { path }.to_owned(),
        range: if path.is_empty() { from..to } else { from_path..from_path + path.len() },
    })
}

fn segments(path: &str) -> Vec<&str> {
    path.split('/').filter(|s| !s.is_empty()).collect()
}

/// `segment` without its percent-encoding, or as written when it isn't valid (`50%`).
fn decoded(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        let digit = |at: usize| bytes.get(at).and_then(|b| (*b as char).to_digit(16));
        let (Some(high), Some(low)) = (digit(i + 1), digit(i + 2)) else { return segment.to_owned() };
        out.push((high * 16 + low) as u8);
        i += 3;
    }
    String::from_utf8(out).unwrap_or_else(|_| segment.to_owned())
}

/// Whether `segment` fits the mapping segment `pattern`, which may have text around its variables: `{name}.json`.
fn segment_matches(segment: &str, pattern: &str) -> bool {
    /// `{var}` (`{var:\d{4}}` too) or `*`.
    static WILDCARD: LazyLock<Regex> = LazyLock::new(|| regex(r"\{[^{}]*(?:\{[^{}]*\}[^{}]*)*\}|\*"));
    let mut source = String::from("(?s)^");
    let mut at = 0;
    for m in WILDCARD.find_iter(pattern) {
        source += &regex::escape(&pattern[at..m.start()]);
        source += if m.as_str() == "*" { ".*" } else { ".+" };
        at = m.end();
    }
    if at == 0 {
        return segment == pattern;
    }
    source += &regex::escape(&pattern[at..]);
    source.push('$');
    Regex::new(&source).is_ok_and(|r| r.is_match(segment))
}

/// How the segments of a request match those of a mapping: `{var}`, `*` and `**` in the mapping, `{{var}}` in the
/// request.
fn matches(request: &[&str], pattern: &[&str]) -> bool {
    let Some((p, rest)) = pattern.split_first() else { return request.is_empty() };
    if *p == "**" {
        return (0..=request.len()).any(|i| matches(&request[i..], rest));
    }
    let Some((r, more)) = request.split_first() else { return false };
    let whole = |s: &str, open: &str, close: &str| {
        s.strip_prefix(open).and_then(|s| s.strip_suffix(close)).is_some_and(|name| !name.contains('}'))
    };
    (whole(p, "{", "}") || whole(r, "{{", "}}") || segment_matches(&decoded(r), p)) && matches(more, rest)
}

/// The endpoints `method` `path` reaches: those of the exact path, else of the path after a context path.
pub fn endpoints_for<'a>(endpoints: &'a [Endpoint], method: &str, path: &str) -> Vec<&'a Endpoint> {
    let request = segments(path);
    let same = |e: &&Endpoint| e.method == method || (standard(method) && e.method == "ANY");
    let candidates: Vec<(&Endpoint, Vec<&str>)> =
        endpoints.iter().filter(same).map(|e| (e, segments(&e.url))).collect();
    for skip in 0..request.len().max(1) {
        let found: Vec<_> =
            candidates.iter().filter(|(_, pattern)| matches(&request[skip..], pattern)).map(|(e, _)| *e).collect();
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

pub async fn definitions(host: &Host, window: &str, target: &Target) -> IdeResult<Vec<Location>> {
    if !host.project(window)?.is_trusted() {
        return Ok(Vec::new());
    }
    let endpoints = routes::routes_list(host, window).await?;
    let place = |e: &Endpoint| {
        let end = e.col + e.method_name.encode_utf16().count() as u32;
        Location {
            path: e.path.clone(),
            range: ide_core::Range::new(Pos::new(e.line, e.col), Pos::new(e.line, end)),
            uri: None,
        }
    };
    Ok(endpoints_for(&endpoints, &target.method, &target.path).into_iter().map(place).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry((method, url, name): &(&str, &str, &str)) -> Endpoint {
        Endpoint {
            method: (*method).into(),
            framework: "Spring".into(),
            url: (*url).into(),
            controller: "C".into(),
            method_name: (*name).into(),
            path: std::path::PathBuf::from("/p/C.java").into(),
            line: 3,
            col: 4,
            query: Vec::new(),
            body: false,
        }
    }

    fn names(endpoints: &[(&str, &str, &str)], method: &str, path: &str) -> Vec<String> {
        let endpoints: Vec<_> = endpoints.iter().map(entry).collect();
        endpoints_for(&endpoints, method, path).iter().map(|e| e.method_name.clone()).collect()
    }

    #[test]
    fn the_path_of_the_url_at_the_caret() {
        let text = "### Next\nGET http://localhost:19210/api/config?x=1\nContent-Type: application/json\n\n###\n\
            POST {{host}}/api/orders/{{id}}/items\nhttp://localhost:8080/health\nGET /relative/path\n\
            GET http://localhost\n###\nPROPFIND /dav\n\nNOTE /dav";
        let at = |s: &str| target_at(text, text.find(s).unwrap() + 1);
        let found = |s: &str| at(s).map(|t| (t.method, t.path));
        let some = |m: &str, p: &str| Some((m.to_owned(), p.to_owned()));
        assert_eq!(found("/api/config"), some("GET", "/api/config"));
        assert_eq!(&text[at("localhost:19210").unwrap().range], "/api/config");
        assert_eq!(found("orders"), some("POST", "/api/orders/{{id}}/items"));
        assert_eq!(found("health"), some("GET", "/health"));
        assert_eq!(found("relative"), some("GET", "/relative/path"));
        assert_eq!(found("localhost\n"), some("GET", "/"));
        assert_eq!(found("/dav"), some("PROPFIND", "/dav"));
        for none in ["Next", "Content", "GET", "NOTE", "NOTE /d"] {
            assert_eq!(found(none), None, "{none}");
        }
        assert_eq!(target_at(text, text.len()), None);
    }

    #[test]
    fn a_request_reaches_the_mapping_of_its_method_and_path() {
        let all = [
            ("GET", "/api/cockpit/config", "getConfig"),
            ("POST", "/api/cockpit/config", "saveConfig"),
            ("POST", "/api/orders/{id}/items", "addItem"),
            ("GET", "/files/**", "file"),
            ("ANY", "/any", "any"),
            ("GET", "/", "home"),
        ];
        assert_eq!(names(&all, "GET", "/api/cockpit/config"), ["getConfig"]);
        assert_eq!(names(&all, "POST", "/api/orders/{{id}}/items"), ["addItem"]);
        assert_eq!(names(&all, "POST", "/api/orders/42/items"), ["addItem"]);
        assert_eq!(names(&all, "GET", "/files/a/b.txt"), ["file"]);
        assert_eq!(names(&all, "DELETE", "/any"), ["any"]);
        assert_eq!(names(&all, "GET", "/app/api/cockpit/config"), ["getConfig"]);
        assert_eq!(names(&all, "GET", "/"), ["home"]);
        for (method, path) in [("PUT", "/api/cockpit/config"), ("GET", "/api/cockpit"), ("PROPFIND", "/any")] {
            assert!(names(&all, method, path).is_empty(), "{method} {path}");
        }
    }

    #[test]
    fn a_bare_percent_is_text() {
        let all = [
            ("GET", "/api/discounts/active", "active"),
            ("GET", "/api/discounts/{name}", "discount"),
            ("GET", "/api/discounts/{name}/items", "items"),
            ("GET", "/reports/100%/summary", "summary"),
            ("GET", "/a b", "space"),
        ];
        let names = |path: &str| names(&all, "GET", path);
        assert_eq!(names("/api/discounts/50%"), ["discount"]);
        assert_eq!(names("/shop/api/discounts/50%/items"), ["items"]);
        // `%D6%D0` is GBK, not UTF-8.
        assert_eq!(names("/api/discounts/%D6%D0"), ["discount"]);
        assert_eq!(names("/reports/100%/summary"), ["summary"]);
        assert!(names("/reports/99%/summary").is_empty());
        assert_eq!(names("/a%20b"), ["space"]);
        assert_eq!(names("/%61pi/discounts/active"), ["active", "discount"]);
    }

    #[test]
    fn variables_may_be_a_part_of_their_segment() {
        let all = [
            ("GET", "/reports/{name}.json", "json"),
            ("GET", "/calendar/{year}-{month}/events", "month"),
            ("GET", r"/years/{year:\d{4}}", "year"),
            ("GET", "/jobs/{id}:cancel", "cancel"),
            ("GET", "/pages/*.html", "page"),
            ("GET", "/c++/{id}(draft)", "draft"),
            ("GET", "/open/{id", "unclosed"),
        ];
        let names = |path: &str| names(&all, "GET", path);
        for (path, name) in [
            ("/reports/sales.json", "json"),
            ("/shop/reports/sales.json", "json"),
            ("/reports/{{name}}.json", "json"),
            ("/reports/{{report}}", "json"),
            ("/reports/50%.json", "json"),
            ("/calendar/2026-12/events", "month"),
            ("/years/2026", "year"),
            ("/jobs/42:cancel", "cancel"),
            ("/pages/index.html", "page"),
            ("/c++/7(draft)", "draft"),
            ("/open/{id", "unclosed"),
        ] {
            assert_eq!(names(path), [name], "{path}");
        }
        // The text around the variables is literal, and a variable is never empty.
        for path in [
            "/reports/sales.xml",
            "/reports/sales-json",
            "/reports/sales.json.bak",
            "/reports/.json",
            "/reports/2026/sales.json",
            "/calendar/2026/events",
            "/ccc/7(draft)",
            "/open/42",
        ] {
            assert!(names(path).is_empty(), "{path}");
        }
    }
}
