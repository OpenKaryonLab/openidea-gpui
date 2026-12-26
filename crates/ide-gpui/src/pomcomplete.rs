//! Completion of a `pom.xml` that does not need a repository: `<` in `<dependencies>` offers a whole `<dependency>`, and in
//! one of those the elements it does not have yet. An artifact chosen without its group brings the group and, unless
//! `<dependencyManagement>` decides it, the version.

use ide_build::maven::completion::PomCompletionOption;
use std::ops::Range;
use std::path::Path;

pub fn is_pom(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "pom.xml")
}

/// The elements of a `<dependency>`, each with the snippet of its content.
const CHILDREN: [(&str, &str); 9] = [
    ("groupId", "$1"),
    ("artifactId", "$1"),
    ("version", "$1"),
    ("scope", "$1"),
    ("type", "$1"),
    ("classifier", "$1"),
    ("optional", "${1:true}"),
    ("exclusions", "\n\t<exclusion>\n\t\t<groupId>$1</groupId>\n\t\t<artifactId>$2</artifactId>\n\t</exclusion>\n"),
    ("systemPath", "$1"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Open,
    Close,
    Empty,
}

#[derive(Debug)]
struct Tag<'a> {
    /// The local name.
    name: &'a str,
    kind: Kind,
    span: Range<usize>,
}

/// The `>` that ends the tag at `start`, past quoted attributes.
fn tag_end(text: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    for (i, c) in text[start..].char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(start + i),
            _ => {}
        }
    }
    None
}

/// The tags of `text`, and whether it ends outside of any markup.
fn tags(text: &str) -> (Vec<Tag<'_>>, bool) {
    let (mut out, mut at) = (Vec::new(), 0);
    while let Some(start) = text[at..].find('<').map(|i| at + i) {
        let rest = &text[start..];
        let skipped =
            [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>")].into_iter().find(|(open, _)| rest.starts_with(open));
        if let Some((open, close)) = skipped {
            let Some(end) = rest[open.len()..].find(close) else { return (out, false) };
            at = start + open.len() + end + close.len();
            continue;
        }
        let Some(end) = tag_end(text, start) else { return (out, false) };
        at = end + 1;
        if rest.starts_with("<!") {
            continue;
        }
        let inner = text[start + 1..end].trim();
        let (inner, kind) = match (inner.strip_prefix('/'), inner.strip_suffix('/')) {
            (Some(name), _) => (name, Kind::Close),
            (None, Some(name)) => (name, Kind::Empty),
            (None, None) => (inner, Kind::Open),
        };
        let name = inner.split_whitespace().next().unwrap_or_default();
        out.push(Tag { name: name.rsplit(':').next().unwrap_or(name), kind, span: start..at });
    }
    (out, true)
}

/// The elements open after `tags`, as indices into it.
fn open(tags: &[Tag]) -> Vec<usize> {
    let mut stack: Vec<usize> = Vec::new();
    for (i, tag) in tags.iter().enumerate() {
        match tag.kind {
            Kind::Open => stack.push(i),
            Kind::Close => {
                if let Some(at) = stack.iter().rposition(|s| tags[*s].name == tag.name) {
                    stack.truncate(at);
                }
            }
            Kind::Empty => {}
        }
    }
    stack
}

fn is_dependencies(path: &[&str]) -> bool {
    matches!(
        path,
        ["project", "dependencies"]
            | ["project", "dependencyManagement", "dependencies"]
            | ["project", "profiles", "profile", "dependencies"]
            | ["project", "profiles", "profile", "dependencyManagement", "dependencies"]
    )
}

#[derive(Debug, Default)]
struct Child {
    element: Range<usize>,
    /// `None` while the element has no end tag, or is an empty one (`<version/>`).
    inner: Option<Range<usize>>,
}

/// The direct children of the `<dependency>` whose content starts at byte `from`, by name.
fn children(text: &str, from: usize) -> Vec<(&str, Child)> {
    let (tags, _) = tags(&text[from..]);
    let mut out = Vec::new();
    let mut stack: Vec<&Tag> = Vec::new();
    let of = |r: Range<usize>| from + r.start..from + r.end;
    for tag in &tags {
        match tag.kind {
            Kind::Empty if stack.is_empty() => {
                out.push((tag.name, Child { element: of(tag.span.clone()), inner: None }));
            }
            Kind::Empty => {}
            Kind::Open => stack.push(tag),
            Kind::Close if matches!(tag.name, "dependency" | "dependencies") => break,
            Kind::Close => {
                if let Some(at) = stack.iter().rposition(|s| s.name == tag.name) {
                    if at == 0 {
                        let element = of(stack[0].span.start..tag.span.end);
                        out.push((tag.name, Child { element, inner: Some(of(stack[0].span.end..tag.span.start)) }));
                    }
                    stack.truncate(at);
                }
            }
        }
    }
    // The element being typed may not be closed yet.
    if let Some(first) = stack.first() {
        out.push((first.name, Child { element: of(first.span.clone()), inner: None }));
    }
    out
}

/// Whether the `>` right after a typed `<name` ends an element that is already there (`<sc|>test</scope>`), not the stub
/// `<|>` that typing `<` can leave.
fn ends_an_element(after: &str, in_dependency: bool) -> bool {
    if !after.trim_start().starts_with('<') && !after.trim().is_empty() {
        return true;
    }
    let mut depth = 0;
    for tag in tags(after).0 {
        match tag.kind {
            Kind::Open => depth += 1,
            Kind::Close if depth > 0 => depth -= 1,
            Kind::Close => {
                let outer = ["dependencies", "dependencyManagement", "profile", "profiles", "project"];
                return !(outer.contains(&tag.name) || in_dependency && tag.name == "dependency");
            }
            Kind::Empty => {}
        }
    }
    false
}

/// An element to insert: its name and its snippet.
#[derive(Debug, PartialEq, Eq)]
pub struct Element {
    pub name: &'static str,
    pub snippet: String,
}

/// The elements that complete the `<` or `<na` before byte `offset`, and the bytes they replace. `unit` is one level of
/// the file's indentation.
pub fn elements(text: &str, offset: usize, unit: &str) -> Option<(Range<usize>, Vec<Element>)> {
    let name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-');
    let typed = text[..offset].trim_end_matches(name);
    let start = typed.strip_suffix('<')?.len();
    let next = text[offset..].chars().next();
    // An existing tag's name is edited, not a new element started.
    if next.is_some_and(|c| name(c) || matches!(c, '.' | ':' | '/')) {
        return None;
    }
    let (before, outside) = tags(&text[..start]);
    if !outside {
        return None;
    }
    let stack = open(&before);
    let path: Vec<&str> = stack.iter().map(|i| before[*i].name).collect();
    let in_dependency = path.split_last().is_some_and(|(last, rest)| *last == "dependency" && is_dependencies(rest));
    if !in_dependency && !is_dependencies(&path) {
        return None;
    }
    let end = if next == Some('>') { offset + 1 } else { offset };
    if end > offset && ends_an_element(&text[end..], in_dependency) {
        return None;
    }
    let line = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let indent: String = text[line..start].chars().take_while(|c| matches!(c, ' ' | '\t')).collect();
    let laid_out = |snippet: &str| snippet.replace('\n', &format!("\n{indent}")).replace('\t', unit);
    let found = if in_dependency {
        let from = before[*stack.last()?].span.end;
        // Without the tag being typed, which would hide what follows it.
        let rest = format!("{}{}", &text[from..start], &text[end..]);
        let has: Vec<&str> = children(&rest, 0).into_iter().map(|(name, _)| name).collect();
        let missing = CHILDREN.iter().filter(|(name, _)| !has.contains(name));
        missing
            .map(|(name, inner)| Element { name, snippet: laid_out(&format!("<{name}>{inner}</{name}>$0")) })
            .collect()
    } else {
        let whole = "<dependency>\n\t<groupId>$1</groupId>\n\t<artifactId>$2</artifactId>\n</dependency>$0";
        vec![Element { name: "dependency", snippet: laid_out(whole) }]
    };
    (!found.is_empty()).then_some((start..end, found))
}

/// The edits an artifact brings along when its value at byte `at` is chosen: the group the dependency does not name, and
/// the version unless it is managed.
pub fn siblings(text: &str, at: usize, option: &PomCompletionOption) -> Vec<(Range<usize>, String)> {
    let (before, outside) = tags(&text[..at]);
    let Some(dependency) = open(&before).into_iter().rev().find(|i| before[*i].name == "dependency") else {
        return Vec::new();
    };
    if !outside {
        return Vec::new();
    }
    let all = children(text, before[dependency].span.end);
    let named = |name: &str| all.iter().find(|(n, _)| *n == name).map(|(_, c)| c);
    let Some(artifact) =
        all.iter().find(|(n, c)| *n == "artifactId" && c.element.start < at && c.end(at)).map(|(_, c)| c)
    else {
        return Vec::new();
    };
    let line = text[..artifact.element.start].rfind('\n').map_or(0, |i| i + 1);
    let indent = &text[line..artifact.element.start];
    let separator = if indent.trim().is_empty() { format!("\n{indent}") } else { String::new() };
    let mut out = Vec::new();
    let mut fill = |name: &str, value: &str, missing: Option<(usize, bool)>| match named(name) {
        Some(Child { inner: Some(inner), .. }) => {
            if text[inner.clone()].trim().is_empty() {
                out.push((inner.clone(), value.to_owned()));
            }
        }
        Some(child) if text[child.element.clone()].ends_with("/>") => {
            out.push((child.element.clone(), format!("<{name}>{value}</{name}>")));
        }
        Some(_) => {}
        None => {
            if let Some((at, before)) = missing {
                let element = format!("<{name}>{value}</{name}>");
                out.push((at..at, if before { element + &separator } else { separator.clone() + &element }));
            }
        }
    };
    if let Some(group) = &option.group_id {
        fill("groupId", group, Some((artifact.element.start, true)));
    }
    if let Some(version) = option.version.as_ref().filter(|_| !option.managed) {
        fill("version", version, artifact.inner.is_some().then_some((artifact.element.end, false)));
    }
    out
}

impl Child {
    /// Whether byte `at` is not past the element.
    fn end(&self, at: usize) -> bool {
        self.inner.as_ref().is_none_or(|inner| at <= inner.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// The names offered at `|`, and the text they replace.
    fn offered(marked: &str) -> Option<(String, Vec<&'static str>)> {
        let (at, text) = (marked.find('|').unwrap(), marked.replacen('|', "", 1));
        let (range, found) = elements(&text, at, "  ")?;
        Some((text[range].to_owned(), found.into_iter().map(|e| e.name).collect()))
    }

    #[test]
    fn a_tag_in_dependencies_becomes_a_whole_dependency() {
        let text = "<project>\n  <dependencies>\n    <dep\n  </dependencies>\n</project>";
        let (range, found) = elements(text, text.find("<dep\n").unwrap() + 4, "  ").unwrap();
        assert_eq!(&text[range], "<dep");
        assert_eq!(
            found,
            [Element {
                name: "dependency",
                snippet:
                    "<dependency>\n      <groupId>$1</groupId>\n      <artifactId>$2</artifactId>\n    </dependency>$0"
                        .into(),
            }]
        );
        let managed =
            "<project><dependencyManagement><dependencies><|></dependencies></dependencyManagement></project>";
        assert_eq!(offered(managed), Some(("<>".into(), vec!["dependency"])));
        for text in [
            "<project><dependencies><dep|endency></dependency></dependencies></project>",
            "<project><dependencies><dependency|>\n<groupId>g</groupId></dependency></dependencies></project>",
            "<project><dependencies><!-- <| --></dependencies></project>",
            "<project><build><plugins><|</plugins></build></project>",
            "<project><dependencies>dep|</dependencies></project>",
        ] {
            assert_eq!(offered(text), None, "{text}");
        }
    }

    #[test]
    fn a_dependency_offers_the_elements_it_lacks() {
        let of =
            |inside: &str| format!("<project><dependencies><dependency>{inside}</dependency></dependencies></project>");
        let (_, found) = offered(&of("<groupId>g</groupId><|<artifactId>a</artifactId><exclusions><exclusion><version/></exclusion></exclusions>")).unwrap();
        assert_eq!(found, ["version", "scope", "type", "classifier", "optional", "systemPath"]);
        assert_eq!(offered(&of("<sc|>test</scope>")), None, "an element that is there");
    }

    /// The POM after `lombok` was chosen at `|`, the coordinate typed so far being `lom`.
    fn chosen(marked: &str, managed: bool) -> String {
        let at = marked.find('|').unwrap();
        let mut text = marked.replacen('|', "", 1);
        let from = at - "lom".len();
        let option = PomCompletionOption {
            label: "lombok".into(),
            detail: None,
            group_id: Some("org.projectlombok".into()),
            version: Some("1.18".into()),
            managed,
        };
        let mut edits = siblings(&text, from, &option);
        edits.push((from..at, "lombok".into()));
        edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
        for (range, insert) in edits {
            text.replace_range(range, &insert);
        }
        text
    }

    #[test]
    fn an_artifact_brings_its_group_and_version() {
        let of = |inside: &str| {
            format!("<project>\n<dependencies>\n  <dependency>\n{inside}  </dependency>\n</dependencies>\n</project>")
        };
        let (group, version) = ("<groupId>org.projectlombok</groupId>", "<version>1.18</version>");
        assert_eq!(
            chosen(&of("    <artifactId>lom|</artifactId>\n"), false),
            of(&format!("    {group}\n    <artifactId>lombok</artifactId>\n    {version}\n"))
        );
        assert_eq!(
            chosen(&of("    <artifactId>lom|</artifactId>\n"), true),
            of(&format!("    {group}\n    <artifactId>lombok</artifactId>\n"))
        );
        assert_eq!(
            chosen(&of("    <groupId/>\n    <artifactId>lom|</artifactId>\n    <version></version>\n"), false),
            of(&format!("    {group}\n    <artifactId>lombok</artifactId>\n    {version}\n"))
        );
        let named = "    <groupId>mine</groupId>\n    <artifactId>lom|</artifactId>\n    <version>2</version>\n";
        assert_eq!(chosen(&of(named), false), of(&named.replace("lom|", "lombok")), "what is written stays");
        assert_eq!(
            chosen(&of("    <artifactId>lom|\n"), false),
            of(&format!("    {group}\n    <artifactId>lombok\n")),
            "not closed yet"
        );
        assert_eq!(
            chosen(
                "<project><dependencies><dependency><artifactId>lom|</artifactId></dependency></dependencies></project>",
                false
            ),
            format!(
                "<project><dependencies><dependency>{group}<artifactId>lombok</artifactId>{version}</dependency></dependencies></project>"
            )
        );
    }
}
