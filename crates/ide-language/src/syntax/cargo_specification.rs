//! RustRover's Expand / Simplify dependency specification in Cargo.toml: `serde = "1.0"` to
//! `serde = { version = "1.0" }` and back. Read line by line, so it works while the rest of the file is being written.

use super::rewrites::{Intention, rewrite};
use regex::Regex;
use std::sync::LazyLock;

const STRING: &str = r#"(?:"(?:[^"\\]|\\.)*"|'[^']*')"#;
const KEY: &str = r#"(?:[\w-]+|"(?:[^"\\]|\\.)*"|'[^']*')"#;

fn regex(pattern: String) -> Regex {
    Regex::new(&pattern).expect("valid pattern")
}

static STRING_OR_COMMENT: LazyLock<Regex> = LazyLock::new(|| regex(format!("{STRING}|#.*")));
static HEADER: LazyLock<Regex> =
    LazyLock::new(|| regex(format!(r"^\s*\[\[?\s*{KEY}(?:\s*\.\s*{KEY})*\s*\]\]?\s*(?:#|$)")));
/// The tables whose keys are crate names; `[package.metadata.x.dependencies]` belongs to another tool.
static DEPENDENCIES: LazyLock<Regex> = LazyLock::new(|| {
    regex(format!(r"^\s*\[\s*(?:workspace\s*\.\s*|target\s*\.\s*{KEY}\s*\.\s*)?(?:dev-|build-)?dependencies\s*\]"))
});
static VERSION_ONLY: LazyLock<Regex> = LazyLock::new(|| regex(format!(r"^\s*({KEY}\s*=\s*)({STRING})\s*(?:#|$)")));
static VERSION_TABLE: LazyLock<Regex> =
    LazyLock::new(|| regex(format!(r"^\s*({KEY}\s*=\s*)(\{{\s*version\s*=\s*({STRING})\s*\}})\s*(?:#|$)")));

/// Whether the line behind `above` starts an entry of a dependency table, not a line of an inline table or array still
/// open above it.
fn in_dependencies(above: &str) -> bool {
    let mut from = above.len();
    for line in above.lines().rev() {
        let start = line.as_ptr() as usize - above.as_ptr() as usize;
        if HEADER.is_match(line) {
            let between = STRING_OR_COMMENT.replace_all(&above[from..], "");
            let count = |set: [char; 2]| between.matches(set).count();
            return DEPENDENCIES.is_match(line) && count(['[', '{']) == count([']', '}']);
        }
        from = start;
    }
    false
}

/// The rewrite of the dependency at `caret` of a Cargo.toml.
pub fn cargo_specification(text: &str, caret: usize) -> Option<Intention> {
    let start = text.get(..caret)?.rfind('\n').map_or(0, |i| i + 1);
    let line = text[start..].lines().next()?;
    let (found, simplify) = match VERSION_TABLE.captures(line) {
        Some(found) => (found, true),
        None => (VERSION_ONLY.captures(line)?, false),
    };
    let (key, value) = (found.get(1)?, found.get(2)?);
    if caret < start + key.start() || caret > start + value.end() || !in_dependencies(&text[..start]) {
        return None;
    }
    let (title, new) = if simplify {
        ("Simplify dependency specification", found[3].to_owned())
    } else {
        ("Expand dependency specification", format!("{{ version = {} }}", value.as_str()))
    };
    let from = start + value.start();
    let to = start + value.end();
    Some(rewrite(title, vec![(from..to, new)], to))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPAND: &str = "Expand dependency specification";
    const SIMPLIFY: &str = "Simplify dependency specification";

    fn at(marked: &str) -> Option<Intention> {
        cargo_specification(&marked.replacen('|', "", 1), marked.find('|').unwrap())
    }

    fn check(title: &str, cases: &[(&str, &str)]) {
        for (before, after) in cases {
            let marked = format!("[dependencies]\n{before}\nbar = \"2\"\n");
            let found = at(&marked).unwrap_or_else(|| panic!("{before}"));
            assert_eq!(found.title, title);
            let mut text = marked.replacen('|', "", 1);
            let [(range, new)] = found.edits.as_slice() else { panic!("one edit") };
            text.replace_range(range.clone(), new);
            text.insert(found.select.end, '|');
            assert_eq!(text, format!("[dependencies]\n{after}\nbar = \"2\"\n"));
        }
    }

    #[test]
    fn a_version_becomes_a_table_and_back() {
        check(
            EXPAND,
            &[
                ("|foo = \"0.1.0\"", "foo = { version = \"0.1.0\" }|"),
                ("foo = \"0.1.0\"|", "foo = { version = \"0.1.0\" }|"),
                ("  foo   = \"1|\" # why", "  foo   = { version = \"1\" }| # why"),
                ("\"foo\" = '=1.|0'", "\"foo\" = { version = '=1.0' }|"),
            ],
        );
        check(
            SIMPLIFY,
            &[
                ("|foo = { version = \"0.1.0\" }", "foo = \"0.1.0\"|"),
                ("foo = { vers|ion = \"0.1.0\" }", "foo = \"0.1.0\"|"),
                ("foo={version='1'|} # why", "foo='1'| # why"),
            ],
        );
    }

    #[test]
    fn only_in_the_tables_of_dependencies() {
        for header in [
            "[dev-dependencies]",
            "[build-dependencies] # tools",
            "[workspace.dependencies]",
            "[target.'cfg(unix)'.dependencies]",
            "[ target . \"cfg(target_os = \\\"linux\\\")\" . dev-dependencies ]",
            "[target.x86_64-pc-windows-msvc.build-dependencies]",
        ] {
            let marked = format!("[package]\nname = \"x\"\n\n{header}\na = \"1\"\n\n# b\nfoo| = \"1\"");
            assert_eq!(at(&marked).map(|i| i.title).as_deref(), Some(EXPAND), "{header}");
        }
        for marked in [
            "[package]\nversion = \"1|\"",
            "[dependencies]\na = \"1\"\n[features]\nfoo = \"1|\"",
            "[dependencies]\na = \"1\"\n[[bin]]\nname = \"x|\"",
            "[dependencies.foo]\nversion = \"1|\"",
            "[package.metadata.deb.dependencies]\nfoo = \"1|\"",
            "foo = \"1|\"",
            "[dependencies]\nfoo = {\n  features = [\"a\"],\n  version = \"1|\"\n}",
            "[dependencies]\nfoo.version = \"1|\"",
            "[dependencies]\nfoo = tr|ue",
            "[dependencies]\nfoo = \"1|",
            "[dependencies]\nfoo = \"\"\"1|\"\"\"",
            "[dependencies]\nfoo = \"1\" # wh|y",
            "[dependencies]\n# foo = \"1|\"",
            "[dependencies]\n | foo = \"1\"",
            "[dependencies]\nfoo = { version = \"1|\", features = [] }",
            "[dependencies]\nfoo = { path = \"|x\" }",
            "[dependencies]\nfoo = { workspace = tr|ue }",
            "[foo]\nbar = { version = \"1|\" }",
        ] {
            assert_eq!(at(marked), None, "{marked}");
        }
        let above = "a = {\n  version = \"1\",\n  features = [\"b\"]\n}\nc = { path = \"[{\" } # {";
        assert!(at(&format!("[dependencies]\n{above}\nfoo| = \"1\"")).is_some());
    }
}
