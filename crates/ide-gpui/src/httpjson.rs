//! Syntax errors in the JSON bodies of `.http` requests: bodies with a JSON `Content-Type`, and bodies without one that
//! start like an object or an array. `{{variables}}` stand for any value, key or piece of a string.

use crate::editor::DocView;
use gpui_kit::Context;
use ide_core::{Diagnostic, Pos, Range, Severity};
use std::path::Path;
use std::time::Duration;

pub const PRODUCER: &str = "http-json-body";
const DELAY: Duration = Duration::from_millis(300);
/// Longer bodies are not checked while typing.
const MAX_BODY: usize = 256_000;

pub fn applies(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "http" || e == "rest")
}

/// One JSON document, not a stream of them (`application/x-ndjson`, `application/stream+json`).
fn is_json(content_type: &str) -> bool {
    let media = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    match media.as_str() {
        "application/json" | "text/json" => true,
        "application/stream+json" | "application/x-stream+json" => false,
        m => m.contains('/') && m.ends_with("+json"),
    }
}

/// The end of the `{{…}}` placeholder that starts at `at`.
fn placeholder(text: &str, at: usize) -> Option<usize> {
    let rest = text[at..].strip_prefix("{{")?;
    let end = rest.find("}}")?;
    let name = &rest[..end];
    let fits = !name.trim().is_empty() && !name.contains(['\n', '\r', '{', '"', '\'', ':']);
    fits.then_some(at + 2 + end + 2)
}

/// `body` with every placeholder replaced by JSON of the same length: letters in a string, a string elsewhere.
fn filled(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let (mut in_string, mut at) = (false, 0);
    while let Some(c) = body[at..].chars().next() {
        if c == '{'
            && let Some(end) = placeholder(body, at)
        {
            let len = end - at;
            if in_string {
                out.extend(std::iter::repeat_n('x', len));
            } else {
                // Text right after or before it (`{{a}}{{b}}`, `-{{n}}`) belongs to the same value.
                let joins = out.ends_with('"') && at > 0 && body[..at].ends_with("}}");
                if joins {
                    out.pop();
                    out.push('x');
                    out.extend(std::iter::repeat_n('x', len - 1));
                    out.push('"');
                } else {
                    if out.ends_with('-') {
                        out.pop();
                        out.push(' ');
                    }
                    out.push('"');
                    out.extend(std::iter::repeat_n('x', len - 2));
                    out.push('"');
                }
            }
            at = end;
            continue;
        }
        if in_string && c == '\\' {
            let escaped = body[at..].chars().take(2).collect::<String>();
            at += escaped.len();
            out.push_str(&escaped);
            continue;
        }
        if c == '"' || (in_string && c == '\n') {
            in_string = !in_string && c == '"';
        }
        out.push(c);
        at += c.len_utf8();
    }
    out
}

/// A body without a `Content-Type` that can only be meant as JSON.
fn looks_like_json(body: &str) -> bool {
    let body = body.trim_start();
    if placeholder(body, 0).is_some() {
        return false;
    }
    let next = |s: &str| s.trim_start().chars().next();
    match body.chars().next() {
        Some('{') => matches!(next(&body[1..]), Some('"' | '\'' | '}')),
        Some('[') => matches!(next(&body[1..]), Some('{' | '[' | '"' | ']')),
        _ => false,
    }
}

/// The first syntax error of `body`: its line and byte column (both from 0) and the message.
fn error(body: &str) -> Option<(usize, usize, String)> {
    let text = filled(body);
    let e = serde_json::from_str::<serde::de::IgnoredAny>(&text).err()?;
    let message = e.to_string();
    let message = message.rsplit_once(" at line ").map_or(message.as_str(), |(m, _)| m);
    let (line, col) = (e.line().saturating_sub(1), e.column().saturating_sub(1));
    Some((line, col, format!("Invalid JSON: {message}")))
}

/// The JSON errors of every request body in `text`.
pub fn problems(text: &str) -> Vec<Diagnostic> {
    let lines: Vec<&str> = text.lines().collect();
    let Ok(requests) = ide_http::parse::requests(text) else { return Vec::new() };
    let mut out = Vec::new();
    for r in requests {
        let (Some(first), Some(last)) = (r.body_start_line, r.body_end_line) else { continue };
        let Some(body) = lines.get(first as usize..=(last as usize).min(lines.len().saturating_sub(1))) else {
            continue;
        };
        // A body read from a file is checked where it is edited.
        if body.iter().any(|l| l.trim_start().starts_with("< ") || l.trim_start().starts_with("<@")) {
            continue;
        }
        let body = body.join("\n");
        let json = match r.content_type.as_deref() {
            Some(t) if !t.contains("{{") => is_json(t) && placeholder(body.trim(), 0) != Some(body.trim().len()),
            Some(_) => false,
            None => looks_like_json(&body),
        };
        if !json || body.trim().is_empty() || body.len() > MAX_BODY {
            continue;
        }
        let Some((line, col, message)) = error(&body) else { continue };
        let row = body.split('\n').nth(line).unwrap_or_default();
        let mut col = col.min(row.len());
        while !row.is_char_boundary(col) {
            col -= 1;
        }
        let start = row[..col].encode_utf16().count() as u32;
        let width = row[col..].chars().next().map_or(0, |c| c.len_utf16() as u32);
        // An error at the end of a line marks its last character.
        let start = if width == 0 { start.saturating_sub(1) } else { start };
        let line = first + line as u32;
        out.push(Diagnostic {
            range: Range { start: Pos { line, col: start }, end: Pos { line, col: start + width.max(1) } },
            severity: Severity::Error,
            message,
            source: Some("HTTP Client".into()),
            code: None,
            unnecessary: false,
            deprecated: false,
            server: None,
        });
    }
    out
}

/// Checks the bodies again once the text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if !applies(&view.path) {
        return;
    }
    view.httpjson = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let Ok(text) = this.update(cx, |v, cx| v.text(cx)) else { return };
        let checked = text.clone();
        let found = cx.background_executor().spawn(async move { problems(&checked) }).await;
        this.update(cx, |v, cx| {
            if v.text(cx) != text {
                return;
            }
            let path = v.path.clone();
            v.intel.clone().update(cx, |i, cx| i.publish(path, PRODUCER, found, cx));
        })
        .ok();
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Vec<(u32, u32)> {
        problems(text).iter().map(|d| (d.range.start.line, d.range.start.col)).collect()
    }

    const POST: &str = "POST http://x/\nContent-Type: application/json\n\n";

    #[test]
    fn placeholders_stand_for_values_keys_and_parts_of_strings() {
        for body in [
            "{\"id\": {{id}}, \"n\": -{{n}}, \"s\": \"a {{b}} c\", {{key}}: [1, {{$uuid}}]}",
            "{{payload}}",
            "{\"a\": {{x}}{{y}}}",
            "{\"a\": {\"b\": {}}}",
        ] {
            assert_eq!(at(&format!("{POST}{body}\n")), [], "{body}");
        }
    }

    #[test]
    fn an_error_is_marked_where_it_is() {
        assert_eq!(at(&format!("{POST}{{\n  \"a\": 1,\n}}\n")), [(5, 0)]);
        assert_eq!(at(&format!("{POST}{{\"é\": tru}}\n")), [(3, 9)]);
    }

    #[test]
    fn only_json_bodies_are_checked() {
        assert_eq!(at("POST http://x/\nContent-Type: text/plain\n\n{\"a\": }\n"), []);
        assert_eq!(at("POST http://x/\nContent-Type: application/x-ndjson\n\n{}\n{}\n"), []);
        assert_eq!(at("POST http://x/\n\n[section]\nkey = 1\n"), []);
        assert_eq!(at("POST http://x/\n\n{\"a\": }\n").len(), 1);
        assert_eq!(at("POST http://x/\nContent-Type: application/json\n\n< body.json\n"), []);
    }
}
