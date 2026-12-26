//! Version catalog lookups by name, as convention plugins make them (the generated `libs.…` accessors don't exist
//! there): `extensions.getByType<VersionCatalogsExtension>().named("libs").findLibrary("x")`.

use crate::catalog::{self, Catalog, Entry, Section};
use regex::Regex;
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lookup {
    pub section: Section,
    pub alias: String,
    /// The bytes of the alias, without its quotes.
    pub range: Range<usize>,
    /// The name the catalog is looked up by, when the file tells.
    pub catalog: Option<String>,
    /// The variable or property the lookup is made on.
    pub receiver: Option<String>,
}

/// How far before a lookup its receiver is searched.
const REACH: usize = 400;

static CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bfind(Library|Bundle|Version|Plugin)\s*\(\s*["']([\w.-]*)"#).unwrap());
static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?s)//[^\n]*|/\*.*?(?:\*/|$)|""".*?(?:"""|$)|'''.*?(?:'''|$)|"(?:[^"\\\n]|\\.)*"?|'(?:[^'\\\n]|\\.)*'?"#,
    )
    .unwrap()
});

/// Whether a Kotlin, Java or Groovy source is build logic that looks up catalog entries.
fn has_lookups(text: &str) -> bool {
    static GRADLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\borg\.gradle\b").unwrap());
    CALL.is_match(text) && GRADLE.is_match(text)
}

fn blank(out: &mut String, token: &str, keep: impl Fn(char) -> bool) {
    for c in token.chars() {
        if keep(c) { out.push(c) } else { out.extend(std::iter::repeat_n(' ', c.len_utf8())) }
    }
}

/// `text` with comments blanked and, with `strings`, the punctuation in strings too, at the same offsets.
fn code_of(text: &str, strings: bool) -> String {
    let (mut out, mut at) = (String::with_capacity(text.len()), 0);
    for token in TOKENS.find_iter(text) {
        out.push_str(&text[at..token.start()]);
        at = token.end();
        if token.as_str().starts_with('/') {
            blank(&mut out, token.as_str(), |c| c == '\n');
        } else if strings {
            blank(&mut out, token.as_str(), |c| c.is_ascii_alphanumeric() || matches!(c, '_' | '\n' | '"' | '\''));
        } else {
            out.push_str(token.as_str());
        }
    }
    out.push_str(&text[at..]);
    out
}

/// Where the declaration that `from` is in ends: at a line break, unless the expression goes on.
fn declaration_end(code: &str, from: usize) -> usize {
    static BY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bby\s*$").unwrap());
    static GOES_ON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:\??\.|[=:{]|by\b|get\s*\()").unwrap());
    let (mut depth, mut last) = (0usize, ' ');
    for (i, c) in code[from..].char_indices().map(|(i, c)| (from + i, c)) {
        match c {
            '(' | '{' => depth += 1,
            ')' | '}' if depth == 0 => return i,
            ')' | '}' => depth -= 1,
            ';' if depth == 0 => return i,
            '\n' if depth == 0
                && !matches!(last, '=' | '.' | ':')
                && !BY.is_match(&code[from..i])
                && !GOES_ON.is_match(&code[i..]) =>
            {
                return i;
            }
            _ => {}
        }
        if !c.is_whitespace() {
            last = c;
        }
    }
    code.len()
}

/// The catalog `name` holds at `pos`: `val name = ….named("libs")`, also as a getter or `by lazy { … }`. The closest
/// declaration above counts, or one below (a property). A parameter hides others.
fn assigned_catalog(code: &str, name: &str, pos: usize) -> Option<String> {
    static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\bnamed\s*\(\s*(?:"(\w+)"|'(\w+)')\s*\)"#).unwrap());
    let declaration = Regex::new(&format!(
        r"\b(?:val|var|def|final|VersionCatalog)\s+(?:VersionCatalog\s+)?(?:\w+\.)*({name})\b|\b({name})\s*:\s*VersionCatalog\b"
    ))
    .ok()?;
    let found: Vec<(usize, usize)> = declaration
        .captures_iter(code)
        .filter_map(|m| Some((m.get(0)?.start(), m.get(1).or(m.get(2))?.end())))
        .collect();
    let (_, from) = *found.iter().rev().find(|(start, _)| *start < pos).or(found.first())?;
    let named = NAMED.captures(&code[from..declaration_end(code, from)])?;
    Some(named.get(1).or(named.get(2))?.as_str().to_owned())
}

/// The lookup whose alias byte `pos` is in or next to.
pub fn at(text: &str, pos: usize) -> Option<Lookup> {
    static NAMED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\bnamed\s*\(\s*(?:"(\w+)"|'(\w+)')\s*\)\s*\??\.\s*$"#).unwrap());
    static RECEIVER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\w+)\s*(?:\(\s*\)\s*)?\??\.\s*$").unwrap());
    let line = text[..pos].rfind('\n').map_or(0, |i| i + 1);
    let end = text[pos..].find('\n').map_or(text.len(), |i| pos + i);
    let call = CALL.captures_iter(&text[line..end]).find(|m| {
        let alias = m.get(2).unwrap().range();
        (line + alias.start..=line + alias.end).contains(&pos)
    })?;
    let (kind, alias) = (&call[1], call.get(2)?);
    let range = line + alias.start()..line + alias.end();
    // A computed name (`"lib-$name"`) names no entry.
    if text[range.end..end].chars().next().is_some_and(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | ')')) {
        return None;
    }
    let start = line + call.get(0)?.start();
    let code = code_of(text, true);
    // In a comment.
    if code[start..].starts_with(' ') {
        return None;
    }
    let reach = (start.saturating_sub(REACH)..start).find(|i| code.is_char_boundary(*i)).unwrap_or(start);
    let before = &code[reach..start];
    let named = NAMED.captures(before).and_then(|m| Some(m.get(1).or(m.get(2))?.as_str().to_owned()));
    let receiver = RECEIVER.captures(before).map(|m| m[1].to_owned());
    // `pluginManager.findPlugin("java")` asks for an applied plugin.
    let plugins = ["plugins", "pluginManager", "getPlugins", "getPluginManager"];
    if kind == "Plugin" && named.is_none() && receiver.as_deref().is_none_or(|r| plugins.contains(&r)) {
        return None;
    }
    let section = match kind {
        "Library" => Section::Libraries,
        "Bundle" => Section::Bundles,
        "Version" => Section::Versions,
        _ => Section::Plugins,
    };
    let catalog = named.or_else(|| assigned_catalog(&code, receiver.as_deref()?, start));
    Some(Lookup { section, alias: alias.as_str().to_owned(), range, catalog, receiver })
}

/// Whether the settings of the build in `outer` make the build in `dir` part of it: its `buildSrc`, or one included by
/// a literal path.
fn includes_build(outer: &Path, settings: &str, dir: &Path) -> bool {
    static INCLUDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\bincludeBuild\s*\(?\s*(?:file\s*\(\s*)?(?:"([^"$\n]+)"|'([^'\n]+)')\s*(.?)"#).unwrap()
    });
    let same =
        |path: &Path| dunce::canonicalize(path).ok().zip(dunce::canonicalize(dir).ok()).is_some_and(|(a, b)| a == b);
    same(&outer.join("buildSrc"))
        || INCLUDE.captures_iter(&code_of(settings, false)).any(|m| {
            let path = m.get(1).or(m.get(2)).map_or("", |p| p.as_str());
            &m[3] != "+" && same(&outer.join(path))
        })
}

/// The catalogs the lookups of `file` are made in. A plugin's code sees those of the build it is applied to: for
/// sources, the build including theirs (`buildSrc`, `includeBuild`) if it has catalogs.
fn catalogs(file: &Path, root: &Path) -> Vec<Catalog> {
    let (own, _) = catalog::build_root(file, root);
    let source = file.strip_prefix(&own).is_ok_and(|rest| rest.components().any(|c| c.as_os_str() == "src"));
    if own != root && own.starts_with(root) && source {
        let (outer, settings) = catalog::build_root(&own, root);
        if includes_build(&outer, settings.as_deref().unwrap_or(""), &own) {
            // Any file in the including build has its catalogs.
            let (found, _) = catalog::file_catalogs(&outer.join("build.gradle"), root);
            if !found.is_empty() {
                return found;
            }
        }
    }
    catalog::file_catalogs(file, root).0
}

/// The lookup at byte `pos` of `text` in `file`, with the catalogs it can mean: the one it names, else all of them.
fn resolve(file: &Path, root: &Path, text: &str, pos: usize) -> Option<(Lookup, Vec<Catalog>)> {
    let source = file.extension().is_some_and(|e| e == "kt" || e == "java" || e == "groovy");
    if !catalog::is_script(file) && !source {
        return None;
    }
    let lookup = at(text, pos)?;
    if source && !has_lookups(text) {
        return None;
    }
    let mut all = catalogs(file, root);
    match (&lookup.catalog, &lookup.receiver) {
        (Some(name), _) => all.retain(|c| c.name == *name),
        (None, Some(name)) if all.iter().any(|c| c.name == *name) => all.retain(|c| c.name == *name),
        _ => {}
    }
    Some((lookup, all))
}

/// The catalog entry the lookup at byte `pos` names, and the bytes of its alias.
pub fn entry(file: &Path, root: &Path, text: &str, pos: usize) -> Option<(Catalog, Entry, Range<usize>)> {
    let (lookup, all) = resolve(file, root, text, pos)?;
    let want = catalog::accessor_segments(&lookup.alias);
    all.into_iter().find_map(|c| {
        let named = |e: &&Entry| e.section == lookup.section && catalog::accessor_segments(&e.alias) == want;
        let entry = c.entries.iter().find(named)?.clone();
        Some((c, entry, lookup.range.clone()))
    })
}

/// An alias and what it stands for.
pub type Alias = (String, String);

/// The aliases that complete the lookup at byte `pos`, and the bytes they replace.
pub fn complete(file: &Path, root: &Path, text: &str, pos: usize) -> Option<(Range<usize>, Vec<Alias>)> {
    let (lookup, all) = resolve(file, root, text, pos)?;
    let mut found: Vec<(String, String)> = Vec::new();
    for catalog in &all {
        let source = std::fs::read_to_string(&catalog.path).unwrap_or_default();
        for entry in catalog.entries.iter().filter(|e| e.section == lookup.section) {
            let key = catalog::accessor_segments(&entry.alias);
            if !found.iter().any(|(alias, _)| catalog::accessor_segments(alias) == key) {
                let detail = catalog::resolved(&source, entry).unwrap_or_default().join(", ");
                found.push((entry.alias.clone(), detail));
            }
        }
    }
    (!found.is_empty()).then_some((lookup.range, found))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// The lookup at `|` in `text`.
    fn lookup(text: &str) -> Option<Lookup> {
        at(&text.replacen('|', "", 1), text.find('|').unwrap())
    }

    #[test]
    fn a_lookup_is_read_with_its_table_and_alias() {
        for (text, section, alias) in [
            (r#"libs.findLibrary("a|b-c").get()"#, Section::Libraries, "ab-c"),
            ("libs.findBundle('w|eb')", Section::Bundles, "web"),
            (r#"libs.findVersion( "|jvm" )"#, Section::Versions, "jvm"),
            (r#"libs.findPlugin("a.b|")"#, Section::Plugins, "a.b"),
            (r#"libs.findPlugin("|")"#, Section::Plugins, ""),
            (
                r#"add("x", libs.findLibrary("one").get()); add("y", libs.findLibrary("t|wo").get())"#,
                Section::Libraries,
                "two",
            ),
        ] {
            let found = lookup(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!((found.section, found.alias.as_str()), (section, alias), "{text}");
            assert_eq!(found.receiver.as_deref(), Some("libs"), "{text}");
        }
        for text in [
            r#"libs.find|Library("a")"#,
            r#"libs.findLibrary("a").g|et()"#,
            r#"libs.findLibrary("lib-|$name")"#,
            r#"pluginManager.findPlugin("ja|va")"#,
            r#"project.plugins.findPlugin("ja|va")"#,
            r#"project.getPluginManager().findPlugin("ja|va")"#,
            r#"with(pluginManager) { findPlugin("ja|va") }"#,
            r#"// libs.findLibrary("a|")"#,
            "/**\n * libs.findLibrary(\"a|\")\n */",
            r#"repo.findLibraryByName("a|")"#,
        ] {
            assert_eq!(lookup(text), None, "{text}");
        }
    }

    #[test]
    fn the_catalog_is_the_one_the_receiver_was_looked_up_as() {
        for text in [
            r#"versionCatalogs.named("tools").findLibrary("a|")"#,
            "extensions.getByType<VersionCatalogsExtension>()\n  .named(\"tools\")\n  .findLibrary(\"a|\")",
            "val c = the<VersionCatalogsExtension>().named(\"tools\")\nc.findLibrary(\"a|\")",
            "val c: VersionCatalog = versionCatalogs.named(\"tools\")\nc\n  .findLibrary(\"a|\")",
            "private val c by lazy { versionCatalogs.named(\"tools\") }\nc.findLibrary(\"a|\")",
            "val Project.c\n  get() = versionCatalogs.named(\"tools\")\nfun f() = c.findLibrary(\"a|\")",
            "def c = extensions.getByType(VersionCatalogsExtension).named('tools')\nc.findLibrary('a|')",
            "VersionCatalog c = x.getByType(VersionCatalogsExtension.class).named(\"tools\");\nc.findLibrary(\"a|\");",
            "val c =\n  extensions\n    .getByType<VersionCatalogsExtension>()\n    .named(\"tools\")\nc.findLibrary(\"a|\")",
            "maven(\"https://x\"); versionCatalogs.named(\"tools\").findLibrary(\"a|\")",
            "val c = x\n  // the (catalog\n  .named(\"tools\")\nc.findLibrary(\"a|\")",
            "val c = x.get(\")\").named(\"tools\")\n// val c = x.named(\"old\")\nc.findLibrary(\"a|\")",
            "fun f() = c.findLibrary(\"a|\")\nval c = versionCatalogs.named(\"tools\")",
            "fun a() { val c = x.named(\"libs\") }\nfun b() { val c = x.named(\"tools\"); c.findLibrary(\"a|\") }\nfun d() { val c = x.named(\"libs\") }",
        ] {
            assert_eq!(lookup(text).and_then(|l| l.catalog).as_deref(), Some("tools"), "{text}");
        }
        for text in [
            "val c = catalog()\nval d = versionCatalogs.named(\"tools\")\nc.findLibrary(\"a|\")",
            "val c = catalog() // The main one.\nval d = versionCatalogs.named(\"tools\")\nc.findLibrary(\"a|\")",
            "fun f() { val c = x.named(\"tools\") }\nfun g(c: VersionCatalog) = c.findLibrary(\"a|\")",
            "void f() { VersionCatalog c = x.named(\"tools\"); }\nvoid g(VersionCatalog c) { c.findLibrary(\"a|\"); }",
        ] {
            let found = lookup(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!((found.catalog, found.receiver.as_deref()), (None, Some("c")), "{text}");
        }
    }

    /// A build with an included `build-logic`, each with a catalog, plus `extra` files.
    fn project(extra: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let library = |id: &str| format!("[libraries]\nspring-core = \"{id}\"\n");
        let (main, logic) = (library("g:main:1"), format!("{}own = \"g:own:1\"\n", library("g:logic:1")));
        let files = [
            ("settings.gradle.kts", "pluginManagement { includeBuild(extra); includeBuild(\"build-logic\") }"),
            ("gradle/libs.versions.toml", &main),
            ("build-logic/settings.gradle.kts", ""),
            ("build-logic/gradle/libs.versions.toml", &logic),
            ("build-logic/buildSrc/settings.gradle.kts", ""),
        ];
        for (name, text) in files.iter().chain(extra) {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    /// The coordinates of the entry at `|` of `file`.
    fn found(dir: &Path, file: &str, text: &str) -> Option<String> {
        let (catalog, entry, _) = entry(&dir.join(file), dir, &text.replacen('|', "", 1), text.find('|').unwrap())?;
        Some(catalog::resolved(&std::fs::read_to_string(catalog.path).unwrap(), &entry)?.join(" "))
    }

    const PLUGIN: &str = "build-logic/convention/src/main/kotlin/Conventions.kt";

    #[test]
    fn a_plugin_looks_in_the_catalogs_of_the_build_it_is_applied_to() {
        let dir = project(&[]);
        let kotlin = |body: &str| format!("import org.gradle.api.Project\n\n{body}\n");
        for (file, text) in [
            (PLUGIN, kotlin(r#"fun Project.f() = libs.findLibrary("spring.|core").get()"#)),
            (
                "build-logic/src/main/java/Conv.java",
                "import org.gradle.api.Plugin;\nlibs.findLibrary(\"spring|_core\");".into(),
            ),
            ("build-logic/src/main/groovy/conv.gradle", "libs.findLibrary('spring|-core').get()".into()),
            ("buildSrc/src/main/kotlin/conv.gradle.kts", r#"libs.findLibrary("spring|-core").get()"#.into()),
        ] {
            assert_eq!(found(dir.path(), file, &text).as_deref(), Some("g:main:1"), "{file}");
        }
        let text = kotlin(r#"val x = libs.findLibrary("spring|-core")"#);
        let nested = "build-logic/buildSrc/src/main/kotlin/A.kt";
        assert_eq!(found(dir.path(), nested, &text).as_deref(), Some("g:logic:1"), "of the build it belongs to");
        let script = r#"c.findLibrary("spring|-core")"#;
        assert_eq!(found(dir.path(), "build-logic/build.gradle.kts", script).as_deref(), Some("g:logic:1"));
        let own = kotlin(r#"val x = libs.findLibrary("o|wn")"#);
        assert_eq!(found(dir.path(), PLUGIN, &own), None, "only the plugin's own build has it");
        std::fs::remove_file(dir.path().join("gradle/libs.versions.toml")).unwrap();
        assert_eq!(found(dir.path(), PLUGIN, &own).as_deref(), Some("g:own:1"), "nothing better is known");

        let apart = project(&[("settings.gradle.kts", "// includeBuild(\"build-logic\")")]);
        assert_eq!(found(apart.path(), PLUGIN, &text).as_deref(), Some("g:logic:1"), "a build that isn't included");
        let app = "fun f() = releases.findVersion(\"spring|-core\")";
        assert_eq!(found(dir.path(), "app/src/main/kotlin/App.kt", app), None, "no build logic");
    }

    #[test]
    fn a_lookup_sees_only_the_catalog_it_names_and_completes_its_aliases() {
        let settings = "includeBuild(\"build-logic\")\nversionCatalogs { create(\"tools\") { from(files(\"gradle/tools.toml\")) } }";
        let dir = project(&[
            ("settings.gradle.kts", settings),
            (
                "gradle/tools.toml",
                "[versions]\njvm = \"21\"\n[libraries]\nspring-core = \"g:tools:1\"\nlint = \"g:lint:1\"\n",
            ),
        ]);
        let kotlin =
            |body: &str| format!("import org.gradle.api.Project\nval c = versionCatalogs.named(\"libs\")\n{body}\n");
        let named = |alias: &str| found(dir.path(), PLUGIN, &kotlin(&format!("val x = c.findLibrary(\"{alias}\")")));
        assert_eq!(named("spring|-core").as_deref(), Some("g:main:1"));
        assert_eq!(named("li|nt"), None);
        // Which catalog `versionCatalog` is, another file says.
        let unknown = kotlin("val x = versionCatalog.findLibrary(\"li|nt\")");
        assert_eq!(found(dir.path(), PLUGIN, &unknown).as_deref(), Some("g:lint:1"));

        let text = kotlin("val x = tools.findLibrary(\"sp|r\")");
        let (at, text) = (text.find('|').unwrap(), text.replacen('|', "", 1));
        let (range, aliases) = complete(&dir.path().join(PLUGIN), dir.path(), &text, at).unwrap();
        assert_eq!(&text[range], "spr");
        assert_eq!(aliases, [("spring-core".into(), "g:tools:1".into()), ("lint".into(), "g:lint:1".into())]);
        let (_, versions) =
            complete(&dir.path().join("build.gradle"), dir.path(), "tools.findVersion('')", 19).unwrap();
        assert_eq!(versions, [("jvm".into(), "21".into())]);
    }
}
