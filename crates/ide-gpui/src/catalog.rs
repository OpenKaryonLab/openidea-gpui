//! Gradle version catalogs (`gradle/libs.versions.toml`, catalogs declared in settings), as the web's
//! `versionCatalog.ts`: in a build script, Go to Declaration on `libs.ktor.client` opens that alias in the TOML file.
//! Read from the files themselves, no Gradle run.

use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Versions,
    Libraries,
    Bundles,
    Plugins,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub section: Section,
    pub alias: String,
    /// 0-based line and UTF-16 column of the alias.
    pub line: u32,
    pub col: u32,
    /// The declaration as written (first line).
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Catalog {
    /// Accessor name in build scripts (`libs`).
    pub name: String,
    pub path: PathBuf,
    pub entries: Vec<Entry>,
}

fn section_of(name: &str) -> Option<Section> {
    match name {
        "versions" => Some(Section::Versions),
        "libraries" => Some(Section::Libraries),
        "bundles" => Some(Section::Bundles),
        "plugins" => Some(Section::Plugins),
        _ => None,
    }
}

/// Top-level keys of the catalog's four tables, with where they are declared.
pub fn parse(name: &str, path: &Path, text: &str) -> Catalog {
    let mut entries: Vec<Entry> = Vec::new();
    let mut section: Option<Section> = None;
    let mut depth = 0usize;
    for (line, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if depth == 0 && trimmed.starts_with('[') {
            let header = trimmed.split('#').next().unwrap_or("").trim();
            if let Some(inner) = header.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
                section = section_of(inner.trim());
                continue;
            }
        }
        if let (Some(sec), 0) = (section, depth) {
            let indent = raw.len() - raw.trim_start().len();
            let key = if let Some(rest) = trimmed.strip_prefix('"').or_else(|| trimmed.strip_prefix('\'')) {
                let quote = trimmed.as_bytes()[0] as char;
                rest.split(quote).next().map(|k| (k.to_owned(), indent + 1))
            } else {
                let k: String =
                    trimmed.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
                (!k.is_empty()).then_some((k, indent))
            };
            if let Some((alias, col)) = key {
                let after = &raw[col + alias.len()..];
                if let Some((_, value)) = after.split_once('=') {
                    let value = value.split(" #").next().unwrap_or("").trim().to_owned();
                    if !entries.iter().any(|e| e.section == sec && e.alias == alias) {
                        let col = raw[..col].encode_utf16().count() as u32;
                        entries.push(Entry { section: sec, alias, line: line as u32, col, value });
                    }
                }
            }
        }
        // A bundle's array or an inline table may span lines.
        let mut quote: Option<char> = None;
        for c in raw.chars() {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '#') => break,
                (None, '[' | '{') => depth += 1,
                (None, ']' | '}') => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
    }
    Catalog { name: name.to_owned(), path: path.to_path_buf(), entries }
}

/// Gradle's accessor for an alias: `-`, `_` and `.` all separate segments.
pub fn accessor_segments(alias: &str) -> Vec<&str> {
    alias.split(['-', '_', '.']).filter(|s| !s.is_empty()).collect()
}

/// The entry `segments` (after the catalog name) refer to: the longest prefix that names one.
pub fn entry<'a>(catalog: &'a Catalog, segments: &[&str]) -> Option<&'a Entry> {
    let (first, rest) = segments.split_first()?;
    let (section, path) = match *first {
        "versions" => (Section::Versions, rest),
        "bundles" => (Section::Bundles, rest),
        "plugins" => (Section::Plugins, rest),
        _ => (Section::Libraries, segments),
    };
    (1..=path.len()).rev().find_map(|n| {
        let want = path[..n].join(".");
        catalog.entries.iter().find(|e| e.section == section && accessor_segments(&e.alias).join(".") == want)
    })
}

/// The dotted accessor chain around byte `pos` in `line` (`libs.spring.boot.starter`): byte range and segments.
pub fn chain_at(line: &str, pos: usize) -> Option<(usize, usize, Vec<&str>)> {
    let b = line.as_bytes();
    let word = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_');
    let mut from = pos.min(b.len());
    while from > 0 && (word(from - 1) || (b[from - 1] == b'.' && from >= 2 && word(from - 2))) {
        from -= 1;
    }
    let mut to = pos.min(b.len());
    while to < b.len() && (word(to) || (b[to] == b'.' && word(to + 1))) {
        to += 1;
    }
    if to <= from || !(b[from].is_ascii_alphabetic() || b[from] == b'_') {
        return None;
    }
    let segments: Vec<&str> = line[from..to].split('.').collect();
    (segments.len() > 1).then_some((from, to, segments))
}

/// A catalog declared in settings: from a file (relative to the build root) or a published `group:artifact:version`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Declared {
    File { name: String, file: String },
    Published { name: String, artifact: String },
}

/// The catalogs a settings script declares as `create("name") { from(files("path")) }` or `{ from("g:a:v") }`, or as a
/// Kotlin delegate: `val name by creating { … }`.
pub fn declared_catalogs(settings: &str) -> Vec<Declared> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?x)
            \b(?:create|register|maybeCreate|named|getByName)\s*\(\s*(?:"(\w+)"|'(\w+)')\s*\)\s*\{
            |\bval\s+(\w+)\s*(?::\s*[\w.]+(?:<[\w.]+>)?\s*)?\bby\s+(?:creating|registering|getting|existing)\s*\{"#,
        )
        .unwrap()
    });
    static FROM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\bfrom\s*\(\s*(files\s*\(\s*)?(?:"([^"\n]*)"|'([^'\n]*)')"#).unwrap());
    let mut out = Vec::new();
    for head in HEAD.captures_iter(settings) {
        let Some(name) = (1..=3).find_map(|i| head.get(i)) else { continue };
        let name = name.as_str().to_owned();
        let body = &settings[head.get(0).map_or(0, |m| m.end())..];
        let Some(from) = FROM.captures(&body[..body.find('}').unwrap_or(body.len())]) else { continue };
        let Some(source) = from.get(2).or(from.get(3)) else { continue };
        let source = source.as_str().to_owned();
        if from.get(1).is_some() {
            out.push(Declared::File { name, file: source });
        } else if source.split(':').count() == 3 {
            out.push(Declared::Published { name, artifact: source });
        }
    }
    out
}

/// The settings script of the nearest enclosing build of `script` within `root`, and that build's root.
pub fn build_root(script: &Path, root: &Path) -> (PathBuf, Option<String>) {
    let mut dir = script.parent().map(Path::to_path_buf);
    while let Some(d) = dir {
        for name in ["settings.gradle.kts", "settings.gradle"] {
            if let Ok(text) = std::fs::read_to_string(d.join(name)) {
                return (d, Some(text));
            }
        }
        if d == root || !d.starts_with(root) {
            break;
        }
        dir = d.parent().map(Path::to_path_buf);
    }
    (root.to_path_buf(), None)
}

/// The catalogs a build script sees from files: those declared in its build's settings, and `libs` from
/// `gradle/libs.versions.toml` unless settings name another `libs`. Published catalogs are left to the caller.
pub fn file_catalogs(script: &Path, root: &Path) -> (Vec<Catalog>, Vec<Declared>) {
    let (build_root, settings) = build_root(script, root);
    let mut declared = declared_catalogs(settings.as_deref().unwrap_or(""));
    if !declared
        .iter()
        .any(|d| matches!(d, Declared::File { name, .. } | Declared::Published { name, .. } if name == "libs"))
    {
        declared.push(Declared::File { name: "libs".into(), file: "gradle/libs.versions.toml".into() });
    }
    let mut catalogs = Vec::new();
    let mut published = Vec::new();
    for d in declared {
        match d {
            Declared::File { name, file } => {
                let path = build_root.join(file.trim_start_matches("./"));
                if let Ok(text) = std::fs::read_to_string(&path) {
                    catalogs.push(parse(&name, &path, &text));
                }
            }
            other => published.push(other),
        }
    }
    (catalogs, published)
}

/// Whether `path` is a Gradle build script.
pub fn is_script(path: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".gradle.kts") || n.ends_with(".gradle"))
}

/// The catalog entry of the accessor at UTF-16 column `col` of `line` in a script, among `catalogs`.
pub fn lookup<'a>(catalogs: &'a [Catalog], line: &str, byte: usize) -> Option<(&'a Catalog, &'a Entry)> {
    let (_, _, segments) = chain_at(line, byte)?;
    let catalog = catalogs.iter().find(|c| c.name == segments[0])?;
    Some((catalog, entry(catalog, &segments[1..])?))
}

/// A version as Gradle reads it: a string, `{ ref = "alias" }`, or a rich version (`{ strictly = "[1,2[", prefer = "1.5" }`).
fn version_text(value: &toml::Value, versions: Option<&toml::Value>) -> Option<String> {
    match value {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Table(t) => {
            if let Some(alias) = t.get("ref").and_then(|r| r.as_str()) {
                // Gradle takes `-`, `_` and `.` in an alias for the same separator.
                let same = |k: &str| accessor_segments(k) == accessor_segments(alias);
                let found = versions?.as_table()?.iter().find(|(k, _)| same(k))?.1;
                return version_text(found, None);
            }
            let rich: Vec<String> = ["strictly", "require", "prefer"]
                .iter()
                .filter_map(|k| Some(format!("{k} {}", t.get(*k)?.as_str()?)))
                .collect();
            (!rich.is_empty()).then(|| rich.join(", "))
        }
        _ => None,
    }
}

/// What `entry` stands for in the catalog file `text`, one line per dependency: `group:artifact:version` of a library
/// or of each library of a bundle, `id:version` of a plugin, the version itself.
pub fn resolved(text: &str, entry: &Entry) -> Option<Vec<String>> {
    let doc: toml::Table = toml::from_str(text).ok()?;
    let versions = doc.get("versions");
    let with_version =
        |name: String, value: &toml::Value| match value.get("version").and_then(|v| version_text(v, versions)) {
            Some(version) => format!("{name}:{version}"),
            None => name,
        };
    let library = |value: &toml::Value| {
        if let Some(s) = value.as_str() {
            return Some(s.to_owned());
        }
        let field = |k: &str| value.get(k).and_then(|v| v.as_str());
        let module = match field("module") {
            Some(module) => module.to_owned(),
            None => format!("{}:{}", field("group")?, field("name")?),
        };
        Some(with_version(module, value))
    };
    let table = |name: &str| doc.get(name).and_then(|t| t.as_table());
    match entry.section {
        Section::Versions => Some(vec![version_text(table("versions")?.get(&entry.alias)?, None)?]),
        Section::Libraries => Some(vec![library(table("libraries")?.get(&entry.alias)?)?]),
        Section::Plugins => {
            let value = table("plugins")?.get(&entry.alias)?;
            let id = value.as_str().or_else(|| value.get("id")?.as_str())?;
            Some(vec![with_version(id.to_owned(), value)])
        }
        Section::Bundles => {
            let libraries = table("libraries")?;
            let names = table("bundles")?.get(&entry.alias)?.as_array()?;
            let lines = names.iter().filter_map(|n| n.as_str()).map(|name| {
                let same = |k: &str| accessor_segments(k) == accessor_segments(name);
                libraries.iter().find(|(k, _)| same(k)).and_then(|(_, v)| library(v)).unwrap_or_else(|| name.to_owned())
            });
            Some(lines.collect())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const TOML: &str = "[versions]\nktor = \"2.3.4\"\n\n[libraries]\nktor-client = { module = \"io.ktor:ktor-client-core\", version.ref = \"ktor\" }\n\"ktor-client-cio\" = { module = \"io.ktor:ktor-client-cio\", version.ref = \"ktor\" }\nspring_boot_starter = \"org.springframework.boot:spring-boot-starter:3.2.0\"\n\n[bundles]\nktor = [\n  \"ktor-client\",\n  \"ktor-client-cio\",\n]\n\n[plugins]\nkotlin-jvm = { id = \"org.jetbrains.kotlin.jvm\", version = \"1.9.22\" }\n";

    #[test]
    fn a_catalog_lists_its_aliases_where_they_are_declared() {
        let c = parse("libs", Path::new("/p/gradle/libs.versions.toml"), TOML);
        let list: Vec<(Section, &str, u32, u32)> =
            c.entries.iter().map(|e| (e.section, e.alias.as_str(), e.line, e.col)).collect();
        assert_eq!(
            list,
            vec![
                (Section::Versions, "ktor", 1, 0),
                (Section::Libraries, "ktor-client", 4, 0),
                (Section::Libraries, "ktor-client-cio", 5, 1),
                (Section::Libraries, "spring_boot_starter", 6, 0),
                (Section::Bundles, "ktor", 9, 0),
                (Section::Plugins, "kotlin-jvm", 15, 0),
            ]
        );
    }

    #[test]
    fn accessors_find_their_entries() {
        let c = parse("libs", Path::new("/p/gradle/libs.versions.toml"), TOML);
        let line = "    implementation(libs.ktor.client.cio)";
        let at = line.find("cio").unwrap();
        let (_, e) = lookup(std::slice::from_ref(&c), line, at).unwrap();
        assert_eq!(e.alias, "ktor-client-cio");
        let at = line.find("libs").unwrap() + 2;
        assert_eq!(lookup(std::slice::from_ref(&c), line, at).unwrap().1.alias, "ktor-client-cio", "the whole chain");
        let line = "implementation(libs.spring.boot.starter)";
        assert_eq!(lookup(std::slice::from_ref(&c), line, 22).unwrap().1.line, 6);
        let line = "alias(libs.plugins.kotlin.jvm)";
        assert_eq!(lookup(std::slice::from_ref(&c), line, 20).unwrap().1.section, Section::Plugins);
        let line = "version = libs.versions.ktor.get()";
        assert_eq!(lookup(std::slice::from_ref(&c), line, 18).unwrap().1.section, Section::Versions);
        let line = "implementation(libs.bundles.ktor)";
        assert_eq!(lookup(std::slice::from_ref(&c), line, 22).unwrap().1.section, Section::Bundles);
        assert_eq!(lookup(std::slice::from_ref(&c), "implementation(other.ktor)", 18), None);
        assert_eq!(chain_at("val x = 1", 4), None);
    }

    #[test]
    fn an_entry_resolves_to_its_coordinates() {
        let toml = "[versions]\nktor = \"2.3.4\"\nguava = { strictly = \"[31,33[\", prefer = \"32.1\" }\n\n[libraries]\nktor-client = { module = \"io.ktor:client\", version.ref = \"ktor\" }\nguava = { group = \"com.google.guava\", name = \"guava\", version.ref = \"guava\" }\nbom-managed = { module = \"a:b\" }\nplain = \"c:d:1.0\"\n\n[bundles]\nall = [\n  \"ktor_client\", # same alias\n  \"plain\",\n]\n\n[plugins]\njvm = { id = \"org.jvm\", version = \"1.9\" }\n";
        let c = parse("libs", Path::new("/p/gradle/libs.versions.toml"), toml);
        let of = |chain: &str| {
            let (_, e) = lookup(std::slice::from_ref(&c), chain, 6).unwrap();
            resolved(toml, e).unwrap().join(" | ")
        };
        assert_eq!(of("libs.ktor.client"), "io.ktor:client:2.3.4");
        assert_eq!(of("libs.guava"), "com.google.guava:guava:strictly [31,33[, prefer 32.1");
        assert_eq!(of("libs.bom.managed"), "a:b", "a BOM gives the version");
        assert_eq!(of("libs.bundles.all"), "io.ktor:client:2.3.4 | c:d:1.0");
        assert_eq!(of("libs.plugins.jvm"), "org.jvm:1.9");
        assert_eq!(of("libs.versions.ktor"), "2.3.4");
    }

    #[test]
    fn settings_declare_more_catalogs() {
        let settings = "dependencyResolutionManagement {\n  versionCatalogs {\n    create(\"tools\") { from(files(\"gradle/tools.versions.toml\")) }\n    create(\"spring\") {\n      from(\"org.springframework:catalog:1.0\")\n    }\n  }\n}\n";
        assert_eq!(
            declared_catalogs(settings),
            vec![
                Declared::File { name: "tools".into(), file: "gradle/tools.versions.toml".into() },
                Declared::Published { name: "spring".into(), artifact: "org.springframework:catalog:1.0".into() },
            ]
        );
    }

    #[test]
    fn a_kotlin_delegate_names_its_catalog() {
        let settings = r#"versionCatalogs {
            val empty by creating
            val tools by creating { from(files("gradle/deps.toml")) }
            val testing by registering {
              from(files("gradle/testing.toml"))
            }
            val typed: VersionCatalogBuilder by creating { from(files("gradle/typed.toml")) }
            val lazy: NamedDomainObjectProvider<VersionCatalogBuilder> by registering { from("com.acme:catalog:1.0") }
            val libs by getting { from(files("gradle/main.toml")) }
            val shared by existing { from(files("gradle/shared.toml")) }
            val other = create("named") { from(files("named.toml")) }
        }"#;
        let file = |name: &str, file: &str| Declared::File { name: name.into(), file: file.into() };
        assert_eq!(
            declared_catalogs(settings),
            [
                file("tools", "gradle/deps.toml"),
                file("testing", "gradle/testing.toml"),
                file("typed", "gradle/typed.toml"),
                Declared::Published { name: "lazy".into(), artifact: "com.acme:catalog:1.0".into() },
                file("libs", "gradle/main.toml"),
                file("shared", "gradle/shared.toml"),
                file("named", "named.toml"),
            ]
        );
    }

    #[test]
    fn a_build_without_settings_reads_the_catalog_of_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("build.gradle");
        std::fs::create_dir_all(dir.path().join("gradle")).unwrap();
        std::fs::write(&script, "dependencies { implementation(libs.ktor.client) }\n").unwrap();
        std::fs::write(
            dir.path().join("gradle/libs.versions.toml"),
            "[libraries]\nktor-client = \"io.ktor:ktor-client-core:2.3.0\"\n",
        )
        .unwrap();
        let (catalogs, _) = file_catalogs(&script, dir.path());
        assert_eq!(catalogs.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["libs"]);
    }
}
