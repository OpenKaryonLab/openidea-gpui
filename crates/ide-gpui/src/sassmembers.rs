//! Sass functions, mixins and variables of other files (`@use`, `@forward`, `@import`, and the `additionalData` a
//! bundler puts before every stylesheet): Go to Declaration and completion. The language server knows those of the open
//! stylesheet only.

use ide_host::ops::nav::SassMember;
use ide_workspace::sass_members::SassMemberKind as Kind;
use regex::{Captures, Regex};
use std::ops::Range;
use std::sync::LazyLock;

/// A member as the text names it.
#[derive(Clone, Debug, PartialEq)]
pub struct Reference {
    pub kind: Kind,
    pub namespace: Option<String>,
    /// Without the `$` of a variable.
    pub name: String,
    /// The bytes of the name, `$` included.
    pub range: Range<usize>,
}

/// What may go on at the caret.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefix {
    pub kinds: &'static [Kind],
    pub namespace: Option<String>,
    /// The byte where the name starts.
    pub from: usize,
}

macro_rules! regex {
    ($name:ident, $pattern:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
    };
}

regex!(WORD, r"[\w$@#.-]+");
regex!(COMMENT, r"(?:^|[^:])//");
regex!(MAP_KEY, r"(?:^|[:(,])\s*\([^()]*$");
regex!(INCLUDE, r"@include\s+$|^\s*\+$");
regex!(DECLARING, r"@(?:function|mixin)\s+$|^=$");
// A value: after `prop:`, in parentheses, or in a Sass rule that takes an expression.
regex!(VALUE, r"[:(,]|@(?:return|if|else if|while|each|for|debug|warn|error)\b");
regex!(NO_VALUE, r"@(?:use|forward|import|function|mixin)\b");
// Text that declares nothing: comments, strings, addresses and interpolations.
regex!(
    INERT,
    r#"(?m)(?s:/\*.*?\*/)|//.*|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|#\{[^{}]*\}|(^|[^\w-])url\((?:#\{[^{}]*\}|[^"'(){}])*\)"#
);
// Innermost parentheses, with what makes them a list of parameters.
regex!(PARENS, r"(?m)((?:@(?:function|mixin)\s+|^=)[^\s(){};]+\s*|\busing\s*)?\(([^(){};]*)\)");
regex!(BARE_PARAMETER, r"^(\s*\$[\w-]+)\s*(?:\.{3}\s*)?$");
regex!(EACH, r"@each\s([^{};]*)");
regex!(EACH_IN, r"\sin\s");

/// Sass reads `-` and `_` in a name as the same character.
fn plain(name: &str) -> String {
    name.replace('_', "-")
}

/// The namespace and the name of `utils.$gap`, `calcSize`, or the start of one; a minus may stand before a variable.
fn member(word: &str) -> Option<(Option<&str>, &str)> {
    let named = |s: &str| s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    let unsigned = word.strip_prefix('-').filter(|rest| match rest.split_once('.') {
        Some((namespace, name)) => !namespace.is_empty() && name.starts_with('$'),
        None => rest.starts_with('$'),
    });
    let word = unsigned.unwrap_or(word);
    let (namespace, name) = match word.split_once('.') {
        Some((namespace, name)) => (Some(namespace), name),
        None => (None, word),
    };
    let fits = namespace.is_none_or(|n| named(n) && n.starts_with(|c: char| c.is_alphabetic() || c == '_'));
    (fits && named(name.strip_prefix('$').unwrap_or(name))).then_some((namespace, name))
}

/// The member named at byte `col` of `line`; none on a declaration, a comment and anything else.
pub fn reference_at(line: &str, col: usize) -> Option<Reference> {
    if COMMENT.find(line).is_some_and(|m| col > m.start()) {
        return None;
    }
    let word = WORD.find_iter(line).find(|m| (m.start()..=m.end()).contains(&col))?;
    let (namespace, name) = member(word.as_str())?;
    let (before, after) = (&line[..word.start()], &line[word.end()..]);
    let of = |kind: Kind, name: &str| {
        let range = word.end() - name.len() - usize::from(kind == Kind::Variable)..word.end();
        Some(Reference { kind, namespace: namespace.map(str::to_owned), name: name.to_owned(), range })
    };
    if let Some(variable) = name.strip_prefix('$') {
        // Before a colon: a declaration or the argument a call names (the mixin's parameter), but a map's key is read.
        let named = namespace.is_none() && after.trim_start().starts_with(':') && !MAP_KEY.is_match(before);
        return if named || variable.is_empty() { None } else { of(Kind::Variable, variable) };
    }
    if name.is_empty() {
        None
    } else if INCLUDE.is_match(before) {
        of(Kind::Mixin, name)
    } else if after.starts_with('(') && !DECLARING.is_match(before) {
        of(Kind::Function, name)
    } else {
        None
    }
}

/// `text` with a colon after a variable only where it is declared, parameters without a default included.
fn declarations_only(text: &str) -> String {
    let mut code = INERT.replace_all(text, "$1 ").into_owned();
    loop {
        let next = PARENS.replace_all(&code, |c: &Captures| match c.get(1) {
            Some(head) => {
                let parameters: Vec<_> = c[2].split(',').map(|p| BARE_PARAMETER.replace(p, "$1:")).collect();
                format!("{} {} ", head.as_str(), parameters.join(","))
            }
            None => " ".to_owned(),
        });
        if next == code {
            return code;
        }
        code = next.into_owned();
    }
}

/// Whether `text` declares the member itself, as a parameter or a local variable too: the server's to resolve.
pub fn declares(text: &str, reference: &Reference) -> bool {
    let same =
        format!(r"{}(?:[^\w-]|$)", regex::escape(&plain(&reference.name)).replace(r"\-", "-").replace('-', "[-_]"));
    let code = declarations_only(text);
    let has = |pattern: String, text: &str| Regex::new(&format!("(?m){pattern}")).is_ok_and(|r| r.is_match(text));
    match reference.kind {
        Kind::Function => has(format!(r"@function\s+{same}"), &code),
        Kind::Mixin => has(format!(r"(?:@mixin\s+|^=){same}"), &code),
        Kind::Variable => {
            let name = same.trim_end_matches(r"(?:[^\w-]|$)");
            // The last one is a header without its closing parenthesis yet.
            has(format!(r"\${name}\s*:|@for\s+\${same}|@(?:function|mixin)\s[^(){{}};]*\([^(){{}};]*\${same}"), &code)
                || EACH.captures_iter(&code).any(|c| {
                    let names = EACH_IN.split(c.get(1).unwrap().as_str()).next().unwrap_or_default();
                    has(format!(r"\${same}"), names)
                })
        }
    }
}

/// The kinds of member that can go on at the end of `before`, the line up to the caret.
pub fn prefix_at(before: &str) -> Option<Prefix> {
    if COMMENT.is_match(before) {
        return None;
    }
    let start = WORD.find_iter(before).last().filter(|m| m.end() == before.len()).map_or(before.len(), |m| m.start());
    let (namespace, typed) = member(&before[start..])?;
    let head = &before[..start];
    let prefix =
        |kinds| Some(Prefix { kinds, namespace: namespace.map(str::to_owned), from: before.len() - typed.len() });
    if INCLUDE.is_match(head) && !head.trim_start().starts_with('+') {
        return prefix(&[Kind::Mixin]);
    }
    if !VALUE.is_match(head) || NO_VALUE.is_match(head) {
        return None;
    }
    prefix(if typed.starts_with('$') { &[Kind::Variable] } else { &[Kind::Variable, Kind::Function] })
}

/// The stylesheet around `offset`: the document, or the `<style>` block of a component. None outside SCSS; the server
/// of `.sass` files follows their imports itself.
fn stylesheet<'a>(language: &str, text: &'a str, offset: usize) -> Option<&'a str> {
    if language == "scss" {
        return Some(text);
    }
    if !matches!(language, "vue" | "svelte") {
        return None;
    }
    let from = text[..offset].rfind("<style")?;
    let body = from + text[from..].find('>')? + 1;
    let end = text[from..].find("</style").map_or(text.len(), |i| from + i);
    let sass = text[from..body].contains("scss") || text[from..body].contains("sass");
    (sass && (body..=end).contains(&offset)).then(|| &text[body..end])
}

/// The line of `offset` in `text`: its start, and the line.
fn line_at(text: &str, offset: usize) -> (usize, &str) {
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    (start, &text[start..end])
}

/// The member at byte `offset` of `text` that another file has to declare.
pub fn reference(language: &str, text: &str, offset: usize) -> Option<Reference> {
    let sheet = stylesheet(language, text, offset)?;
    let (start, line) = line_at(text, offset);
    let at = reference_at(line, offset - start)?;
    if at.namespace.is_none() && declares(sheet, &at) {
        return None;
    }
    Some(Reference { range: start + at.range.start..start + at.range.end, ..at })
}

/// What `offset` of `text` can be completed with.
pub fn prefix(language: &str, text: &str, offset: usize) -> Option<Prefix> {
    stylesheet(language, text, offset)?;
    let (start, line) = line_at(text, offset);
    let at = prefix_at(&line[..offset - start])?;
    Some(Prefix { from: start + at.from, ..at })
}

/// The member of `members` that `at` names.
pub fn find<'a>(members: &'a [SassMember], at: &Reference) -> Option<&'a SassMember> {
    let name = plain(&at.name);
    members.iter().find(|m| m.kind == at.kind && m.namespace == at.namespace && plain(&m.name) == name)
}

/// A completion row.
#[derive(Debug, PartialEq)]
pub struct Item {
    pub kind: Kind,
    pub label: String,
    /// The parameters, beside the name.
    pub detail: Option<String>,
    /// A variable's value.
    pub value: String,
    pub snippet: String,
}

pub fn items(members: &[SassMember], at: &Prefix) -> Vec<Item> {
    let fits = |m: &&SassMember| at.kinds.contains(&m.kind) && m.namespace == at.namespace;
    let item = |m: &SassMember| {
        let kind = m.kind;
        if kind == Kind::Variable {
            let (label, snippet) = (format!("${}", m.name), format!("\\${}", m.name));
            return Item { kind, label, detail: None, value: m.detail.clone(), snippet };
        }
        // `@include card;` needs no parentheses.
        let parens = kind == Kind::Function || !m.detail.is_empty();
        let snippet = match (parens, m.detail.is_empty()) {
            (false, _) => m.name.clone(),
            (true, true) => format!("{}()", m.name),
            (true, false) => format!("{}($0)", m.name),
        };
        let detail = parens.then(|| format!("({})", m.detail));
        Item { kind, label: m.name.clone(), detail, value: String::new(), snippet }
    };
    members.iter().filter(fits).map(item).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(text: &str) -> (String, usize) {
        (text.replacen('|', "", 1), text.find('|').unwrap())
    }

    fn named(kind: Kind, name: &str) -> Reference {
        Reference { kind, namespace: None, name: name.into(), range: 0..0 }
    }

    #[test]
    fn members_are_read_where_the_line_uses_them() {
        use Kind::*;
        for (line, kind, namespace, name) in [
            ("width: calc|Size(16);", Function, None, "calcSize"),
            ("width: utils.calcSize|(16);", Function, Some("utils"), "calcSize"),
            ("margin: -$ga|p;", Variable, None, "gap"),
            ("margin: 0 theme.$g|ap;", Variable, Some("theme"), "gap"),
            (".a-#{$ga|p} {", Variable, None, "gap"),
            ("$sizes: ($ga|p: 1px);", Variable, None, "gap"),
            ("$sizes: (1px: 2px, $ga|p: 1px);", Variable, None, "gap"),
            ("@include ca|rd;", Mixin, None, "card"),
            ("@include m.size|(1px);", Mixin, Some("m"), "size"),
        ] {
            let (text, at) = marked(line);
            let found = reference_at(&text, at).unwrap_or_else(|| panic!("{line}"));
            assert_eq!(
                (found.kind, found.namespace.as_deref(), found.name.as_str()),
                (kind, namespace, name),
                "{line}"
            );
            assert_eq!(text[found.range].trim_start_matches('$'), name, "{line}");
        }
        for line in [
            "$ga|p: 4px;",
            "@include size($ga|p: 4px);",
            "@include size(1px, $ga|p: 4px);",
            "@function calc|Size($v) {",
            "@mixin ca|rd {",
            "// $ga|p",
            "col|or: red;",
            ".ca|rd {",
        ] {
            let (text, at) = marked(line);
            assert_eq!(reference_at(&text, at), None, "{line}");
        }
    }

    #[test]
    fn only_a_real_declaration_counts() {
        assert!(declares("@function calc_size($v) {}", &named(Kind::Function, "calc-size")));
        assert!(!declares("@function calc-size-2($v) {}", &named(Kind::Function, "calc-size")));
        assert!(!declares("// @function v() {}", &named(Kind::Function, "v")));
        assert!(!declares("/*\n@mixin v {}\n*/", &named(Kind::Mixin, "v")));
        let v = named(Kind::Variable, "v");
        for text in [
            "$v: 1px;",
            ".a { $v : 1px !default }",
            "@function f($a, $v) {}",
            "@each $v in $list {}",
            "@mixin m($a: f(1, (2 3)), $v) {}",
            "@mixin m(\n  $a: 1px, // (first\n  $v: 2px,\n) {}",
            "@function f($v...) {}",
            "@include m($a: 1) using ($k, $v) {}",
            "=m($v: 1px)\n  width: $v",
            "@each $k, $v in (a: 1) {}",
            "@for $v from 1 through 3 {}",
            ".a { background: url(//cdn.test/a.png) } $v: 1px;",
            "$a: \"it's // not a comment\"; $v: 1px;",
            ".a-#{f($b)} { $v: 1px }",
            "@function asset-url($v) {}",
            "@mixin größe($v) {}",
            ".a { background: url(//cdn.test/#{f(1)}/a.png) } $v: 1px;",
            "@mixin m($v { width: 1px }",
        ] {
            assert!(declares(text, &v), "{text}");
        }
        for text in [
            ".a { width: $v }",
            "@include m($v: 1px);",
            "@include m(\n  $a: 1px,\n  $v: $v\n);",
            ".a { width: f($v: 1px) }",
            "@use \"theme\" with ($v: 1px);",
            "$map: (a: (b: $v), $v: 1);",
            "@mixin m($a: $v, $b: f($v)) {}",
            "@each $k in $v {}",
            "@for $i from 1 through $v {}",
            "// $v: 1px;",
            "/* @mixin m($v) {} */",
            ".a { content: \"$v: 1px\" }",
            "@mixin m($v-2) {}",
        ] {
            assert!(!declares(text, &v), "{text}");
        }
    }

    #[test]
    fn a_component_is_read_through_its_own_sass_block() {
        let at = |language: &str, text: &str| {
            let (text, at) = marked(text);
            reference(language, &text, at).map(|r| r.name)
        };
        let component = |style: &str| {
            format!(
                "<template><code>image/*</code></template>\n<style lang=\"scss\">\n{style}\n</style>\n\
                 <style>/* $gap: 1px; */</style>"
            )
        };
        assert_eq!(at("vue", &component(".a { width: $ga|p }")).as_deref(), Some("gap"));
        assert_eq!(at("vue", &component("$gap: 1px; /* x */ .a { width: $ga|p }")), None);
        assert_eq!(at("vue", "<script>\ncalc|Size(1);\n</script>"), None);
        assert_eq!(at("vue", "<style lang=\"scss\">a{}</style>\n<script>\ncalc|Size(1);\n</script>"), None);
        assert_eq!(at("less", ".a { width: calc|Size(1) }"), None);
        assert_eq!(at("scss", "@include size(\n  $gap: $ga|p\n);").as_deref(), Some("gap"));
        assert_eq!(at("scss", "@mixin b($gap) { width: $ga|p }"), None);
    }

    #[test]
    fn completion_offers_what_fits_the_place() {
        let of = |kind, name: &str, detail: &str, namespace: Option<&str>| SassMember {
            kind,
            name: name.into(),
            namespace: namespace.map(str::to_owned),
            detail: detail.into(),
            location: ide_core::Location {
                path: std::path::PathBuf::from("/p/_a.scss").into(),
                range: ide_core::Range::new(ide_core::Pos::new(0, 0), ide_core::Pos::new(0, 0)),
                uri: None,
            },
        };
        let members = [
            of(Kind::Function, "calcSize", "$val", None),
            of(Kind::Variable, "gap", "4px", None),
            of(Kind::Mixin, "card", "", None),
            of(Kind::Mixin, "size", "$w", None),
            of(Kind::Function, "calcSize", "$val", Some("utils")),
        ];
        let rows = |before: &str| -> Vec<String> {
            let at = prefix_at(before).unwrap_or_else(|| panic!("{before}"));
            items(&members, &at).iter().map(|i| format!("{} {}", i.label, i.snippet)).collect()
        };
        assert_eq!(rows(".a { width: calc"), ["calcSize calcSize($0)", "$gap \\$gap"]);
        assert_eq!(rows(".a { width: $"), ["$gap \\$gap"]);
        assert_eq!(rows(".a { width: utils."), ["calcSize calcSize($0)"]);
        assert_eq!(rows("@include "), ["card card", "size size($0)"]);
        for before in ["  col", "@use 'a", "width: 1px; // calc"] {
            assert_eq!(prefix_at(before), None, "{before}");
        }
    }
}
