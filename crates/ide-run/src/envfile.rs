//! `.env` files ("Paths to .env files" / EnvFile): `KEY=value` lines, `export`
//! prefixes, `#` comments, single- and double-quoted values (escapes in double
//! quotes) and `${VAR}` references to earlier variables or the base environment;
//! `${VAR:-default}` gives the default when the variable is unset or empty.
//! `.yaml`/`.yml` and `.json` files are flat `KEY: value` data: read strictly, never expanded
//! or evaluated, and their errors name the file, line and key but never a value.

use serde::Deserializer as _;
use serde::de::{Error as _, MapAccess, Visitor};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Dotenv,
    Yaml,
    Json,
}

/// The reader for `path`, chosen by its extension.
pub fn format_of(path: &Path) -> Format {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("yaml" | "yml") => Format::Yaml,
        Some("json") => Format::Json,
        _ => Format::Dotenv,
    }
}

/// Give a Windows launch one PATH key regardless of how each source spells it.
pub(crate) fn path_key(key: &str) -> &str {
    if cfg!(windows) && key.eq_ignore_ascii_case("PATH") { "PATH" } else { key }
}

/// Parses `text`; `lookup` resolves `${VAR}` / `$VAR` not defined earlier in the file.
pub fn parse(text: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Vec<(String, String)> {
    parse_with_keys(text, lookup, |key| key)
}

fn parse_with_keys(
    text: &str,
    lookup: &dyn Fn(&str) -> Option<String>,
    normalize: fn(&str) -> &str,
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut lines = text.lines();
    while let Some(raw) = lines.next() {
        let line = raw.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        let Some((key, after)) = line.split_once('=') else { continue };
        let key = normalize(key.trim());
        if key.is_empty() || key.contains(char::is_whitespace) {
            continue;
        }
        let rest = after.trim_start();
        let value = if let Some(body) = rest.strip_prefix('\'') {
            quoted(body, '\'', &mut lines).unwrap_or_else(|| rest.to_owned())
        } else if let Some(body) = rest.strip_prefix('"') {
            let v = quoted(body, '"', &mut lines).unwrap_or_else(|| rest.to_owned());
            expand(&v, true, &out, lookup, normalize)
        } else {
            // A `#` after white space starts a comment, also when there is no value before it.
            let comment = after.match_indices('#').find(|(i, _)| after[..*i].ends_with(char::is_whitespace));
            let v = comment.map_or(after, |(i, _)| &after[..i]);
            expand(v.trim(), false, &out, lookup, normalize)
        };
        out.retain(|(k, _)| k != key);
        out.push((key.to_owned(), value));
    }
    out
}

/// The body of a quoted value up to the closing `quote`, which may be on a later line.
/// Without one, `lines` stays where it was.
fn quoted(first: &str, quote: char, lines: &mut std::str::Lines<'_>) -> Option<String> {
    let mut text = first.to_owned();
    let mut rest = lines.clone();
    loop {
        let mut escaped = false;
        for (i, c) in text.char_indices() {
            if quote == '"' && c == '\\' && !escaped {
                escaped = true;
                continue;
            }
            if c == quote && !escaped {
                *lines = rest;
                return Some(text[..i].to_owned());
            }
            escaped = false;
        }
        text.push('\n');
        text.push_str(rest.next()?);
    }
}

/// Resolves references in `value`; `escapes` also decodes backslash escapes, so `\$` stays a literal `$`.
fn expand(
    value: &str,
    escapes: bool,
    earlier: &[(String, String)],
    lookup: &dyn Fn(&str) -> Option<String>,
    normalize: fn(&str) -> &str,
) -> String {
    let resolve = |name: &str| {
        let name = normalize(name);
        earlier
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .or_else(|| lookup(name))
            .unwrap_or_default()
    };
    let mut out = String::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < value.len() {
        if escapes
            && bytes[i] == b'\\'
            && let Some(c) = value[i + 1..].chars().next()
        {
            out.push(match c {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                other => other,
            });
            i += 1 + c.len_utf8();
            continue;
        }
        if bytes[i] == b'$' {
            if bytes.get(i + 1) == Some(&b'{')
                && let Some((name, default, len)) = braced(&value[i + 2..], escapes)
            {
                let mut resolved = resolve(name);
                if resolved.is_empty()
                    && let Some(default) = default
                {
                    resolved = expand(default, escapes, earlier, lookup, normalize);
                }
                out.push_str(&resolved);
                i += 2 + len;
                continue;
            }
            let name_len = value[i + 1..].bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
            if name_len > 0 {
                out.push_str(&resolve(&value[i + 1..i + 1 + name_len]));
                i += name_len + 1;
                continue;
            }
        }
        let c = value[i..].chars().next().unwrap_or_default();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// Reads `NAME}` or `NAME:-default}` after a `${`: the name, the default and the length with the
/// closing brace. References in the default have braces of their own.
fn braced(text: &str, escapes: bool) -> Option<(&str, Option<&str>, usize)> {
    let end = text.find('}')?;
    let Some((name, _)) = text[..end].split_once(":-") else {
        return Some((&text[..end], None, end + 1));
    };
    let start = name.len() + 2;
    let bytes = text.as_bytes();
    let mut depth = 0;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if escapes => i += 1,
            b'$' if bytes.get(i + 1) == Some(&b'{') => {
                depth += 1;
                i += 1;
            }
            b'}' if depth == 0 => return Some((name, Some(&text[start..i]), i + 1)),
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    None
}

const BAD_NAME: &str = "not a valid variable name";
const NUMBER: &str = "number with a fraction, an exponent or out of range (quote this number)";
const BAD_NUL: &str = "the value contains a NUL character";

fn check_key(key: &str) -> Result<(), &'static str> {
    if key.is_empty() || key.contains(['=', '\0']) {
        return Err(BAD_NAME);
    }
    Ok(())
}

const BLANK: [char; 2] = [' ', '\t'];

fn at(line: usize, key: Option<&str>, reason: &str) -> String {
    match key {
        Some(k) => format!("line {line}: {k}: {reason}"),
        None => format!("line {line}: {reason}"),
    }
}

type Failure = (Option<String>, &'static str);

/// Reads the entries of a JSON object; why it refused one goes to the cell (never serde_json's text).
struct Flat<'a>(&'a Cell<Option<Failure>>);

impl<'de> Visitor<'de> for Flat<'_> {
    type Value = Vec<(String, String)>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let fail = |key: Option<String>, why: &'static str| {
            self.0.set(Some((key, why)));
            A::Error::custom("rejected")
        };
        let mut out: Vec<(String, String)> = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            if let Err(why) = check_key(&key) {
                return Err(fail(None, why));
            }
            let text = match map.next_value::<serde_json::Value>()? {
                serde_json::Value::String(s) => s,
                serde_json::Value::Number(n) if n.is_f64() => {
                    return Err(fail(Some(key), NUMBER));
                }
                serde_json::Value::Number(n) => n.to_string(),
                serde_json::Value::Bool(b) => b.to_string(),
                serde_json::Value::Null => {
                    return Err(fail(Some(key), "null is not supported (use \"\" for an empty value)"));
                }
                serde_json::Value::Array(_) => return Err(fail(Some(key), "lists are not supported")),
                serde_json::Value::Object(_) => return Err(fail(Some(key), "nested objects are not supported")),
            };
            if text.contains('\0') {
                return Err(fail(Some(key), BAD_NUL));
            }
            if out.iter().any(|(k, _)| *k == key) {
                return Err(fail(Some(key), "duplicate key"));
            }
            out.push((key, text));
        }
        Ok(out)
    }
}

/// A flat JSON object; strings, integers and booleans become text.
pub fn parse_json(text: &str) -> Result<Vec<(String, String)>, String> {
    let failure = Cell::new(None);
    let mut de = serde_json::Deserializer::from_str(text.trim_start_matches('\u{feff}'));
    let parsed = (&mut de).deserialize_map(Flat(&failure)).and_then(|v| de.end().map(|()| v));
    parsed.map_err(|e| {
        let line = e.line();
        match failure.take() {
            Some((Some(key), why)) => format!("line {line}: {key}: {why}"),
            Some((None, why)) => format!("line {line}: {why}"),
            None if e.classify() == serde_json::error::Category::Data => {
                format!("line {line}: expected an object of KEY: value pairs")
            }
            None => format!("line {line}: invalid JSON"),
        }
    })
}

/// A flat YAML mapping of scalars. Anything else (tags, anchors, nesting, block scalars,
/// several documents, empty values) is an error rather than a guess.
pub fn parse_yaml(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut started = false;
    let mut last_key: Option<String> = None;
    for (i, raw) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let n = i + 1;
        if raw.contains('\r') {
            return Err(at(n, None, "carriage returns inside a line are not supported"));
        }
        let trimmed = raw.trim_matches(BLANK);
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if raw.starts_with('\t') {
            return Err(at(n, last_key.as_deref(), "tabs are not supported as indentation"));
        }
        if raw.starts_with(' ') {
            return Err(at(
                n,
                last_key.as_deref(),
                "indented lines are not supported (nested values and multi-line scalars)",
            ));
        }
        if raw == "---" || raw.starts_with("--- #") {
            if started {
                return Err(at(n, None, "only one document is supported"));
            }
            started = true;
            continue;
        }
        if raw.starts_with("---") || raw == "..." {
            return Err(at(n, None, "document markers with content are not supported"));
        }
        started = true;
        let (key, rest) = yaml_key(raw).map_err(|r| at(n, None, r))?;
        check_key(&key).map_err(|r| at(n, None, r))?;
        let key_name = Some(key.as_str());
        let rest = rest.trim_start_matches(BLANK);
        if key == "<<" {
            return Err(at(n, key_name, "merge keys are not supported"));
        }
        let value = yaml_value(rest).map_err(|r| at(n, key_name, r))?;
        if value.contains('\0') {
            return Err(at(n, key_name, BAD_NUL));
        }
        if out.iter().any(|(k, _)| *k == key) {
            return Err(at(n, key_name, "duplicate key"));
        }
        last_key = Some(key.clone());
        out.push((key, value));
    }
    Ok(out)
}

/// The key at the start of `line` and what follows its colon.
fn yaml_key(line: &str) -> Result<(String, &str), &'static str> {
    match line.chars().next() {
        Some('"' | '\'') => {
            let (key, rest) = yaml_quoted(line)?;
            let rest = rest.trim_start_matches(' ');
            let after = rest.strip_prefix(':').filter(|a| a.is_empty() || a.starts_with([' ', '\t']));
            Ok((key, after.ok_or("expected a colon after the key")?))
        }
        Some('-') if line == "-" || line[1..].starts_with(BLANK) => Err("lists are not supported"),
        Some('[' | '{') => Err("flow mappings and lists are not supported"),
        Some('?') if line == "?" || line[1..].starts_with(BLANK) => Err("complex keys are not supported"),
        Some('!') => Err("tags are not supported"),
        Some('&') => Err("anchors are not supported"),
        Some('*') => Err("aliases are not supported"),
        Some('%') => Err("directives are not supported"),
        Some('|' | '>') => Err("block scalars are not supported"),
        _ => {
            let mut from = 0;
            while let Some(i) = line[from..].find(':') {
                let pos = from + i;
                let after = &line[pos + 1..];
                if after.is_empty() || after.starts_with([' ', '\t']) {
                    let key = line[..pos].trim_end_matches(BLANK);
                    let bad_start = key.starts_with([':', ',', ']', '}', '@', '`', '#']);
                    if bad_start || key.contains(|c: char| c.is_whitespace() || c == '#') {
                        return Err(BAD_NAME);
                    }
                    return Ok((key.to_owned(), after));
                }
                from = pos + 1;
            }
            Err("expected KEY: value")
        }
    }
}

fn yaml_value(rest: &str) -> Result<String, &'static str> {
    const EMPTY: &str = "empty value (use \"\" for an empty value)";
    if rest.is_empty() || rest.starts_with('#') {
        return Err(EMPTY);
    }
    match rest.chars().next().unwrap_or_default() {
        '"' | '\'' => {
            let (value, tail) = yaml_quoted(rest)?;
            let after = tail.trim_start_matches([' ', '\t']);
            if after.is_empty() || (after.len() < tail.len() && after.starts_with('#')) {
                Ok(value)
            } else {
                Err("unexpected text after the quoted value")
            }
        }
        '!' => Err("tags are not supported"),
        '&' => Err("anchors are not supported"),
        '*' => Err("aliases are not supported"),
        '|' | '>' => Err("block scalars are not supported"),
        '[' | '{' => Err("flow mappings and lists are not supported"),
        '@' | '`' | '%' | ',' | ']' | '}' => Err("a plain value cannot start with this character (quote it)"),
        '-' | '?' | ':' if rest.len() == 1 || rest[1..].starts_with([' ', '\t']) => {
            Err("lists and complex keys are not supported")
        }
        _ => {
            let plain = match comment_start(rest) {
                Some(i) => &rest[..i],
                None => rest,
            }
            .trim_end_matches(BLANK);
            if plain.ends_with(':') || plain.contains(": ") || plain.contains(":\t") {
                return Err("nested mappings are not supported");
            }
            if matches!(plain, "~" | "null" | "Null" | "NULL") {
                return Err("null is not supported (use \"\" for an empty value)");
            }
            Ok(plain.to_owned())
        }
    }
}

fn comment_start(s: &str) -> Option<usize> {
    s.match_indices('#').map(|(i, _)| i).find(|&i| i > 0 && matches!(s.as_bytes()[i - 1], b' ' | b'\t'))
}

/// The quoted scalar at the start of `s` and the text after its closing quote.
fn yaml_quoted(s: &str) -> Result<(String, &str), &'static str> {
    const OPEN: &str = "unterminated quoted value (multi-line values are not supported)";
    let quote = s.chars().next().ok_or(OPEN)?;
    let body = &s[1..];
    let mut out = String::new();
    let mut chars = body.char_indices();
    while let Some((i, c)) = chars.next() {
        if c == quote {
            if quote == '\'' && body[i + 1..].starts_with('\'') {
                out.push('\'');
                chars.next();
                continue;
            }
            return Ok((out, &body[i + 1..]));
        }
        if c != '\\' || quote == '\'' {
            out.push(c);
            continue;
        }
        let (_, e) = chars.next().ok_or(OPEN)?;
        let plain = match e {
            '0' => {
                out.push('\0');
                continue;
            }
            'a' => '\u{7}',
            'b' => '\u{8}',
            't' | '\t' => '\t',
            'n' => '\n',
            'v' => '\u{b}',
            'f' => '\u{c}',
            'r' => '\r',
            'e' => '\u{1b}',
            ' ' => ' ',
            '"' => '"',
            '/' => '/',
            '\\' => '\\',
            'N' => '\u{85}',
            '_' => '\u{a0}',
            'L' => '\u{2028}',
            'P' => '\u{2029}',
            'x' | 'u' | 'U' => {
                let len = match e {
                    'x' => 2,
                    'u' => 4,
                    _ => 8,
                };
                let mut code = 0u32;
                for _ in 0..len {
                    let (_, h) = chars.next().ok_or(OPEN)?;
                    code = code * 16 + h.to_digit(16).ok_or("invalid escape sequence")?;
                }
                out.push(char::from_u32(code).ok_or("invalid escape sequence")?);
                continue;
            }
            _ => return Err("unknown escape sequence"),
        };
        out.push(plain);
    }
    Err(OPEN)
}

/// Variables of every file in order (later files win); unreadable or malformed files are an error.
pub fn load(
    paths: &[std::path::PathBuf],
    base: &BTreeMap<String, String>,
) -> std::io::Result<BTreeMap<String, String>> {
    load_with_keys(paths, base, |key| key)
}

pub(crate) fn load_for_launch(
    paths: &[std::path::PathBuf],
    base: &BTreeMap<String, String>,
) -> std::io::Result<BTreeMap<String, String>> {
    load_with_keys(paths, base, path_key)
}

fn load_with_keys(
    paths: &[std::path::PathBuf],
    base: &BTreeMap<String, String>,
    normalize: fn(&str) -> &str,
) -> std::io::Result<BTreeMap<String, String>> {
    let mut vars: BTreeMap<String, String> = BTreeMap::new();
    let base_path =
        base.get("PATH").or_else(|| base.iter().find_map(|(key, value)| (normalize(key) == "PATH").then_some(value)));
    for path in paths {
        let text = std::fs::read_to_string(path)
            .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        let lookup =
            |name: &str| vars.get(name).or_else(|| if name == "PATH" { base_path } else { base.get(name) }).cloned();
        let parsed = match format_of(path) {
            Format::Dotenv => parse_with_keys(&text, &lookup, normalize),
            Format::Yaml => parse_yaml(&text).map_err(|e| invalid(path, &e))?,
            Format::Json => parse_json(&text).map_err(|e| invalid(path, &e))?,
        };
        vars.extend(parsed.into_iter().map(|(key, value)| (normalize(&key).to_owned(), value)));
    }
    Ok(vars)
}

fn invalid(path: &Path, message: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, format!("{}: {message}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn parses_common_forms() {
        let text = "# comment\nA=1\nexport B = two words # trailing\nC='lit $A'\nD=\"x\\ny $A ${B}\"\nE=\"multi\nline\"\n\nbad line\nF=\n";
        let v = parse(text, &none);
        let get = |k: &str| v.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("A"), Some("1"));
        assert_eq!(get("B"), Some("two words"));
        assert_eq!(get("C"), Some("lit $A"));
        assert_eq!(get("D"), Some("x\ny 1 two words"));
        assert_eq!(get("E"), Some("multi\nline"));
        assert_eq!(get("F"), Some(""));
        assert_eq!(v.len(), 6);
    }

    #[test]
    fn a_comment_after_white_space_is_not_part_of_the_value() {
        let text = concat!(
            "EMPTY= # optional\n",
            "SPACED =  # optional\n",
            "TAB=8080\t# port\n",
            "TWO=a # b # c\n",
            "COLOR=#fff\n",
            "ANCHOR=/docs#top\n",
        );
        let v = parse(text, &none);
        let v: Vec<_> = v.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let expected =
            [("EMPTY", ""), ("SPACED", ""), ("TAB", "8080"), ("TWO", "a"), ("COLOR", "#fff"), ("ANCHOR", "/docs#top")];
        assert_eq!(v, expected);
    }

    #[test]
    fn references_fall_back_to_base() {
        let v = parse("P=$HOME/bin:${MISSING}x", &|n| (n == "HOME").then(|| "/h".to_owned()));
        assert_eq!(v, [("P".to_owned(), "/h/bin:x".to_owned())]);
    }

    #[test]
    fn escaped_dollar_in_double_quotes_is_literal() {
        let text = concat!(
            "ss=no\n",
            "PASS=\"p\\$ss\"\n",
            "BRACES=\"\\${ss} $\\{ss}\"\n",
            "BACKSLASH=\"\\\\$ss\"\n",
            "NAME_END=\"$ss\\nx $ss\\_y\"\n",
            "COPY=\"${PASS}\"\n",
            "UNQUOTED=C:\\new\\$ss\n",
            "UNICODE=\"\\é$ss\"\n",
            "SINGLE='p\\$ss'\n",
        );
        let v = parse(text, &none);
        let get = |k: &str| v.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("PASS"), Some("p$ss"));
        assert_eq!(get("BRACES"), Some("${ss} ${ss}"));
        assert_eq!(get("BACKSLASH"), Some("\\no"));
        assert_eq!(get("NAME_END"), Some("no\nx no_y"));
        assert_eq!(get("COPY"), Some("p$ss"));
        assert_eq!(get("UNQUOTED"), Some("C:\\new\\no"));
        assert_eq!(get("UNICODE"), Some("éno"));
        assert_eq!(get("SINGLE"), Some("p\\$ss"));
    }

    #[test]
    fn default_values_replace_unset_or_empty_variables() {
        let text = concat!(
            "SET=8080\n",
            "EMPTY=\n",
            "UNSET_PORT=${PORT:-3000}\n",
            "EMPTY_PORT=${EMPTY:-3000}\n",
            "SET_PORT=${SET:-3000}\n",
            "FROM_BASE=${HOME:-/root}\n",
            "NO_DEFAULT=[${PORT:-}]\n",
            "URL=\"http://${HOST:-localhost}:${SET:-1}/a\"\n",
            "NESTED=${PORT:-${OTHER:-${SET}}}/x\n",
            "SKIPPED=${SET:-${OTHER:-1}}/x\n",
            "NAME=${PORT:-$SET}\n",
            "ESCAPED=\"${PORT:-a\\}\\$SET\\n}b\"\n",
            "BACKSLASH=${DIR:-C:\\}\n",
            "DASHES=${PORT:-a:-b}\n",
            "UNICODE=${PORT:-é}ü\n",
            "SINGLE='${PORT:-3000}'\n",
            "QUOTED=${PORT:-\"3000\"}\n",
        );
        let v = parse(text, &|n| (n == "HOME").then(|| "/h".to_owned()));
        let get = |k: &str| v.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("UNSET_PORT"), Some("3000"));
        assert_eq!(get("EMPTY_PORT"), Some("3000"));
        assert_eq!(get("SET_PORT"), Some("8080"));
        assert_eq!(get("FROM_BASE"), Some("/h"));
        assert_eq!(get("NO_DEFAULT"), Some("[]"));
        assert_eq!(get("URL"), Some("http://localhost:8080/a"));
        assert_eq!(get("NESTED"), Some("8080/x"));
        assert_eq!(get("SKIPPED"), Some("8080/x"));
        assert_eq!(get("NAME"), Some("8080"));
        assert_eq!(get("ESCAPED"), Some("a}$SET\nb"));
        assert_eq!(get("BACKSLASH"), Some("C:\\"));
        assert_eq!(get("DASHES"), Some("a:-b"));
        assert_eq!(get("UNICODE"), Some("éü"));
        assert_eq!(get("SINGLE"), Some("${PORT:-3000}"));
        assert_eq!(get("QUOTED"), Some("\"3000\""));
    }

    #[test]
    fn an_unclosed_quote_keeps_the_variables_below() {
        let cases = [
            ("A=\"x $BASE\nB=2\n\n# comment\nC=3\n", vec![("A", "\"x b"), ("B", "2"), ("C", "3")]),
            ("A='x $BASE\nB=\"2\"\n", vec![("A", "'x $BASE"), ("B", "2")]),
            ("A=\"C:\\\\dir\\\"\nB=2\n", vec![("A", "\"C:\\dir\""), ("B", "2")]),
            ("A=\"1\n2\"\nB='3\n4'\nC=\"5\nD=6\n", vec![("A", "1\n2"), ("B", "3\n4"), ("C", "\"5"), ("D", "6")]),
            ("A=1\nB=\"", vec![("A", "1"), ("B", "\"")]),
        ];
        for (text, expected) in cases {
            let v = parse(text, &|n| (n == "BASE").then(|| "b".to_owned()));
            let v: Vec<_> = v.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            assert_eq!(v, expected, "{text:?}");
        }
    }

    #[test]
    fn dashes_in_names_and_unclosed_references_are_kept() {
        let v = parse("my-var=1\nA=${my-var}\nB=${my-other}x\nC=${A\nD=${A:-x\nE=${A:-${B}\n", &none);
        let get = |k: &str| v.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("A"), Some("1"));
        assert_eq!(get("B"), Some("x"));
        assert_eq!(get("C"), Some("${A"));
        assert_eq!(get("D"), Some("${A:-x"));
        assert_eq!(get("E"), Some("${A:-x"));
    }

    fn pairs(v: &[(String, String)]) -> Vec<(&str, &str)> {
        v.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    #[test]
    fn format_follows_the_extension() {
        let of = |p: &str| format_of(Path::new(p));
        assert_eq!(of("a.yaml"), Format::Yaml);
        assert_eq!(of("A.YML"), Format::Yaml);
        assert_eq!(of("dir/vars.json"), Format::Json);
        assert_eq!(of(".env"), Format::Dotenv);
        assert_eq!(of("prod.env.local"), Format::Dotenv);
        assert_eq!(of("env.txt"), Format::Dotenv);
    }

    #[test]
    fn yaml_reads_a_flat_mapping() {
        let text = concat!(
            "\u{feff}# secrets\n---\nA: 1.10\nB: plain text # note\n",
            "\"C\": \"x\\ny\\u00e9 \\\"q\\\"\"\n'D': 'it''s $A'\nE: \"\"\nF: true\n",
            "URL: http://h:80/p\nG: \"v\"   # c\nH: ${A}\n"
        );
        let v = parse_yaml(text).unwrap();
        assert_eq!(
            pairs(&v),
            [
                ("A", "1.10"),
                ("B", "plain text"),
                ("C", "x\ny\u{e9} \"q\""),
                ("D", "it's $A"),
                ("E", ""),
                ("F", "true"),
                ("URL", "http://h:80/p"),
                ("G", "v"),
                ("H", "${A}"),
            ]
        );
    }

    #[test]
    fn yaml_rejects_what_it_does_not_fully_understand() {
        let cases = [
            ("A: !!python/object/apply:os.getcwd []\n", "line 1: A: tags are not supported"),
            ("A: !tag x\n", "line 1: A: tags are not supported"),
            ("A: &x 1\n", "line 1: A: anchors are not supported"),
            ("A: *x\n", "line 1: A: aliases are not supported"),
            ("<<: *base\n", "line 1: <<: merge keys are not supported"),
            ("A:\n  B: 1\n", "line 1: A: empty value (use \"\" for an empty value)"),
            ("A: 1\n  B: 2\n", "line 2: A: indented lines are not supported (nested values and multi-line scalars)"),
            ("A: b: c\n", "line 1: A: nested mappings are not supported"),
            ("- a\n- b\n", "line 1: lists are not supported"),
            ("A: [1, 2]\n", "line 1: A: flow mappings and lists are not supported"),
            ("A: {b: 1}\n", "line 1: A: flow mappings and lists are not supported"),
            ("A: |\n  text\n", "line 1: A: block scalars are not supported"),
            ("A: >\n  text\n", "line 1: A: block scalars are not supported"),
            ("A: 1\n\tB: 2\n", "line 2: A: tabs are not supported as indentation"),
            ("A: 1\nA: 2\n", "line 2: A: duplicate key"),
            ("A: ~\n", "line 1: A: null is not supported (use \"\" for an empty value)"),
            ("A: null\n", "line 1: A: null is not supported (use \"\" for an empty value)"),
            ("A:\n", "line 1: A: empty value (use \"\" for an empty value)"),
            ("A: # c\n", "line 1: A: empty value (use \"\" for an empty value)"),
            ("A: 1\n---\nB: 2\n", "line 2: only one document is supported"),
            ("---\nA: 1\n---\n", "line 3: only one document is supported"),
            ("just words\n", "line 1: expected KEY: value"),
            ("A: \"open\n", "line 1: A: unterminated quoted value (multi-line values are not supported)"),
            ("A: \"\\q\"\n", "line 1: A: unknown escape sequence"),
            ("A: \"\\0\"\n", "line 1: A: the value contains a NUL character"),
            ("A: 'x' y\n", "line 1: A: unexpected text after the quoted value"),
            ("A: @x\n", "line 1: A: a plain value cannot start with this character (quote it)"),
            ("\"\": 1\n", "line 1: not a valid variable name"),
            ("\"A=B\": 1\n", "line 1: not a valid variable name"),
            ("TOKEN:hunter2 # note: rotate\n", "line 1: not a valid variable name"),
            ("A # x: 1\n", "line 1: not a valid variable name"),
            ("A=b: 1\n", "line 1: not a valid variable name"),
            ("@a: 1\n", "line 1: not a valid variable name"),
            (",a: 1\n", "line 1: not a valid variable name"),
            (":a: 1\n", "line 1: not a valid variable name"),
            ("-\ta: 1\n", "line 1: lists are not supported"),
            ("?\ta: 1\n", "line 1: complex keys are not supported"),
            ("DATABASE_URL=postgres://u:pw@h/db # note: x\n", "line 1: not a valid variable name"),
            ("\"u:pw@h\\u0000\": 1\n", "line 1: not a valid variable name"),
            ("A: 1\rB: 2\n", "line 1: carriage returns inside a line are not supported"),
        ];
        for (text, message) in cases {
            assert_eq!(parse_yaml(text).unwrap_err(), message, "{text:?}");
        }
    }

    #[test]
    fn json_reads_a_flat_object() {
        let v = parse_json("\u{feff}{\"A\": \"x\", \"B\": 8080, \"C\": true, \"D\": \"\", \"E\": \"${A}\"}").unwrap();
        assert_eq!(pairs(&v), [("A", "x"), ("B", "8080"), ("C", "true"), ("D", ""), ("E", "${A}")]);
    }

    #[test]
    fn json_rejects_what_is_not_text() {
        let cases = [
            ("{\"A\": null}", "line 1: A: null is not supported (use \"\" for an empty value)"),
            ("{\"A\": [1]}", "line 1: A: lists are not supported"),
            ("{\"A\": {\"b\": 1}}", "line 1: A: nested objects are not supported"),
            ("{\"\": \"x\"}", "line 1: not a valid variable name"),
            ("{\"pw=secret\": \"x\"}", "line 1: not a valid variable name"),
            ("{\"A\": \"1\", \"A\": \"2\"}", "line 1: A: duplicate key"),
            ("[\"x\"]", "line 1: expected an object of KEY: value pairs"),
            ("\"secret\"", "line 1: expected an object of KEY: value pairs"),
            ("{\"A\": \"\\u0000\"}", "line 1: A: the value contains a NUL character"),
        ];
        for (text, message) in cases {
            assert_eq!(parse_json(text).unwrap_err(), message, "{text:?}");
        }
    }

    #[test]
    fn json_numbers_are_exact_or_refused() {
        for text in ["{\"V\": 3.10}", "{\"V\": 1e3}", "{\"V\": 18446744073709551616}"] {
            assert_eq!(parse_json(text).unwrap_err(), format!("line 1: V: {NUMBER}"), "{text}");
        }
        let v = parse_json("{\"V\": -9223372036854775808, \"W\": 18446744073709551615}").unwrap();
        assert_eq!(pairs(&v), [("V", "-9223372036854775808"), ("W", "18446744073709551615")]);
    }

    #[test]
    fn rejected_keys_are_never_echoed() {
        let secret = "DATABASE_URL=postgres://u:pw@h/db # note: x";
        let yaml = parse_yaml(&format!("{secret}\n")).unwrap_err();
        let json = parse_json(&format!("{{\"{secret}\": \"v\"}}")).unwrap_err();
        for err in [yaml, json] {
            assert!(!err.contains("pw") && !err.contains("postgres"), "{err}");
        }
    }

    #[test]
    fn json_syntax_errors_give_the_position_only() {
        let err = parse_json("{\"A\": \"secret\" \"B\": 1}").unwrap_err();
        assert_eq!(err, "line 1: invalid JSON");
        assert!(!err.contains("secret"), "{err}");
    }

    #[test]
    fn load_reads_each_file_by_extension_and_hides_values() {
        let dir = tempfile::tempdir().unwrap();
        let (env, yaml, json, bad) =
            (dir.path().join(".env"), dir.path().join("v.yaml"), dir.path().join("v.json"), dir.path().join("bad.yml"));
        std::fs::write(&env, "A=env\nB=env\nC=${A}-env\n").unwrap();
        std::fs::write(&yaml, "B: yaml\nC: ${A}\n").unwrap();
        std::fs::write(&json, "{\"B\": \"json\", \"D\": 7}").unwrap();
        std::fs::write(&bad, "TOKEN: hunter2\nTOKEN: hunter3\n").unwrap();
        let base = BTreeMap::new();
        let vars = load(&[env.clone(), yaml.clone(), json.clone()], &base).unwrap();
        assert_eq!(vars.get("A").map(String::as_str), Some("env"));
        assert_eq!(vars.get("B").map(String::as_str), Some("json"));
        assert_eq!(vars.get("C").map(String::as_str), Some("${A}"));
        assert_eq!(vars.get("D").map(String::as_str), Some("7"));
        let err = load(&[env, bad.clone()], &base).unwrap_err().to_string();
        assert!(err.contains("bad.yml") && err.contains("line 2: TOKEN: duplicate key"), "{err}");
        assert!(!err.contains("hunter"), "{err}");
        let missing = load(&[dir.path().join("nope.yaml")], &base).unwrap_err().to_string();
        assert!(missing.contains("nope.yaml"), "{missing}");
    }
}
