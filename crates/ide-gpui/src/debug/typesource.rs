//! Jump to Type Source: the declaration of a debugger value's type, found among the workspace symbols.
use super::*;
use ide_core::RequestId;
use ide_lsp::types::WorkspaceSymbol;
use regex::Regex;
use std::sync::LazyLock;

/// A type's own name and the package or module before it.
#[derive(Debug, PartialEq, Eq, Clone)]
pub(super) struct TypeName {
    simple: String,
    qualifier: String,
}

impl TypeName {
    pub(super) fn full(&self) -> String {
        if self.qualifier.is_empty() { self.simple.clone() } else { format!("{}.{}", self.qualifier, self.simple) }
    }
}

/// The type `text` names, as adapters write it: `com.x.Order$Line[]` (`com.x.Order.Line`), `List<String>`, Go's
/// `*example.com/a-b/pkg.Point`, Rust's `&app::Point`, C's `const struct Point *`. `None` for what has no declaration of
/// its own (`[]int`, `map[string]int`, `func()`, `int[]`).
pub(super) fn type_name(text: &str) -> Option<TypeName> {
    static BEFORE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:[*&]|(?:mut|const|volatile|struct|class|enum|union)\s+)+").unwrap());
    static AFTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:\s*(?:[*&]|\bconst\b))+$").unwrap());
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:([\w.:/-]+)(?:\.|::))?([A-Za-z_]\w*)$").unwrap());
    let bare = BEFORE.replace(text.trim(), "");
    let bare = bare.split('<').next().unwrap_or_default();
    let bare = AFTER.replace(bare, "");
    let element = bare.trim_end_matches("[]");
    let array = element.len() < bare.len();
    // A nested class is its own declaration; an anonymous or local one (`Order$1`) opens its outer class.
    let mut nested: Vec<&str> = element.split('$').collect();
    let named = |s: &str| s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
    while nested.len() > 1 && !nested.last().is_some_and(|s| named(s)) {
        nested.pop();
    }
    let joined = nested.join(".");
    let found = NAME.captures(&joined)?;
    let simple = found[2].to_owned();
    if array && simple.starts_with(|c: char| c.is_ascii_lowercase()) {
        return None;
    }
    Some(TypeName { simple, qualifier: found.get(1).map_or_else(String::new, |q| q.as_str().to_owned()) })
}

/// Whether a symbol's container is `package`, or ends with it after a separator (`module: com.x`).
fn in_package(container: Option<&str>, package: &str) -> bool {
    let container = container.unwrap_or_default();
    container == package
        || (!package.is_empty()
            && container
                .strip_suffix(package)
                .and_then(|before| before.chars().last())
                .is_some_and(|c| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '.'))))
}

/// The declaration of `name`: the one in its package, else the only one whose container ends in the package's last
/// part. A package of one part that no container has is dropped (Go's `main.Point`: gopls lists import paths).
fn pick<'a>(symbols: &'a [WorkspaceSymbol], name: &TypeName) -> Option<&'a WorkspaceSymbol> {
    use ide_core::SymbolKind as K;
    let types: Vec<&WorkspaceSymbol> = symbols
        .iter()
        .filter(|s| s.name == name.simple && matches!(s.kind, K::Class | K::Interface | K::Enum | K::Struct))
        .collect();
    fn only<'a>(list: &[&'a WorkspaceSymbol]) -> Option<&'a WorkspaceSymbol> {
        if let [one] = list { Some(one) } else { None }
    }
    let qualifier = name.qualifier.as_str();
    if qualifier.is_empty() {
        return only(&types);
    }
    if let Some(exact) = types.iter().find(|s| in_package(s.container.as_deref(), qualifier)) {
        return Some(exact);
    }
    let last = qualifier.rsplit(['.', ':', '/']).next().unwrap_or(qualifier);
    let near: Vec<_> = types.iter().copied().filter(|s| in_package(s.container.as_deref(), last)).collect();
    only(&near).or_else(|| if last == qualifier && near.is_empty() { only(&types) } else { None })
}

impl Debugger {
    /// The type of the object at `path` of Variables, when it can have a declaration to open.
    pub(super) fn type_source_of(&self, path: &[usize]) -> Option<String> {
        let node = node_in(&self.current()?.scopes, path)?;
        node.type_name.clone().filter(|t| node.reference > 0 && path.len() > 1 && type_name(t).is_some())
    }

    /// Opens the declaration of the type `text`, or says that there is none.
    pub fn jump_to_type_source(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(name) = type_name(&text) else { return };
        let query = name.simple.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::lsp::lsp_workspace_symbols(&host, &w, RequestId::next(), query).await
        });
        cx.spawn(async move |this, cx| {
            let symbols = task.await.unwrap_or_default();
            this.update(cx, |this, cx| match pick(&symbols, &name) {
                Some(found) => {
                    let (path, pos) = (found.location.path.0.clone(), found.location.range.start);
                    this.intel.update(cx, |i, cx| i.open(path, Some(pos), cx));
                }
                None => {
                    let text = crate::locale::message("Could not find the source of {name}.", "name", &text);
                    this.tell(Level::Warning, text, cx)
                }
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn name(text: &str) -> Option<(String, String)> {
        type_name(text).map(|n| (n.simple, n.qualifier))
    }

    #[test]
    fn a_type_name_is_read_as_each_adapter_writes_it() {
        for (text, simple, qualifier) in [
            ("ArrayList", "ArrayList", ""),
            ("com.x.Order$Line[]", "Line", "com.x.Order"),
            ("com.x.Order$1", "Order", "com.x"),
            ("List<String>", "List", ""),
            ("*github.com/a-b/pkg.Point", "Point", "github.com/a-b/pkg"),
            ("&app::Point", "Point", "app"),
            ("const struct Point *", "Point", ""),
        ] {
            assert_eq!(name(text), Some((simple.to_owned(), qualifier.to_owned())), "{text}");
        }
        for text in ["[]int", "map[string]int", "func()", "int[]", ""] {
            assert_eq!(name(text), None, "{text}");
        }
    }

    #[test]
    fn the_declaration_in_the_types_package_is_opened() {
        let symbol = |container: &str| WorkspaceSymbol {
            name: "Point".into(),
            kind: ide_core::SymbolKind::Struct,
            container: Some(container.into()),
            location: ide_core::Location {
                path: PathBuf::from(format!("/{container}")).into(),
                uri: None,
                range: ide_core::Range { start: Pos::new(0, 0), end: Pos::new(0, 0) },
            },
        };
        let list = [symbol("com.x"), symbol("com.y")];
        let picked = |list: &[WorkspaceSymbol], text: &str| {
            pick(list, &type_name(text).unwrap()).and_then(|s| s.container.clone())
        };
        assert_eq!(picked(&list, "com.y.Point").as_deref(), Some("com.y"));
        assert_eq!(picked(&list, "Point"), None, "two candidates, no package");
        assert_eq!(picked(&list[..1], "main.Point").as_deref(), Some("com.x"));
        assert_eq!(picked(&list, "com.z.Point"), None);
    }
}
