use super::{DependencyUpdate, ManifestDependency};
use semver::{Op, Version, VersionReq};
use serde::Deserialize;
use toml_edit::{Document, Item, TableLike};

/// Cargo's sparse-index path, including the special cases for short names.
pub fn index_path(name: &str) -> Option<String> {
    if name.is_empty()
        || name.len() > 64
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        || !name.as_bytes()[0].is_ascii_alphabetic()
    {
        return None;
    }
    let name = name.to_ascii_lowercase();
    Some(match name.len() {
        1 => format!("1/{name}"),
        2 => format!("2/{name}"),
        3 => format!("3/{}/{name}", &name[..1]),
        _ => format!("{}/{}/{name}", &name[..2], &name[2..4]),
    })
}

pub fn parse_index(text: &str) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    struct Entry {
        vers: String,
        #[serde(default)]
        yanked: bool,
    }
    let mut versions = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let entry: Entry = serde_json::from_str(line).ok()?;
        if !entry.yanked {
            versions.push(Version::parse(&entry.vers).ok()?);
        }
    }
    versions.sort_unstable_by(|a, b| b.cmp(a));
    versions.dedup();
    Some(versions.into_iter().map(|v| v.to_string()).collect())
}

/// A complete TOML parser supplies spans, so strings/comments that resemble tables
/// never become dependencies. Broken documents are silent until they parse again.
pub fn dependencies(text: &str) -> Vec<ManifestDependency> {
    let Ok(doc) = text.parse::<Document<String>>() else { return Vec::new() };
    let mut out = Vec::new();
    sections(doc.as_table(), text, &mut out);
    if let Some(workspace) = doc.get("workspace").and_then(Item::as_table_like)
        && let Some(deps) = workspace.get("dependencies").and_then(Item::as_table_like)
    {
        collect(deps, text, &mut out);
    }
    if let Some(targets) = doc.get("target").and_then(Item::as_table_like) {
        for (_, target) in targets.iter() {
            if let Some(target) = target.as_table_like() {
                sections(target, text, &mut out);
            }
        }
    }
    out.sort_unstable_by_key(|d| d.from);
    out
}

fn sections(table: &dyn TableLike, text: &str, out: &mut Vec<ManifestDependency>) {
    for section in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(deps) = table.get(section).and_then(Item::as_table_like) {
            collect(deps, text, out);
        }
    }
}

fn collect(table: &dyn TableLike, text: &str, out: &mut Vec<ManifestDependency>) {
    for (name, item) in table.iter() {
        let (package, value) = if let Some(dep) = item.as_table_like() {
            if ["path", "git", "registry", "registry-index"].iter().any(|k| dep.contains_key(k))
                || dep.get("workspace").and_then(Item::as_bool) == Some(true)
            {
                continue;
            }
            let Some(version) = dep.get("version") else { continue };
            (dep.get("package").and_then(Item::as_str).unwrap_or(name), version)
        } else {
            (name, item)
        };
        if index_path(package).is_none() {
            continue;
        }
        let Some(requirement) = value.as_str() else { continue };
        let Some(span) = value.span() else { continue };
        let Some(raw) = text.get(span.clone()) else { continue };
        // Spans cover the encoded TOML string. Replace its entire contents,
        // including escapes, while retaining the original quote delimiters.
        let delimiter = if raw.starts_with("\"\"\"") || raw.starts_with("'''") { 3 } else { 1 };
        out.push(ManifestDependency {
            package: package.to_owned(),
            requirement: requirement.to_owned(),
            from: text[..span.start + delimiter].encode_utf16().count() as u32,
            to: text[..span.end - delimiter].encode_utf16().count() as u32,
        });
    }
}

pub fn update(requirement: &str, versions: &[String]) -> Option<DependencyUpdate> {
    let req = VersionReq::parse(requirement).ok()?;
    let prerelease = req.comparators.iter().any(|c| !c.pre.is_empty());
    let latest =
        versions.iter().filter_map(|v| Version::parse(v).ok()).filter(|v| prerelease || v.pre.is_empty()).max()?;
    if req.matches(&latest) {
        return None;
    }
    // An unavailable future version isn't an invitation to downgrade.
    if req.comparators.iter().any(|c| {
        (c.op == Op::Greater
            && c.patch.is_none()
            && (latest.major < c.major
                || (latest.major == c.major && c.minor.is_none_or(|minor| latest.minor <= minor))))
            || !matches!(c.op, Op::Less | Op::LessEq)
                && latest
                    <= Version {
                        major: c.major,
                        minor: c.minor.unwrap_or(0),
                        patch: c.patch.unwrap_or(0),
                        pre: c.pre.clone(),
                        build: Default::default(),
                    }
    }) {
        return None;
    }
    let trimmed = requirement.trim();
    let digits = trimmed.trim_start_matches(['^', '~', '=']).trim_start();
    let simple = digits.split('.').all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
    let mut replacement = latest.to_string();
    if simple && latest.pre.is_empty() {
        let precision = digits.split('.').count();
        let version = match precision {
            1 => latest.major.to_string(),
            2 => format!("{}.{}", latest.major, latest.minor),
            _ => latest.to_string(),
        };
        let candidate = format!("{}{version}", &trimmed[..trimmed.len() - digits.len()]);
        if VersionReq::parse(&candidate).is_ok_and(|r| r.matches(&latest)) {
            replacement = candidate;
        }
    }
    Some(DependencyUpdate { latest: latest.to_string(), replacement })
}

/// What the caret of a `Cargo.toml` completes, and the UTF-16 range an item replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionSpot {
    pub context: CompletionContext,
    pub from: u32,
    pub to: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompletionContext {
    /// A crate name typed at the start of a line of a dependency table; `assigned` when the line already gives it a
    /// value, which the completion keeps.
    Name { prefix: String, assigned: bool },
    /// The version requirement of `package`.
    Version { package: String },
    /// A feature of `package`, at the version `requirement` names (empty: the latest).
    Feature { package: String, requirement: String },
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-')
}

/// The opening quote of the basic string the end of `before` is inside, if any.
fn open_string(before: &str) -> Option<usize> {
    let mut open = None;
    let mut escaped = false;
    for (i, c) in before.char_indices() {
        match c {
            '\\' if open.is_some() => escaped = !escaped,
            '"' if !escaped => open = if open.is_some() { None } else { Some(i) },
            '#' if open.is_none() => return None,
            _ => escaped = false,
        }
        if c != '\\' {
            escaped = false;
        }
    }
    open
}

/// The value of `key = "…"` in `text`, the first one.
fn string_value(text: &str, key: &str) -> Option<String> {
    let mut rest = text;
    while let Some(at) = rest.find(key) {
        let before = rest[..at].chars().next_back();
        let after = rest[at + key.len()..].trim_start();
        if before.is_none_or(|c| !is_name_char(c))
            && let Some(value) = after.strip_prefix('=')
            && let Some(value) = value.trim_start().strip_prefix('"')
        {
            return value.split('"').next().map(str::to_owned);
        }
        rest = &rest[at + key.len()..];
    }
    None
}

/// The table header the line at `line_start` belongs to, and the lines of that table up to it.
fn table_of(text: &str, line_start: usize) -> Option<(String, &str)> {
    let above = &text[..line_start];
    let mut end = above.len();
    for line in above.lines().rev() {
        let start = end - line.len();
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            let header = trimmed.trim_start_matches('[');
            let header = header.split(']').next().unwrap_or("").trim();
            let header: String = header.chars().filter(|c| !c.is_whitespace()).collect();
            return Some((header, &text[start..line_start]));
        }
        end = start.saturating_sub(1);
    }
    None
}

fn is_dependency_table(header: &str) -> bool {
    ["dependencies", "dev-dependencies", "build-dependencies"]
        .iter()
        .any(|t| header == *t || header.ends_with(&format!(".{t}")))
}

/// The crate of a `[dependencies.<name>]` table.
fn dependency_subtable(header: &str) -> Option<&str> {
    ["dependencies.", "dev-dependencies.", "build-dependencies."].iter().find_map(|t| {
        let at = header.rfind(t)?;
        if at > 0 && !header[..at].ends_with('.') {
            return None;
        }
        let name = header[at + t.len()..].trim_matches(['"', '\'']);
        (!name.is_empty() && name.chars().all(is_name_char)).then_some(name)
    })
}

/// What a completion at the UTF-16 `offset` of a `Cargo.toml` offers: crate names at the start of a line of a
/// dependency table, versions in a requirement string, and features in a `features = [...]` list (on one line).
pub fn completion_at(text: &str, offset: u32) -> Option<CompletionSpot> {
    let mut units = 0;
    let byte = text.char_indices().find(|(_, c)| {
        let at = units >= offset;
        units += c.len_utf16() as u32;
        at
    });
    let byte = byte.map_or(text.len(), |(i, _)| i);
    let line_start = text[..byte].rfind('\n').map_or(0, |n| n + 1);
    let line_end = text[byte..].find('\n').map_or(text.len(), |n| byte + n);
    let (before, after) = (&text[line_start..byte], &text[byte..line_end]);
    let line = &text[line_start..line_end];
    let (header, table) = table_of(text, line_start)?;
    let utf16 = |b: usize| text[..b].encode_utf16().count() as u32;
    let string_end = byte + after.find('"').unwrap_or(after.len());
    let in_string = open_string(before).map(|q| line_start + q + 1);
    let key_of = |segment: &str| -> Option<String> {
        let key = segment.trim_end().strip_suffix('=')?.trim_end();
        let name: String = key.chars().rev().take_while(|c| is_name_char(*c)).collect();
        (!name.is_empty()).then(|| name.chars().rev().collect())
    };
    let own_source = |kv: &str| {
        kv.split_once('=')
            .is_some_and(|(k, _)| matches!(k.trim(), "registry" | "registry-index" | "git" | "path" | "workspace"))
    };
    let version_spot = |start: usize, package: String| {
        let skip = text[start..byte].len() - text[start..byte].trim_start_matches([' ', '^', '~', '<', '>', '=']).len();
        CompletionSpot {
            context: CompletionContext::Version { package },
            from: utf16(start + skip),
            to: utf16(string_end),
        }
    };
    let feature_spot = |start: usize, package: String, requirement: String| CompletionSpot {
        context: CompletionContext::Feature { package, requirement },
        from: utf16(start),
        to: utf16(string_end),
    };
    if let Some(package) = dependency_subtable(&header) {
        let below: Vec<&str> =
            text[line_start..].lines().skip(1).take_while(|l| !l.trim_start().starts_with('[')).collect();
        if table.lines().chain(below.iter().copied()).any(own_source) {
            return None;
        }
        // The table's keys, those below the caret's line included.
        let table = format!("{table}\n{}", below.join("\n"));
        let table = table.as_str();
        let package = string_value(table, "package").unwrap_or_else(|| package.to_owned());
        let start = in_string?;
        let opened = &text[line_start..start - 1];
        if key_of(opened).as_deref() == Some("version") {
            return Some(version_spot(start, package));
        }
        let list = opened.rfind('[')?;
        if key_of(&opened[..list]).as_deref() == Some("features") && !opened[list..].contains(']') {
            let requirement = string_value(table, "version").unwrap_or_default();
            return Some(feature_spot(start, package, requirement));
        }
        return None;
    }
    if !is_dependency_table(&header) {
        return None;
    }
    let Some(start) = in_string else {
        let typed = before.trim_start();
        if typed.is_empty() || !typed.chars().all(is_name_char) {
            return None;
        }
        let end = after.find(|c: char| !is_name_char(c)).unwrap_or(after.len());
        let assigned = after[end..].trim_start().starts_with(['=', '.']);
        return Some(CompletionSpot {
            context: CompletionContext::Name { prefix: typed.to_owned(), assigned },
            from: utf16(byte - typed.len()),
            to: utf16(byte + end),
        });
    };
    let eq = line.find('=')?;
    let key: String = line[..eq].trim().chars().filter(|c| is_name_char(*c)).collect();
    if key.is_empty() {
        return None;
    }
    let opened = &text[line_start..start - 1];
    if opened.trim_end().ends_with('=') && !opened.contains('{') {
        return Some(version_spot(start, key));
    }
    let brace = opened.find('{')?;
    let inline = &line[brace..];
    if inline.split([',', '{', '}']).any(own_source) {
        return None;
    }
    let package = string_value(inline, "package").unwrap_or(key);
    if key_of(opened).as_deref() == Some("version") {
        return Some(version_spot(start, package));
    }
    let list = opened.rfind('[')?;
    if list > brace && key_of(&opened[..list]).as_deref() == Some("features") && !opened[list..].contains(']') {
        let requirement = string_value(inline, "version").unwrap_or_default();
        return Some(feature_spot(start, package, requirement));
    }
    None
}

/// The features of the newest release of a crate that `requirement` allows (the newest when it is empty), from its
/// sparse-index file: named ones, and optional dependencies no feature names as `dep:`. `default` is left out.
pub fn parse_features(text: &str, requirement: &str) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    struct Dep {
        name: String,
        #[serde(default)]
        optional: bool,
    }
    #[derive(Deserialize)]
    struct Entry {
        vers: String,
        #[serde(default)]
        yanked: bool,
        #[serde(default)]
        features: std::collections::BTreeMap<String, Vec<String>>,
        #[serde(default)]
        features2: std::collections::BTreeMap<String, Vec<String>>,
        #[serde(default)]
        deps: Vec<Dep>,
    }
    let req = VersionReq::parse(requirement.trim()).ok().filter(|_| !requirement.trim().is_empty());
    let mut best: Option<(Version, Entry)> = None;
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let entry: Entry = serde_json::from_str(line).ok()?;
        let Ok(version) = Version::parse(&entry.vers) else { continue };
        let allowed = match &req {
            Some(req) => req.matches(&version),
            None => version.pre.is_empty(),
        };
        if entry.yanked || !allowed || best.as_ref().is_some_and(|(b, _)| *b >= version) {
            continue;
        }
        best = Some((version, entry));
    }
    let (_, entry) = best?;
    let mut all: Vec<String> = entry.features.keys().chain(entry.features2.keys()).cloned().collect();
    let named_deps: std::collections::HashSet<&str> = entry
        .features
        .values()
        .chain(entry.features2.values())
        .flatten()
        .filter_map(|v| v.strip_prefix("dep:"))
        .collect();
    all.extend(
        entry.deps.iter().filter(|d| d.optional && !named_deps.contains(d.name.as_str())).map(|d| d.name.clone()),
    );
    all.retain(|f| f != "default");
    all.sort();
    all.dedup();
    Some(all)
}

/// Crates of a crates.io search (`/api/v1/crates?q=…&sort=downloads`) as `name\tversion`: names that start
/// with `query` first (`-` and `_` alike), then names that contain it, each group in the answer's order. Crates
/// the search found by their description or keywords are left out.
pub fn parse_search(text: &str, query: &str) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    struct Hit {
        name: String,
        max_stable_version: Option<String>,
        max_version: String,
    }
    #[derive(Deserialize)]
    struct Answer {
        crates: Vec<Hit>,
    }
    let answer: Answer = serde_json::from_str(text).ok()?;
    let norm = |s: &str| s.to_ascii_lowercase().replace('-', "_");
    let query = norm(query);
    let (mut first, mut rest): (Vec<_>, Vec<_>) = (Vec::new(), Vec::new());
    for hit in answer.crates {
        let version = hit.max_stable_version.unwrap_or(hit.max_version);
        let row = format!("{}\t{version}", hit.name);
        let name = norm(&hit.name);
        if name.starts_with(&query) {
            first.push(row)
        } else if name.contains(&query) {
            rest.push(row)
        }
    }
    first.extend(rest);
    Some(first)
}

/// The search address of crates.io for a typed crate name.
pub fn search_url(query: &str) -> Option<String> {
    (!query.is_empty() && query.len() <= 64 && query.chars().all(is_name_char))
        .then(|| format!("https://crates.io/api/v1/crates?q={query}&per_page=50&sort=downloads"))
}

#[cfg(test)]
mod tests;
