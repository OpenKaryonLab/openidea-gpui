//! What the conversation shows that isn't layout: links to the project's files in replies (`symbolLinks`), tool kinds,
//! elapsed times, and which entries a find matches (`conversation.ts`).

use ide_agent::AgentEntry;
use regex::Regex;
use std::sync::LazyLock;

/// The scheme of the links `linkify` makes; the rest is the path as the reply wrote it, then `:line[:column]`.
pub const FILE_LINK: &str = "openidea-file:";

/// `markdown` with every `path`, `path:line` or `path:line:column` that names an existing file (`exists`) made a link to
/// it, and every inline code span that is a web address (`web_url`). Fenced code blocks, other inline code and existing
/// links are left alone.
pub fn linkify(markdown: &str, exists: &mut impl FnMut(&str) -> bool) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut fence: Option<&str> = None;
    for line in markdown.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker = ["```", "~~~"].into_iter().find(|m| trimmed.starts_with(m));
        match (fence, marker) {
            (None, Some(m)) => fence = Some(m),
            (Some(open), Some(m)) if m == open => fence = None,
            _ => {}
        }
        if fence.is_some() || marker.is_some() {
            out.push_str(line);
            continue;
        }
        // Odd segments between backticks are inline code.
        let segments: Vec<&str> = line.split('`').collect();
        for (i, segment) in segments.iter().enumerate() {
            let code = i % 2 == 1;
            // A span closed by one backtick, not already the text of a link.
            let url =
                (code && i + 1 < segments.len() && !segments[i - 1].ends_with('[')).then(|| web_url(segment)).flatten();
            if let Some(url) = url {
                out.push_str(&format!("[`{url}`](<{url}>)"));
                continue;
            }
            let after_url = i > 1 && !code && !segments[i - 2].ends_with('[') && web_url(segments[i - 1]).is_some();
            if i > 0 && !after_url {
                out.push('`');
            }
            if code {
                out.push_str(segment);
            } else {
                link_segment(segment, exists, &mut out);
            }
        }
    }
    out
}

/// The `http:` or `https:` address `text` is, whole: no command, credentials, or template (`https://<host>/api`).
pub fn web_url(text: &str) -> Option<&str> {
    let url = text.trim();
    let scheme =
        ["https://", "http://"].into_iter().find(|s| url.get(..s.len()).is_some_and(|u| u.eq_ignore_ascii_case(s)))?;
    if url.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '<' | '>' | '{' | '}' | '*' | '\\' | '`' | '"' | '\'' | '\u{2026}')
    }) {
        return None;
    }
    let rest = &url[scheme.len()..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.contains('@') {
        return None;
    }
    let (host, port) = match authority.strip_prefix('[') {
        Some(v6) => {
            let (host, after) = v6.split_once(']')?;
            host.parse::<std::net::Ipv6Addr>().ok()?;
            (None, if after.is_empty() { None } else { Some(after.strip_prefix(':')?) })
        }
        None => match authority.split_once(':') {
            Some((host, port)) => (Some(host), Some(port)),
            None => (Some(authority), None),
        },
    };
    if port.is_some_and(|p| p.parse::<u16>().is_err()) {
        return None;
    }
    if let Some(host) = host {
        let label = |l: &str| {
            !l.is_empty()
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        };
        let labels: Vec<&str> = host.split('.').collect();
        if !labels.iter().all(|l| label(l)) || (labels.len() == 1 && host != "localhost" && port.is_none()) {
            return None;
        }
    }
    let path = tail.split(['?', '#']).next().unwrap_or_default();
    (!path.split('/').any(|part| part == "...")).then_some(url)
}

fn link_segment(text: &str, exists: &mut impl FnMut(&str) -> bool, out: &mut String) {
    let mut rest = text;
    while !rest.is_empty() {
        let start = rest.find(|c: char| path_char(c)).unwrap_or(rest.len());
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        if rest.is_empty() {
            break;
        }
        let end = rest.find(|c: char| !(path_char(c) || c == ':')).unwrap_or(rest.len());
        let token = &rest[..end];
        // `#L10-L20` and `#L10C3`, as a repository link names lines, are written `:10-20` and `:10:3`.
        let hash = HASH_LINES.find(&rest[end..]).filter(|_| !token.contains(':'));
        let end = hash.map_or(end, |m| end + m.end());
        let written = &rest[..end];
        let token = match hash {
            Some(m) => format!("{token}:{}", m.as_str().replace(['#', 'L'], "").replace('C', ":")),
            None => token.to_owned(),
        };
        let token = token.as_str();
        // Inside a Markdown link's text or destination: leave it.
        let in_link = out.ends_with('[') || out.ends_with("](") || rest[end..].starts_with("](");
        match (!in_link).then(|| file_reference(token)).flatten() {
            Some(len) if exists(&token[..token.find(':').unwrap_or(token.len()).min(len)]) => {
                let linked = &token[..len];
                let shown = if hash.is_some() { written } else { linked };
                out.push_str(&format!("[{shown}]({FILE_LINK}{linked})"));
                out.push_str(&token[len..]);
            }
            _ => out.push_str(written),
        }
        rest = &rest[end..];
    }
}

static HASH_LINES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#L[0-9]+(?:C[0-9]+)?(?:-L?[0-9]+(?:C[0-9]+)?)?\b").expect("line fragment"));

fn path_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '\\')
}

/// The length of the file reference `token` starts with: a path whose last part has an extension, with a `/` in it or a
/// `:line` after it. Trailing sentence punctuation is not part of it.
fn file_reference(token: &str) -> Option<usize> {
    let token = token.trim_end_matches(['.', ':', ',']);
    let (path, position) = match token.split_once(':') {
        Some((path, position)) => (path, Some(position)),
        None => (token, None),
    };
    let position_ok = position.is_none_or(|p| position_start(p).is_some());
    let name = path.rsplit(['/', '\\']).next()?;
    let (stem, ext) = name.rsplit_once('.')?;
    let ext_ok =
        !stem.is_empty() && !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric());
    let anchored = path.contains('/') || path.contains('\\') || position.is_some();
    (position_ok && ext_ok && anchored && !path.starts_with("//") && !path.contains("://")).then_some(token.len())
}

/// The path and 1-based line (and column) of a link `linkify` made.
pub fn parse_file_link(url: &str) -> Option<(String, Option<u32>, Option<u32>)> {
    let target = url.strip_prefix(FILE_LINK)?;
    let (path, position) = target.split_once(':').unwrap_or((target, ""));
    let (line, column) = position_start(position).map_or((None, None), |(line, column)| (Some(line), column));
    Some((path.to_owned(), line, column))
}

/// The line and column `10`, `10:3`, `10-20` or `10:3-20:5` starts at.
fn position_start(position: &str) -> Option<(u32, Option<u32>)> {
    let number = |n: &str| n.bytes().all(|b| b.is_ascii_digit()).then(|| n.parse::<u32>().ok()).flatten();
    let point = |p: &str| match p.split_once(':') {
        Some((line, column)) => Some((number(line)?, Some(number(column)?))),
        None => Some((number(p)?, None)),
    };
    let Some((start, end)) = position.split_once('-') else { return point(position) };
    point(end)?;
    point(start)
}

/// The icon of a tool call of ACP `kind`.
pub fn tool_icon(kind: &str) -> &'static str {
    match kind {
        "read" => "file-text",
        "edit" | "delete" | "move" => "diff",
        "execute" => "run",
        "search" => "search",
        "fetch" => "export",
        "think" => "bulb",
        _ => "more",
    }
}

/// How long something took: `850ms`, `12s`, `3m 05s`, `1h 02m`.
pub fn elapsed(ms: f64) -> String {
    let ms = ms.max(0.) as u64;
    match ms {
        0..1000 => format!("{ms}ms"),
        1000..60_000 => format!("{}s", ms / 1000),
        60_000..3_600_000 => format!("{}m {:02}s", ms / 60_000, ms / 1000 % 60),
        _ => format!("{}h {:02}m", ms / 3_600_000, ms / 60_000 % 60),
    }
}

/// The text a find looks through in `entry`.
pub fn searchable(entry: &AgentEntry) -> Vec<&str> {
    match entry {
        AgentEntry::User { text, attachments, .. } => {
            std::iter::once(text.as_str()).chain(attachments.iter().map(String::as_str)).collect()
        }
        AgentEntry::Agent { text, .. } | AgentEntry::Message { text, .. } | AgentEntry::Thought { text, .. } => {
            vec![text]
        }
        AgentEntry::Tool { title, output, command, .. } => {
            [Some(title.as_str()), command.as_deref(), output.as_deref()].into_iter().flatten().collect()
        }
        AgentEntry::Plan { items, explanation } => {
            explanation.as_deref().into_iter().chain(items.iter().map(|i| i.content.as_str())).collect()
        }
        AgentEntry::Subagent { title, description, reply, .. } => {
            [title.as_deref(), description.as_deref(), reply.as_deref()].into_iter().flatten().collect()
        }
        AgentEntry::Permission { title, command, .. } => {
            [Some(title.as_str()), command.as_deref()].into_iter().flatten().collect()
        }
        AgentEntry::Question { title, .. } => vec![title],
        AgentEntry::Error { message, .. } => vec![message],
        AgentEntry::Notice { title, description, .. } => {
            vec![title, description]
        }
    }
}

/// The entries whose text holds `query` (ignoring case), in order.
pub fn find_matches(entries: &[AgentEntry], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| searchable(e).iter().any(|t| t.to_lowercase().contains(&query)))
        .map(|(i, _)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn link(markdown: &str) -> String {
        linkify(markdown, &mut |p| ["README.md", "src/main.rs", "src/lib.rs"].contains(&p))
    }

    #[test]
    fn links_existing_files_outside_code() {
        assert_eq!(link("See README.md:1 for details."), "See [README.md:1](openidea-file:README.md:1) for details.");
        assert_eq!(link("Edit src/main.rs:3:5, then"), "Edit [src/main.rs:3:5](openidea-file:src/main.rs:3:5), then");
        assert_eq!(link("(src/lib.rs:10-20)"), "([src/lib.rs:10-20](openidea-file:src/lib.rs:10-20))");
        assert_eq!(
            link("src/lib.rs#L10C3-L20C5."),
            "[src/lib.rs#L10C3-L20C5](openidea-file:src/lib.rs:10:3-20:5).",
            "as a repository link names lines"
        );
        assert_eq!(link("src/lib.rs:10-"), "src/lib.rs:10-", "no range");
        assert_eq!(link("in src/lib.rs."), "in [src/lib.rs](openidea-file:src/lib.rs).");
        assert_eq!(link("the README.md file"), "the README.md file", "a bare name without a line stays text");
        assert_eq!(link("src/gone.rs:4"), "src/gone.rs:4", "missing files stay text");
        assert_eq!(link("`src/main.rs:3`"), "`src/main.rs:3`", "inline code stays code");
        assert_eq!(link("```\nsrc/main.rs:3\n```\n"), "```\nsrc/main.rs:3\n```\n", "fences stay code");
        assert_eq!(link("[src/main.rs:3](x)"), "[src/main.rs:3](x)", "links stay links");
        assert_eq!(link("https://example.com/a/b.html"), "https://example.com/a/b.html");
    }

    #[test]
    fn links_web_addresses_in_inline_code() {
        assert_eq!(link("At `https://a.example.org/x`."), "At [`https://a.example.org/x`](<https://a.example.org/x>).");
        assert_eq!(
            link("`http://localhost` / `src/main.rs:3` / `https://a.org`"),
            "[`http://localhost`](<http://localhost>) / `src/main.rs:3` / [`https://a.org`](<https://a.org>)"
        );
        for plain in [
            "run `curl https://a.example.org`",
            "[`https://a.example.org`](https://b.example.org)",
            "```\n`https://a.example.org`\n```\n",
            "an open `https://a.example.org",
        ] {
            assert_eq!(link(plain), plain);
        }
    }

    #[test]
    fn a_web_address_is_no_command_template_or_credential() {
        for url in [
            "https://status.example.org",
            "http://localhost:5173/docs?tab=api#links",
            "http://127.0.0.1:8080/health",
            "http://[::1]:8080/metrics",
            "https://my-host:8443/path",
            "https://github.com/example/repo/compare/main...feature",
            "https://en.wikipedia.org/wiki/Help:Contents_(overview)",
        ] {
            assert_eq!(web_url(url), Some(url));
        }
        for other in [
            "https://a.example.org https://b.example.org",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "//status.example.org/app",
            "https://",
            "https://host",
            "https://...",
            "https://example.org.",
            "https://$HOST.example.org/api",
            "https://<host>/api",
            "https://api.example.org/users/{id}",
            "https://example.org/.../b",
            "https://example.org:PORT/api",
            "https://[host]/api",
            "https://user:pass@example.org",
        ] {
            assert_eq!(web_url(other), None, "{other}");
        }
    }

    #[test]
    fn file_links_parse() {
        assert_eq!(parse_file_link("openidea-file:src/main.rs:3:5"), Some(("src/main.rs".into(), Some(3), Some(5))));
        assert_eq!(parse_file_link("openidea-file:README.md"), Some(("README.md".into(), None, None)));
        assert_eq!(parse_file_link("https://example.com"), None);
        assert_eq!(parse_file_link("openidea-file:a/b.rs:10-20"), Some(("a/b.rs".into(), Some(10), None)));
        assert_eq!(parse_file_link("openidea-file:a/b.rs:10:3-20:5"), Some(("a/b.rs".into(), Some(10), Some(3))));
    }

    #[test]
    fn elapsed_reads_in_units() {
        assert_eq!(elapsed(850.), "850ms");
        assert_eq!(elapsed(12_400.), "12s");
        assert_eq!(elapsed(185_000.), "3m 05s");
        assert_eq!(elapsed(3_720_000.), "1h 02m");
    }

    #[test]
    fn finds_entries_ignoring_case() {
        let entries = vec![
            AgentEntry::Agent { text: "Hello World".into(), sent_ms: None },
            AgentEntry::Error { message: "nothing".into(), warning: false },
            AgentEntry::Agent { text: "world peace".into(), sent_ms: None },
        ];
        assert_eq!(find_matches(&entries, "WORLD"), [0, 2]);
        assert!(find_matches(&entries, "  ").is_empty());
    }
}
