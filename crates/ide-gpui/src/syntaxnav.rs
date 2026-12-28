//! Go to Declaration without a language server (IDEA's dumb mode): a local variable from the syntax tree, any other name
//! from the project index, kept to what fits its use and the languages that can see each other. Of several same-named JVM
//! classes the file's imports and package name the one it means.

use crate::jvmimports as jvm;
use ide_core::{DocId, LanguageId, Location, Pos, SymbolKind};
use ide_host::Host;
use ide_index::SymbolMatch;
use ide_syntax::{Locals, NodeAt, NotLocalReason};
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

/// Shown with an answer that did not come from the language server.
pub const NOTE: &str = "Based on syntax (language server not ready)";
/// The same where a C or C++ server runs and does not know the name, as without a compilation database.
pub const INDEX_NOTE: &str = "Based on syntax and the project index";

const SYMBOLS: usize = 500;
/// At most this many same-named candidates are read for their package.
const PACKAGE_READS: usize = 20;

/// How the syntax tree uses a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Type,
    Call,
    New,
    Other,
}

fn role(at: Option<&NodeAt>) -> Role {
    static TYPE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(^|_)type_identifier$|^user_type$|^scoped_type_identifier$").unwrap());
    static TYPE_PARENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new("^(generic_type|user_type|nullable_type|type_annotation|type_arguments|scoped_type_identifier|qualified_type|array_type)$").unwrap()
    });
    static CALL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(^|_)(call|invocation)(_expression)?$|^call$").unwrap());
    let Some(at) = at else { return Role::Other };
    let parent = at.ancestors.first().map_or("", |p| p.kind.as_str());
    let field = at.node.field.as_deref();
    if matches!(
        parent,
        "new_expression" | "object_creation_expression" | "instance_creation_expression" | "constructor_invocation"
    ) {
        return Role::New;
    }
    if TYPE.is_match(&at.node.kind) || field == Some("type") || TYPE_PARENT.is_match(parent) {
        return Role::Type;
    }
    match CALL.is_match(parent) && matches!(field, None | Some("function" | "name")) {
        true => Role::Call,
        false => Role::Other,
    }
}

fn fits(kind: SymbolKind, role: Role) -> bool {
    use SymbolKind as K;
    let ty = matches!(kind, K::Class | K::Interface | K::Struct | K::Enum | K::Trait | K::TypeAlias | K::TypeParameter);
    match role {
        _ if matches!(kind, K::File | K::Package | K::Module | K::Namespace | K::Unknown) => false,
        Role::Type | Role::New => ty || kind == K::Constructor,
        Role::Call => ty || matches!(kind, K::Function | K::Method | K::Constructor | K::Macro),
        Role::Other => true,
    }
}

fn extension(path: &Path) -> &str {
    path.extension().and_then(|e| e.to_str()).unwrap_or("")
}

/// Whether code in `from` can refer to a declaration in `target`: files of one family of languages.
fn compatible(from: &Path, target: &Path) -> bool {
    const FAMILIES: &[&[&str]] = &[
        &["java", "kt", "kts", "scala", "groovy"],
        &["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "vue", "svelte"],
        &["c", "h", "cc", "cpp", "cxx", "hpp", "hh", "hxx", "m", "mm"],
        &["py", "pyi"],
        &["rb", "rake"],
        &["ex", "exs"],
        &["hs", "lhs"],
    ];
    let (a, b) = (extension(from), extension(target));
    a.is_empty() || a == b || FAMILIES.iter().any(|f| f.contains(&a) && f.contains(&b))
}

/// The declarations of `name` in the project index that `path` may mean: its own first, then files like it.
async fn indexed(host: &Host, window: &str, path: &Path, name: &str, role: Role) -> Vec<SymbolMatch> {
    let Ok(project) = host.project(window) else { return Vec::new() };
    let wanted = name.to_owned();
    let look = tokio::task::spawn_blocking(move || project.index.symbols_named(&wanted, None, SYMBOLS));
    let mut found = look.await.unwrap_or_default();
    found.retain(|s| s.name == name && fits(s.kind, role) && compatible(path, &s.path));
    let rank = |s: &SymbolMatch| match s.path.as_ref() == path {
        true => 0,
        false if extension(&s.path) == extension(path) => 1,
        false => 2,
    };
    found.sort_by(|a, b| {
        let place = |s: &SymbolMatch| (s.range.start.line, s.range.start.col);
        rank(a).cmp(&rank(b)).then_with(|| a.path.cmp(&b.path)).then_with(|| place(a).cmp(&place(b)))
    });
    found
}

/// The fully qualified names of JVM classes, from the package their files declare.
async fn qualified(host: &Host, window: &str, symbols: &[SymbolMatch]) -> Vec<Option<String>> {
    let mut packages: std::collections::HashMap<&Path, Option<String>> = Default::default();
    for path in symbols.iter().map(|s| s.path.as_ref()) {
        if !packages.contains_key(path) {
            let text = ide_host::ops::fs::fs_read_text(host, window, path.to_path_buf()).await.ok();
            packages.insert(path, text.map(|t| jvm::package_of(&t).to_owned()));
        }
    }
    let name = |s: &SymbolMatch| {
        let package = packages.get::<Path>(s.path.as_ref())?.as_deref()?;
        let parts = [package, s.container.as_deref().unwrap_or(""), &s.name];
        Some(parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("."))
    };
    symbols.iter().map(name).collect()
}

/// A JVM source file as its names are read.
struct Source<'a> {
    host: &'a Host,
    window: &'a str,
    path: &'a Path,
    text: &'a str,
}

impl Source<'_> {
    /// The index symbols called one of `declared` that `name` means by the file's imports and package.
    async fn imported(&self, name: &str, declared: &[String], role: Role, imported: &[String]) -> Vec<SymbolMatch> {
        let mut found = Vec::new();
        for own in declared {
            found.extend(indexed(self.host, self.window, self.path, own, role).await);
        }
        found.retain(|s| s.kind != SymbolKind::Constructor);
        if found.is_empty() || found.len() > PACKAGE_READS {
            return Vec::new();
        }
        let names = qualified(self.host, self.window, &found).await;
        jvm::matching(self.text, name, &names, imported).into_iter().map(|i| found[i].clone()).collect()
    }

    /// What `name`, used as `role`, refers to: of several same-named classes the one the file's imports or package mean;
    /// for a name an import introduces (`import a.B as C`), `a.B`. `within` is the place of a name in an import.
    async fn declarations(&self, name: &str, role: Role, within: Option<usize>, member: bool) -> Vec<SymbolMatch> {
        let imported = jvm::imported_names(self.text, name, within);
        let declared = jvm::declared_names(&imported, name);
        let mut found = indexed(self.host, self.window, self.path, name, role).await;
        // `obj.name` is a member of that name first of all.
        if declared.iter().any(|n| n != name) && (within.is_some() || !member || found.is_empty()) {
            let renamed = self.imported(name, &declared, role, &imported).await;
            // The file's own `name` may hide the imported one.
            if !renamed.is_empty() {
                found.retain(|s| within.is_none() && s.path.as_ref() == self.path);
                found.extend(renamed);
                return found;
            }
        }
        if found.len() < 2 || found.len() > PACKAGE_READS {
            return found;
        }
        let names = qualified(self.host, self.window, &found).await;
        let meant = jvm::matching(self.text, name, &names, &imported);
        if meant.is_empty() { found } else { meant.into_iter().map(|i| found[i].clone()).collect() }
    }
}

fn location(symbol: SymbolMatch) -> Location {
    Location { path: symbol.path, range: symbol.range, uri: None }
}

/// The class `name` means in a JVM source file by its imports and package, for a server that does not read the other JVM
/// languages' sources.
pub async fn imported_class(host: &Host, window: &str, path: &Path, text: &str, offset: usize) -> Vec<Location> {
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    let from =
        text[..offset].rfind(|c| !word(c)).map_or(0, |at| at + text[at..].chars().next().map_or(1, char::len_utf8));
    let to = text[offset..].find(|c| !word(c)).map_or(text.len(), |at| offset + at);
    let name = &text[from..to];
    if name.is_empty() {
        return Vec::new();
    }
    let imported = jvm::imported_names(text, name, None);
    let source = Source { host, window, path, text };
    let found = source.imported(name, &jvm::declared_names(&imported, name), Role::Type, &imported).await;
    found.into_iter().map(location).collect()
}

/// What stands at a place, by its syntax.
pub struct Asked<'a> {
    pub doc: DocId,
    pub path: &'a Path,
    pub language: &'a str,
    pub text: &'a str,
    pub offset: usize,
    pub pos: Pos,
}

/// The declarations of the name asked about; without `members` not of `obj.name`, which only a server can tell.
pub async fn declarations(host: &Host, window: &str, asked: Asked<'_>, members: bool) -> Vec<Location> {
    use ide_host::ops::syntax as ops;
    let Asked { doc, path, language, text, offset, pos } = asked;
    if !ops::syntax_support(host, window, LanguageId::new(language)).is_ok_and(|s| s.tree) {
        return Vec::new();
    }
    let locals = ops::syntax_locals(host, window, doc, pos, None).await.ok();
    if let Some(Locals::Local { symbol }) = &locals {
        let mut ranges = vec![symbol.definition];
        if !symbol.certain {
            ranges.extend(symbol.conflicts.iter().copied());
        }
        ranges.sort_by_key(|r| (r.start.line, r.start.col));
        ranges.dedup();
        return ranges.into_iter().map(|range| Location { path: path.into(), range, uri: None }).collect();
    }
    let member = matches!(&locals, Some(Locals::NotLocal { reason: NotLocalReason::Member, .. }));
    let at = ops::syntax_node_at(host, window, doc, ide_core::Range::new(pos, pos), None).await.ok().flatten();
    if !members && (member || at.as_ref().is_some_and(|at| at.node.kind == "field_identifier")) {
        return Vec::new();
    }
    let name = match locals {
        Some(Locals::NotLocal { name, .. }) => name,
        // A name in a macro's replacement has no node of its own.
        Some(Locals::NoIdentifier) if at.as_ref().is_none_or(|at| at.node.kind != "preproc_arg") => return Vec::new(),
        _ => match named(text, offset, at.as_ref()) {
            Some(name) => name,
            None => return Vec::new(),
        },
    };
    // A member (`obj.name`) can be any member of that name; only a plain name has a syntactic role.
    let role = if member { Role::Other } else { role(at.as_ref()) };
    let found = if jvm::is_jvm(language) {
        let import = |n: &ide_syntax::SyntaxNode| matches!(n.kind.as_str(), "import" | "import_declaration");
        let within = at.as_ref().is_some_and(|at| at.ancestors.iter().any(import)).then_some(offset);
        Source { host, window, path, text }.declarations(&name, role, within, member).await
    } else {
        indexed(host, window, path, &name, role).await
    };
    found.into_iter().map(location).collect()
}

/// The identifier at `offset`, when the syntax tree has a name or a macro's replacement there.
fn named(text: &str, offset: usize, at: Option<&NodeAt>) -> Option<String> {
    let kind = at?.node.kind.as_str();
    if !(kind.contains("identifier") || matches!(kind, "preproc_arg" | "name" | "constant" | "word")) {
        return None;
    }
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    let before = text[..offset].chars().rev().take_while(|c| word(*c)).map(char::len_utf8).sum::<usize>();
    let after = text[offset..].chars().take_while(|c| word(*c)).map(char::len_utf8).sum::<usize>();
    let name = &text[offset - before..offset + after];
    name.starts_with(|c: char| word(c) && !c.is_numeric()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn node(kind: &str, field: Option<&str>) -> ide_syntax::SyntaxNode {
        serde_json::from_value(serde_json::json!({
            "kind": kind, "field": field, "named": true, "error": false, "missing": false, "hasError": false,
            "range": { "start": { "line": 0, "col": 0 }, "end": { "line": 0, "col": 3 } },
        }))
        .unwrap()
    }

    #[test]
    fn the_role_of_a_name_comes_from_the_tree() {
        for (kind, field, parent, expected) in [
            ("type_identifier", None, "", Role::Type),
            ("identifier", Some("function"), "call_expression", Role::Call),
            ("identifier", Some("name"), "method_invocation", Role::Call),
            ("identifier", Some("constructor"), "new_expression", Role::New),
            ("identifier", None, "binary_expression", Role::Other),
        ] {
            let at = NodeAt { node: node(kind, field), ancestors: vec![node(parent, None)] };
            assert_eq!(role(Some(&at)), expected, "{kind} in {parent}");
        }
        assert_eq!(role(None), Role::Other);
        for (kind, expected) in [
            (SymbolKind::Class, [true, true, true]),
            (SymbolKind::Function, [false, true, true]),
            (SymbolKind::Field, [false, false, true]),
            (SymbolKind::File, [false, false, false]),
        ] {
            assert_eq!([Role::Type, Role::Call, Role::Other].map(|r| fits(kind, r)), expected, "{kind:?}");
        }
    }

    #[test]
    fn only_languages_of_one_family_see_each_other() {
        for (a, b, expected) in [
            ("/a/Main.kt", "/b/Util.java", true),
            ("/a/app.tsx", "/b/util.js", true),
            ("/a/pets.rb", "/b/util.lua", false),
            ("/a/x.lua", "/b/y.lua", true),
            ("/a/Makefile", "/b/y.lua", true),
        ] {
            assert_eq!(compatible(Path::new(a), Path::new(b)), expected, "{a} {b}");
        }
    }
}
