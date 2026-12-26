//! Go to Declaration where a Java or Kotlin server answers nothing, as IntelliJ IDEA does: a package segment of a
//! `package` / `import` line leads to the package's folder, and a string literal that names a property key
//! (`getProperty("app.mail.host")`, Spring's `${app.mail.host}`) to the key in the project's configuration files. In a
//! `pom.xml`, a property, artifact, parent or `<module>` leads to its declaration.

use ide_core::{IdeResult, Location, Pos, Range, RequestId};
use ide_host::Host;
use ide_host::ops::{self, Channel};
use ide_search::{FileMatches, SearchQuery, SearchScope};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

pub fn applies(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some("java" | "kt" | "kts")) || is_pom(path)
}

fn is_pom(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "pom.xml") || path.extension().is_some_and(|e| e == "pom")
}

fn utf16(text: &str) -> u32 {
    text.encode_utf16().count() as u32
}

/// The package named up to the segment at byte `col` of a `package` / `import` line; None on a type, which is the
/// server's to answer.
pub fn package_segment_at(line: &str, col: usize) -> Option<String> {
    static LINE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(package|import)(?:\s+static)?\s+([\w.]+)").unwrap());
    let found = LINE.captures(line)?;
    let (import, name) = (&found[1] == "import", found.get(2)?);
    let parts: Vec<&str> = name.as_str().split('.').collect();
    let mut at = name.start();
    for (i, part) in parts.iter().enumerate() {
        let end = at + part.len();
        if (at..=end).contains(&col) {
            let whole = import && i + 1 == parts.len() && !line[name.end()..].starts_with('*');
            return (!part.is_empty() && !part.starts_with(char::is_uppercase) && !whole)
                .then(|| parts[..=i].join("."));
        }
        at = end + 1;
    }
    None
}

/// Where the packages of the file at `path` start: its own source root, by its `package` line, then the matching main
/// or test root, each for Java and Kotlin.
pub fn package_roots(path: &Path, text: &str) -> Vec<PathBuf> {
    static OWN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+([\w.]+)").unwrap());
    let Some(dir) = path.parent() else { return Vec::new() };
    let own = OWN.captures(text).map(|c| c[1].replace('.', "/")).unwrap_or_default();
    if !dir.ends_with(&own) {
        return Vec::new();
    }
    let Some(root) = dir.ancestors().nth(Path::new(&own).components().count()) else { return Vec::new() };
    let mut out = vec![root.to_path_buf()];
    let names: Vec<_> = root.iter().rev().take(3).map(|n| n.to_string_lossy().into_owned()).collect();
    if let [language, set, src] = names.as_slice()
        && src == "src"
        && matches!(language.as_str(), "java" | "kotlin")
        && let Some(sources) = root.ancestors().nth(2)
    {
        let other = if set == "test" { "main" } else { "test" };
        for set in [set.as_str(), other] {
            for language in ["java", "kotlin"] {
                let dir = sources.join(set).join(language);
                if !out.contains(&dir) {
                    out.push(dir);
                }
            }
        }
    }
    out
}

/// The folder of the package named at byte `col` of `line` in the file at `path`.
fn package_folder(path: &Path, text: &str, line: &str, col: usize) -> Option<PathBuf> {
    let package = package_segment_at(line, col)?.replace('.', "/");
    package_roots(path, text).into_iter().map(|root| root.join(&package)).find(|dir| dir.is_dir())
}

/// A property key a string literal names; `placeholder`: inside `${…}`, which YAML files define too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropertyKey {
    pub key: String,
    pub placeholder: bool,
}

/// The property key the string literal at byte `col` of `line` names.
pub fn property_key_at(line: &str, col: usize) -> Option<PropertyKey> {
    let mut start: Option<usize> = None;
    let mut chars = line.char_indices();
    while let Some((i, c)) = chars.next() {
        match (c, start) {
            ('\\', Some(_)) => {
                chars.next();
            }
            ('"', None) => start = Some(i),
            ('"', Some(from)) => {
                if from < col && col <= i {
                    return key_in_literal(&line[from + 1..i], col - from - 1);
                }
                start = None;
            }
            _ => {}
        }
    }
    None
}

fn key_in_literal(text: &str, col: usize) -> Option<PropertyKey> {
    static KEY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\w-]+(?:\[\d+\])?(?:\.[\w-]+(?:\[\d+\])?)*$").unwrap());
    // Kotlin writes the placeholder `\${key}`. Braces nest (`${a:${b:1}}`), so the first pair to close around `col`
    // is the innermost placeholder. Each: where its key starts, its first colon, whether a `$` opens it.
    let mut open: Vec<(usize, Option<usize>, bool)> = Vec::new();
    for (i, c) in text.char_indices() {
        match (c, open.last_mut()) {
            ('{', _) => open.push((i + 1, None, text[..i].ends_with('$'))),
            (':', Some((_, colon @ None, _))) => *colon = Some(i),
            ('}', Some(_)) => {
                let Some((from, colon, true)) = open.pop() else { continue };
                if (from - 2..=i).contains(&col) {
                    let end = colon.unwrap_or(i);
                    let key = text[from..end].trim();
                    return (col <= end && KEY.is_match(key))
                        .then(|| PropertyKey { key: key.to_owned(), placeholder: true });
                }
            }
            _ => {}
        }
    }
    KEY.is_match(text).then(|| PropertyKey { key: text.to_owned(), placeholder: false })
}

/// The dotted path of the mapping key on `line` of a YAML file, from the keys above it with less indent.
fn yaml_key_path(lines: &[&str], line: usize) -> Option<String> {
    static ENTRY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\s*)([^\s#:-][^:#]*?)\s*:(?:\s|$)").unwrap());
    let unquote = |s: &str| s.trim_matches(['"', '\'']).to_owned();
    let own = ENTRY.captures(lines.get(line)?)?;
    let mut path = vec![unquote(&own[2])];
    let mut indent = own[1].len();
    for above in lines[..line].iter().rev() {
        if indent == 0 {
            break;
        }
        if let Some(found) = ENTRY.captures(above).filter(|f| f[1].len() < indent) {
            path.insert(0, unquote(&found[2]));
            indent = found[1].len();
        }
    }
    Some(path.join("."))
}

async fn search(host: &Host, w: &str, pattern: String, include: &[&str]) -> IdeResult<Vec<FileMatches>> {
    let files: Arc<Mutex<Vec<FileMatches>>> = Arc::default();
    let sink = {
        let files = files.clone();
        Channel::new(move |event| {
            if let ops::search::SearchEvent::File { file } = event {
                files.lock().unwrap().push(file);
            }
        })
    };
    let query = SearchQuery {
        pattern,
        is_regex: true,
        case_sensitive: true,
        whole_word: false,
        include: include.iter().map(|m| (*m).to_owned()).collect(),
        exclude: Vec::new(),
        scope: SearchScope::Project,
        max_matches: 200,
        context: Default::default(),
        include_excluded: false,
        skip_large_files: true,
    };
    ops::search::search_start(host, w, RequestId::next(), query, sink).await?;
    let mut files = std::mem::take(&mut *files.lock().unwrap());
    files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(files)
}

/// Where `key` is defined: `.properties` files, and for a placeholder YAML files too (nested or flat keys).
pub async fn property_targets(host: &Host, w: &str, key: &PropertyKey) -> IdeResult<Vec<Location>> {
    let mut out = Vec::new();
    let name = regex::escape(&key.key);
    for file in search(host, w, format!(r"^\s*{name}\s*[=:\s]"), &["*.properties"]).await? {
        for m in &file.matches {
            let Some(at) = m.text.find(&key.key) else { continue };
            let from = m.text_offset + utf16(&m.text[..at]);
            let range = Range::new(Pos::new(m.line, from), Pos::new(m.line, from + utf16(&key.key)));
            out.push(Location { path: file.path.clone(), range, uri: None });
        }
    }
    if !key.placeholder {
        return Ok(out);
    }
    let last = regex::escape(key.key.rsplit('.').next().unwrap_or(&key.key));
    let pattern = format!(r#"^\s*['"]?(?:[\w.-]+\.)?{last}['"]?\s*:(\s|$)"#);
    for file in search(host, w, pattern, &["*.yml", "*.yaml"]).await? {
        let Ok(text) = std::fs::read_to_string(&file.path) else { continue };
        let lines: Vec<&str> = text.lines().collect();
        for m in &file.matches {
            if yaml_key_path(&lines, m.line as usize).as_deref() != Some(key.key.as_str()) {
                continue;
            }
            let line = lines[m.line as usize];
            let from = line.len() - line.trim_start().len();
            let to = line[from..].find(':').map_or(line.len(), |i| from + i);
            let range = Range::new(Pos::new(m.line, utf16(&line[..from])), Pos::new(m.line, utf16(&line[..to])));
            out.push(Location { path: file.path.clone(), range, uri: None });
        }
    }
    Ok(out)
}

/// The declarations at byte `offset` of `text`, which the server has none for.
pub async fn definitions(host: &Host, w: &str, path: &Path, text: &str, offset: usize) -> Vec<Location> {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let line = text[start..].lines().next().unwrap_or_default();
    let col = offset - start;
    if is_pom(path) {
        let pos = Pos::new(text[..start].matches('\n').count() as u32, utf16(&line[..col]));
        let pom = path.to_string_lossy().into_owned();
        let found = ops::build::maven_goto_declaration(host, w, pom, pos).await.ok().flatten();
        return found.into_iter().map(|f| Location { path: f.path.into(), range: f.range, uri: None }).collect();
    }
    if let Some(dir) = package_folder(path, text, line, col) {
        let top = Range::new(Pos::new(0, 0), Pos::new(0, 0));
        return vec![Location { path: dir.into(), range: top, uri: None }];
    }
    match property_key_at(line, col) {
        Some(key) => property_targets(host, w, &key).await.unwrap_or_default(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_segment_names_the_package_up_to_it() {
        let at = |line: &str, word: &str| package_segment_at(line, line.find(word).unwrap() + 1);
        assert_eq!(at("package com.acme.shop;", "acme").as_deref(), Some("com.acme"));
        assert_eq!(at("package com.acme.shop;", "shop").as_deref(), Some("com.acme.shop"));
        assert_eq!(at("import com.acme.shop.Cart;", "shop").as_deref(), Some("com.acme.shop"));
        assert_eq!(at("import static com.acme.Cart.total;", "acme").as_deref(), Some("com.acme"));
        assert_eq!(at("import com.acme.shop.*;", "shop").as_deref(), Some("com.acme.shop"));
        assert_eq!(at("import com.acme.shop.Cart;", "Cart"), None);
        assert_eq!(at("import static com.acme.Cart.total;", "total"), None);
        assert_eq!(at("import com.acme.total", "total"), None, "a Kotlin function");
        assert_eq!(at("var x = com.acme;", "acme"), None);
    }

    #[test]
    fn packages_start_at_the_files_own_root_then_the_other_source_set() {
        let roots = package_roots(Path::new("/p/src/test/java/com/acme/CartTest.java"), "package com.acme;\n");
        let want = ["/p/src/test/java", "/p/src/test/kotlin", "/p/src/main/java", "/p/src/main/kotlin"];
        assert_eq!(roots, want.map(PathBuf::from));
        assert!(package_roots(Path::new("/p/odd/A.java"), "package com.acme;\n").is_empty());
    }

    #[test]
    fn a_literal_names_a_key_and_a_placeholder_its_key_without_the_default() {
        let at = |line: &str, word: &str| property_key_at(line, line.find(word).unwrap() + 1);
        let key = |key: &str, placeholder| Some(PropertyKey { key: key.into(), placeholder });
        assert_eq!(at(r#"env.getProperty("app.mail.host")"#, "mail"), key("app.mail.host", false));
        assert_eq!(at(r#"@Value("${app.mail.host:none}")"#, "mail"), key("app.mail.host", true));
        assert_eq!(at(r#"@Value("${app.mail.host:none}")"#, "none"), None);
        assert_eq!(at(r#"f("a \" b", "c.d")"#, "c.d"), key("c.d", false));
        assert_eq!(at(r#"f("two words")"#, "words"), None);
        assert_eq!(at(r#"f("x") + name"#, "name"), None);
    }

    #[test]
    fn the_innermost_of_nested_placeholders_is_taken() {
        // `|` is the caret.
        let at = |text: &str| {
            let line = format!("@Scheduled(fixedDelayString = \"{text}\")");
            let col = line.find('|').unwrap();
            property_key_at(&line.replace('|', ""), col)
        };
        let key = |key: &str| Some(PropertyKey { key: key.into(), placeholder: true });
        assert_eq!(at("${app.de|lay:${common.delay:1000}}"), key("app.delay"));
        assert_eq!(at("${app.delay:${common.de|lay:1000}}"), key("common.delay"));
        assert_eq!(at("${app.delay:|${common.delay}}"), key("common.delay"));
        assert_eq!(at("${a:${b:${c.d|}}}"), key("c.d"));
        assert_eq!(at("${app.${pro|file}.delay}"), key("profile"));
        assert_eq!(at("#{'${app.de|lay:{}}'}"), key("app.delay"));
        assert_eq!(at("${a.b}|${c.d}"), key("c.d"));
        // A default, a key built from another placeholder, and an unclosed placeholder.
        assert_eq!(at("${app.delay:${common.delay:10|00}}"), None);
        assert_eq!(at("${app.delay:${common.delay}10|00}"), None);
        assert_eq!(at("${ap|p.${profile}.delay}"), None);
        assert_eq!(at("${app.de|lay:${common.delay}"), None);
    }

    #[test]
    fn a_yaml_key_is_named_by_its_parents() {
        let lines = ["app:", "  # note", "  mail:", "    host: a", "  port: 1", "app.flat.key: 2"];
        let path = |l| yaml_key_path(&lines, l);
        assert_eq!(path(3).as_deref(), Some("app.mail.host"));
        assert_eq!(path(4).as_deref(), Some("app.port"));
        assert_eq!(path(5).as_deref(), Some("app.flat.key"));
        assert_eq!(path(1), None);
    }
}
