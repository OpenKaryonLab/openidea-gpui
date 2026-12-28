//! The links of Go documentation, followed inside Quick Documentation: `https://pkg.go.dev/<import path>#<Name>` (or
//! `#<Type>.<Method>`) and the type names of a signature, `pkg.Name` by the import the qualifier names, `Name` in the
//! documented symbol's package, predeclared names (`string`, `error`) in `builtin`. gopls' `workspace/symbol` answers,
//! and only a unique exact match counts: nothing is guessed from the name alone.

use ide_core::{IdeResult, Pos, RequestId};
use ide_host::{Host, ops};
use ide_lsp::types::{GotoKind, Markup, WorkspaceSymbol};
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

pub type Place = (PathBuf, Pos);

/// `https://pkg.go.dev/<import path>[@version]#<Name>` or `#<Type>.<Method>`: the import path and the name.
pub fn pkg_go_dev(href: &str) -> Option<(String, String)> {
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)?$").unwrap());
    static VERSION: LazyLock<Regex> = LazyLock::new(|| Regex::new("@[^/]*").unwrap());
    let url = url::Url::parse(href).ok().filter(|u| u.host_str() == Some("pkg.go.dev"))?;
    let name = crate::detekt::percent_decode(url.fragment()?);
    let path = crate::detekt::percent_decode(url.path().strip_prefix('/')?);
    let path = VERSION.replace(&path, "").into_owned();
    (!path.is_empty() && NAME.is_match(&name)).then_some((path, name))
}

/// The package name an import path usually declares (`…/yaml.v3` → `yaml`, `…/go-redis/v9` → `redis`). A heuristic, used
/// only to query and for packages no file at hand imports.
fn package_name(import_path: &str) -> String {
    static MAJOR: LazyLock<Regex> = LazyLock::new(|| Regex::new("^v[0-9]+$").unwrap());
    static TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.v[0-9]+$").unwrap());
    let mut parts = import_path.rsplit('/');
    let last = parts.next().unwrap_or_default();
    let last = parts.next().filter(|_| MAJOR.is_match(last)).unwrap_or(last);
    let name = TAIL.replace(last, "");
    let name = name.strip_prefix("go-").or_else(|| name.strip_suffix("-go")).unwrap_or(&name);
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
}

/// Import name → import path of a Go file's imports (aliases, groups; `_` and `.` imports skipped).
fn imports(text: &str) -> BTreeMap<String, String> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"//.*|/\*(?s:.*?)(?:\*/|\z)|"([^"\n]*)"|`([^`\n]*)`|[\p{L}_][\p{L}\p{N}_]*|\n|\S"#).unwrap()
    });
    let mut out = BTreeMap::new();
    let (mut importing, mut group) = (false, false);
    let mut alias: Option<&str> = None;
    for found in TOKEN.captures_iter(text) {
        let token = &found[0];
        if token.starts_with("//") || token.starts_with("/*") {
            continue;
        }
        if let Some(path) = found.get(1).or_else(|| found.get(2)).map(|m| m.as_str()) {
            if importing && !matches!(alias, Some("_" | ".")) {
                out.insert(alias.map_or_else(|| package_name(path), str::to_owned), path.to_owned());
            }
            importing &= group;
        } else {
            match token {
                // Imports come before these.
                "const" | "func" | "type" | "var" => break,
                "import" => (importing, group) = (true, false),
                "(" if importing => group = true,
                ")" => (importing, group) = (false, false),
                "\n" | ";" => {}
                _ => {
                    alias = found.get(0).map(|m| m.as_str());
                    continue;
                }
            }
        }
        alias = None;
    }
    out
}

/// A type name in a signature, with the `pkg.` before it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub qualifier: Option<String>,
    pub name: String,
}

/// The type names of a signature that may lead somewhere: not the one a declaration gives.
pub fn type_names(signature: &str) -> Vec<(Range<usize>, Name)> {
    // gopls writes the package before a function's name, which is no Go: `func fmt.Println(a ...any)`.
    static QUALIFIED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^func ([A-Za-z_]\w*\.)\w+[\[(]").unwrap());
    let mut code = signature.to_owned();
    if let Some(package) = QUALIFIED.captures(signature).and_then(|m| m.get(1)) {
        code.replace_range(package.range(), &" ".repeat(package.len()));
    }
    fn visit(node: tree_sitter::Node, code: &str, out: &mut Vec<(Range<usize>, Name)>) {
        let parent = node.parent();
        let declared = parent.is_some_and(|p| {
            matches!(p.kind(), "type_spec" | "type_alias") && p.child_by_field_name("name") == Some(node)
        });
        if node.kind() == "type_identifier" && !declared {
            let package = parent.filter(|p| p.kind() == "qualified_type");
            let package = package.and_then(|p| p.child_by_field_name("package"));
            let qualifier = package.map(|p| code[p.byte_range()].to_owned());
            out.push((node.byte_range(), Name { qualifier, name: code[node.byte_range()].to_owned() }));
        }
        for child in node.children(&mut node.walk()) {
            visit(child, code, out);
        }
    }
    let names = crate::smartkeys::parsed("go", &code, |root| {
        let mut out = Vec::new();
        visit(root, &code, &mut out);
        Some(out)
    });
    names.unwrap_or_default()
}

const PREDECLARED: &[&str] = &[
    "any",
    "bool",
    "byte",
    "comparable",
    "complex64",
    "complex128",
    "error",
    "float32",
    "float64",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "rune",
    "string",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
];

/// The one place `hits` name (the same place listed twice counts once).
fn unique<'a>(hits: impl IntoIterator<Item = &'a WorkspaceSymbol>) -> Option<Place> {
    let place = |s: &WorkspaceSymbol| (s.location.path.to_path_buf(), s.location.range.start);
    let places: Vec<Place> = hits.into_iter().map(place).collect();
    let first = places.first()?;
    places.iter().all(|p| p == first).then(|| first.clone())
}

/// Whether `s` is `name` itself, as found by a query qualified with `package` or not.
fn named(s: &WorkspaceSymbol, package: &str, name: &str) -> bool {
    s.name == name || s.name.strip_prefix(package).and_then(|rest| rest.strip_prefix('.')) == Some(name)
}

async fn symbols(host: &Host, window: &str, query: String) -> Vec<WorkspaceSymbol> {
    ops::lsp::lsp_workspace_symbols(host, window, RequestId::next(), query).await.unwrap_or_default()
}

/// `name` (`Name` or `Type.Method`) declared in the package at `import_path`.
pub async fn find(host: &Host, window: &str, import_path: &str, name: &str) -> Option<Place> {
    let package = package_name(import_path);
    for query in [format!("{package}.{name}"), name.to_owned()] {
        let found = symbols(host, window, query).await;
        let of_package = |s: &&WorkspaceSymbol| s.container.as_deref() == Some(import_path) && named(s, &package, name);
        let hits: Vec<_> = found.iter().filter(of_package).collect();
        if !hits.is_empty() {
            return unique(hits);
        }
    }
    None
}

/// Where `name` is declared in `text`, the source of the `builtin` package.
fn declared(text: &str, name: &str) -> Option<Pos> {
    let declaration = Regex::new(&format!(r"^(?:(?:type|func|var|const)\s+|\t)({name})\b")).ok()?;
    text.lines().enumerate().find_map(|(row, line)| {
        let col = declaration.captures(line)?.get(1)?.start();
        Some(Pos::new(row as u32, col as u32))
    })
}

/// A predeclared name's declaration in `$GOROOT/src/builtin/builtin.go`.
async fn builtin(host: &Host, window: &str, name: &str) -> Option<Place> {
    let groups = ops::sdk::sdk_groups(host, window, RequestId::next()).await.ok()?;
    let root = groups.iter().find(|g| g.kind == "go")?.roots.first()?;
    let path = AsRef::<Path>::as_ref(&root.path).join("builtin/builtin.go");
    let text = tokio::fs::read_to_string(&path).await.ok()?;
    Some((path, declared(&text, name)?))
}

/// Runs `f` on the document of `path`, open for as long as it takes.
async fn with_document<T>(
    host: &Host,
    window: &str,
    path: &Path,
    f: impl AsyncFnOnce(ide_core::DocId, &str) -> Option<T>,
) -> Option<T> {
    let info = ops::doc::doc_open(host, window, path.to_path_buf()).await.ok()?;
    let out = f(info.id, &info.text).await;
    ops::doc::doc_close(host, window, info.id).await.ok();
    out
}

/// Where the type `name` of a signature is declared: the signature documents what stands at `at`.
pub async fn resolve(host: &Host, window: &str, name: &Name, at: &Place) -> Option<Place> {
    let Name { qualifier, name } = name;
    if qualifier.is_none() && PREDECLARED.contains(&name.as_str()) {
        return builtin(host, window, name).await;
    }
    let (own, declaring) = with_document(host, window, &at.0, async |doc, text| {
        let definition = ops::lsp::lsp_goto(host, window, doc, at.1, GotoKind::Definition).await;
        let declaring = definition.ok().and_then(|found| Some(found.first()?.path.to_path_buf()));
        Some((imports(text), declaring))
    })
    .await?;
    let Some(package) = qualifier else {
        let dir = declaring.as_deref().unwrap_or(&at.0).parent()?;
        let found = symbols(host, window, name.clone()).await;
        let beside = |s: &&WorkspaceSymbol| s.name == *name && s.location.path.parent() == Some(dir);
        return unique(found.iter().filter(beside));
    };
    // A function's signature is qualified by the imports of the file asked about; a type's declaration is its source
    // text, qualified by the declaring file's imports.
    let mut paths: BTreeSet<String> = own.get(package).cloned().into_iter().collect();
    if let Some(declaring) = declaring.filter(|d| *d != at.0) {
        let text = with_document(host, window, &declaring, async |_, text| Some(text.to_owned())).await;
        paths.extend(imports(&text.unwrap_or_default()).remove(package));
    }
    match paths.len() {
        0 => {}
        1 => return find(host, window, paths.first()?, name).await,
        _ => return None,
    }
    // A package neither file imports: gopls names it by its package name.
    let found = symbols(host, window, format!("{package}.{name}")).await;
    let of_package = |s: &&WorkspaceSymbol| {
        s.container.as_deref().is_some_and(|c| package_name(c) == *package) && named(s, package, name)
    };
    unique(found.iter().filter(of_package))
}

/// The documentation of what is declared at `place`: its text and kind, as the server's hover gives it.
pub async fn documentation(host: &Host, window: &str, place: &Place) -> IdeResult<Option<Markup>> {
    let answer = with_document(host, window, &place.0, async |doc, _| {
        ops::lsp::lsp_hover(host, window, RequestId::next(), doc, place.1).await.ok().flatten()
    });
    Ok(answer.await.map(|h| h.contents).filter(|m| !m.value.trim().is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn pkg_go_dev_links_name_a_package_and_a_symbol() {
        let link = |href: &str| pkg_go_dev(href);
        let some = |path: &str, name: &str| Some((path.to_owned(), name.to_owned()));
        assert_eq!(link("https://pkg.go.dev/fmt#Println"), some("fmt", "Println"));
        assert_eq!(link("https://pkg.go.dev/log#Logger.Printf"), some("log", "Logger.Printf"));
        assert_eq!(
            link("https://pkg.go.dev/golang.org/x/text@v0.14.0/language#Tag"),
            some("golang.org/x/text/language", "Tag")
        );
        for other in [
            "https://pkg.go.dev/fmt",
            "https://pkg.go.dev/fmt#hdr-Printing",
            "https://go.dev/doc#Println",
            "file:///go/src/fmt/print.go#L1",
        ] {
            assert_eq!(link(other), None, "{other}");
        }
    }

    fn read(text: &str) -> Vec<(String, String)> {
        imports(text).into_iter().collect()
    }

    fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
        expected.iter().map(|(name, path)| (name.to_string(), path.to_string())).collect()
    }

    #[test]
    fn the_whole_import_list_is_read_past_brackets_in_comments() {
        let text = "// Package x renders (some) pages.\npackage x\n\nimport (\n\t\"fmt\" // for (x)\n\t/* \"a/b\" :) */\n\t// \
                    \"c/d\" )\n\tht \"html/template\" /* not text/template */\n\traw `example.com/raw`\n\t. \"math\"; _ \
                    \"embed\"; \"os\"\n)\nimport /* one */ \"text/template\"";
        let want = pairs(&[
            ("fmt", "fmt"),
            ("ht", "html/template"),
            ("os", "os"),
            ("raw", "example.com/raw"),
            ("template", "text/template"),
        ]);
        assert_eq!(read(text), want);
        assert_eq!(read(&text.replace('\n', "\r\n")), want);
        for start in ["const src = `", "var src = `", "func f() { g(`", "type t struct{} // `", "/*"] {
            let text = format!("package x\n\nimport \"text/template\"\n\n{start}\nimport \"html/template\"\n");
            assert_eq!(read(&text), pairs(&[("template", "text/template")]), "{start}");
        }
        for typed in [
            "import (\n\t\"fmt\n\t\"os\"\n)",
            "import (\n\t`fmt\n\t\"os\"\n)\n\ntype t struct {\n\tA int `json:\"a\"`\n}",
            "import (\n\t_\n\t\"os\"\n)",
            "import \"os\"\n\nfun main() { os.Open(\"conf/os\") }",
            "import (\n\t\"os\"\n\nfunc main() { os.Open(\"conf/os\") }",
        ] {
            assert_eq!(read(&format!("package x\n\n{typed}\n")), pairs(&[("os", "os")]), "{typed}");
        }
        assert_eq!(read("package x\n\nvar a = \"b/c\"\n"), []);
    }

    #[test]
    fn the_package_an_import_path_declares() {
        for (path, name) in [
            ("gopkg.in/yaml.v3", "yaml"),
            ("github.com/google/go-cmp/cmp", "cmp"),
            ("x/go-redis/v9", "redis"),
            ("a/b-go", "b"),
        ] {
            assert_eq!(package_name(path), name);
        }
    }

    #[test]
    fn the_types_of_a_signature_are_names_to_follow() {
        let names = |code: &str| -> Vec<String> {
            let all = type_names(code);
            assert!(all.iter().all(|(range, n)| code[range.clone()] == n.name));
            all.into_iter().map(|(_, n)| n.qualifier.map_or(n.name.clone(), |q| format!("{q}.{}", n.name))).collect()
        };
        assert_eq!(
            names("func fmt.Fprintln(w io.Writer, a ...any) (n int, err error)"),
            ["io.Writer", "any", "int", "error"]
        );
        assert_eq!(names("func (l *log.Logger) Printf(format string, v ...any)"), ["log.Logger", "string", "any"]);
        assert_eq!(names("type Note struct {\n\tAt time.Time\n\tOf *Note\n}"), ["time.Time", "Note"]);
    }

    #[test]
    fn predeclared_names_are_found_in_the_builtin_package() {
        let text =
            "package builtin\n\n// bool is\ntype bool bool\n\nconst (\n\ttrue = 0 == 0\n)\n\ntype error interface {\n";
        assert_eq!(declared(text, "bool"), Some(Pos::new(3, 5)));
        assert_eq!(declared(text, "error"), Some(Pos::new(9, 5)));
        assert_eq!(declared(text, "err"), None);
    }

    #[test]
    fn only_a_unique_place_counts() {
        let symbol = |path: &str, line| WorkspaceSymbol {
            name: "store.Note".into(),
            kind: ide_core::SymbolKind::Struct,
            container: None,
            location: ide_core::Location {
                path: PathBuf::from(path).into(),
                range: ide_core::Range::new(Pos::new(line, 5), Pos::new(line, 9)),
                uri: None,
            },
        };
        let (a, b) = (symbol("/p/a.go", 1), symbol("/p/b.go", 1));
        assert_eq!(unique([&a, &a]), Some((PathBuf::from("/p/a.go"), Pos::new(1, 5))));
        assert_eq!(unique([&a, &b]), None);
        assert!(named(&a, "store", "Note") && !named(&a, "other", "Note") && !named(&a, "store", "Not"));
    }
}
