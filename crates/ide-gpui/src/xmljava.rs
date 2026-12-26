//! Java names in the XML files of Java frameworks (Spring, `web.xml`, logback, JPA…): every segment of
//! `<bean class="com.acme.Outer$Inner">` or `<servlet-class>` leads somewhere. A type segment to its class, a package segment to the package's folder in the
//! Project view, with a choice when several source roots have it.

use ide_core::{IdeResult, Location, Pos, RequestId, SymbolKind};
use ide_host::{Host, ops};
use ide_workspace::roots::{RootKind, SourceFolder};
use regex::Regex;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// One segment of a Java name: `acme` of `com.acme.Foo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub range: Range<usize>,
    /// The name up to and including the segment: `com.acme`, or `com.acme.Outer$Inner` on `Inner`.
    pub name: String,
    /// The segment names a type, not a package.
    pub class: bool,
    /// `class` is a guess from the capitals: a logger is named after a class or a package.
    pub guessed: bool,
}

/// What a value names: a class, a package, or (a logger's name) either, told apart by a capitalised segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Class,
    Package,
    Either,
}

/// The values of one sort of file that are Java names, as patterns of their place: `element` for its text,
/// `element@attribute` for an attribute, the element without its prefix.
struct Names(Vec<(Kind, Regex)>);

impl Names {
    fn kind(&self, place: &str) -> Option<Kind> {
        self.0.iter().find(|(_, r)| r.is_match(place)).map(|(kind, _)| *kind)
    }
}

/// The files whose values are Java names, by root element. A prefixed attribute (`p:type`) keeps its prefix: it sets
/// a property of the bean.
static FILES: LazyLock<Vec<(Regex, Names)>> = LazyLock::new(|| {
    use Kind::{Class, Either, Package};
    let files: &[(&str, &[(Kind, &str)])] = &[
        // Spring's beans, context, util, aop and jee namespaces; CDI's `beans.xml`; the servlet deployment descriptor.
        (
            "^(?:beans|web-app|web-fragment)$",
            &[
                (
                    Class,
                    concat!(
                        "@(?:class|type|key-type|value-type|implement-interface|default-impl|expected-type|proxy-interface",
                        r"|[\w-]+-class)$|^(?:class|stereotype|exception-type|[\w-]+-class)$"
                    ),
                ),
                (Package, "@base-package$"),
            ],
        ),
        // Logback, Log4j 1 (`log4j:configuration`) and Log4j 2, which ignores the case of its elements.
        (
            "(?i)^(?:configuration|included)$",
            &[
                (Class, "@(?:class|converterClass|actionClass|renderedClass|renderingClass)$"),
                (Package, "(?i)^configuration@packages$"),
                (Either, "(?i)^(?:(?:async)?logger|category)@name$"),
            ],
        ),
        // JPA's persistence.xml and orm.xml.
        ("^persistence$", &[(Class, "^(?:class|provider)$")]),
        (
            "^entity-mappings$",
            &[
                (Class, "@(?:class|converter|target-entity|target-class|result-class|entity-class)$|^result-class$"),
                (Package, "^package$"),
            ],
        ),
        // hibernate.cfg.xml and *.hbm.xml.
        ("^hibernate-configuration$", &[(Class, "@class$"), (Package, "^mapping@package$")]),
        (
            "^hibernate-mapping$",
            &[
                (
                    Class,
                    concat!(
                        "^(?:class|(?:joined-|union-)?subclass)@name$",
                        "|@(?:class|type|collection-type|extends|persister|proxy)$"
                    ),
                ),
                (Package, "^hibernate-mapping@package$"),
            ],
        ),
        (
            "^faces-config$",
            &[(
                Class,
                concat!(
                    r"^(?:[\w-]+-(?:class|factory)|(?:action|phase)-listener",
                    "|(?:navigation|view|resource|search-expression)-handler|state-manager|(?:el|property|variable)-resolver)$"
                ),
            )],
        ),
        // Struts 2.
        ("^struts$", &[(Class, "@(?:class|type|exception)$")]),
        // TestNG.
        ("^suite$", &[(Class, "^(?:class|selector-class)@name$|^listener@class-name$"), (Package, "^package@name$")]),
    ];
    let regex = |pattern: &str| Regex::new(pattern).expect("a constant pattern");
    let names = |places: &[(Kind, &str)]| Names(places.iter().map(|(kind, p)| (*kind, regex(p))).collect());
    files.iter().map(|(root, places)| (regex(root), names(places))).collect()
});

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// The attribute value (inside its quotes) or element text around `offset` that holds Java names, and what they are.
fn value_at(text: &str, offset: usize) -> Option<(Range<usize>, Kind)> {
    let mut at = 0;
    let mut names: Option<&Names> = None;
    let mut element = "";
    while at <= offset {
        let open = at + text[at..].find('<')?;
        if offset <= open {
            return Some((at..open, names?.kind(element)?));
        }
        let rest = &text[open..];
        let skip = |end: &str| rest.find(end).map(|i| open + i + end.len());
        if rest.starts_with("<!--") {
            at = skip("-->")?;
        } else if rest.starts_with("<![CDATA[") {
            at = skip("]]>")?;
        } else if rest.starts_with("<?") {
            at = skip("?>")?;
        } else if rest.starts_with("<!") {
            at = skip(">")?;
        } else {
            let closing = rest.starts_with("</");
            let name_from = open + if closing { 2 } else { 1 };
            let name_len = text[name_from..].find(|c: char| c.is_whitespace() || matches!(c, '>' | '/' | '<'))?;
            let name = &text[name_from..name_from + name_len];
            let known = match names {
                Some(known) => known,
                None => &FILES.iter().find(|(root, _)| root.is_match(local(name)))?.1,
            };
            names = Some(known);
            let mut i = name_from + name_len;
            loop {
                i += text[i..].find(|c: char| !c.is_whitespace())?;
                if text[i..].starts_with('>') {
                    element = if closing { "" } else { local(name) };
                    at = i + 1;
                    break;
                }
                if text[i..].starts_with('/') {
                    i += 1;
                    continue;
                }
                let len = text[i..].find(|c: char| c.is_whitespace() || matches!(c, '=' | '>' | '/' | '<'))?;
                let attribute = &text[i..i + len];
                i += len;
                i += text[i..].find(|c: char| !c.is_whitespace())?;
                if !text[i..].starts_with('=') {
                    if len == 0 {
                        return None;
                    }
                    continue;
                }
                i += 1;
                i += text[i..].find(|c: char| !c.is_whitespace())?;
                let quote = text[i..].chars().next().filter(|c| matches!(c, '"' | '\''))?;
                let from = i + 1;
                let to = from + text[from..].find(quote)?;
                if (from..=to).contains(&offset) {
                    // The mappers of a MyBatis configuration, the root logback has too, are a plugin's.
                    let kind = known.kind(&format!("{}@{attribute}", local(name))).filter(|_| local(name) != "mapper");
                    return kind.map(|kind| (from..to, kind));
                }
                i = to + 1;
            }
            if offset < at {
                return None;
            }
        }
    }
    None
}

fn is_name(part: &str) -> bool {
    let mut chars = part.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_')
}

/// The segment at `offset` of a Java name: a whole class-naming value, or one entry of a list
/// (`base-package="a.b, c.d"`).
pub fn segment_at(text: &str, offset: usize) -> Option<Segment> {
    let (value, kind) = value_at(text, offset)?;
    let edge = |c: char| c.is_whitespace() || matches!(c, ',' | ';');
    let from = text[value.start..offset].rfind(edge).map_or(value.start, |i| {
        let i = value.start + i;
        i + text[i..].chars().next().map_or(1, char::len_utf8)
    });
    let to = text[offset..value.end].find(edge).map_or(value.end, |i| offset + i);
    // `com.acme.*`: the package and those below it.
    let to = if kind == Kind::Package && text[from..to].ends_with(".*") { to - 2 } else { to };
    let name = &text[from..to];
    let parts: Vec<&str> = name.split(['.', '$']).collect();
    if parts.len() < 2 || !parts.iter().all(|p| is_name(p)) {
        return None;
    }
    let mut start = from;
    let mut class = false;
    for (i, part) in parts.iter().enumerate() {
        let end = start + part.len();
        // The first capitalised segment is a type, as are those behind it and the last one of a class.
        let last = kind == Kind::Class && i + 1 == parts.len();
        class |= kind != Kind::Package && (last || part.starts_with(char::is_uppercase));
        class |= kind != Kind::Package && text[end..to].starts_with('$');
        if (start..=end).contains(&offset) {
            return Some(Segment {
                range: start..end,
                name: text[from..end].to_owned(),
                class,
                guessed: kind == Kind::Either,
            });
        }
        start = end + 1;
    }
    None
}

/// The package a Java, Kotlin, Groovy or Scala source declares.
fn package_of(source: &str) -> &str {
    let line = source.lines().map(str::trim_start).find_map(|l| l.strip_prefix("package "));
    line.map_or("", |l| l.split([';', ' ', '/']).next().unwrap_or(l).trim())
}

/// The folders of package `name`: under the source roots, for a file of the tests also under the test roots, else
/// under every other root.
fn package_dirs(root: &Path, roots: &[SourceFolder], file: &Path, name: &str) -> Vec<PathBuf> {
    let rel: PathBuf = name.split('.').collect();
    let test = roots
        .iter()
        .filter(|r| file.starts_with(root.join(&r.path)))
        .max_by_key(|r| r.path.len())
        .is_some_and(|r| matches!(r.kind, RootKind::Test | RootKind::TestResources));
    let first = |r: &&SourceFolder| r.kind == RootKind::Source || (test && r.kind == RootKind::Test);
    let dirs = |of: Vec<&SourceFolder>| {
        let mut out: Vec<PathBuf> = of.iter().map(|r| root.join(&r.path).join(&rel)).filter(|d| d.is_dir()).collect();
        out.sort();
        out.dedup();
        out
    };
    let own = dirs(roots.iter().filter(first).collect());
    if own.is_empty() { dirs(roots.iter().filter(|r| !first(r)).collect()) } else { own }
}

/// Where `segment` of the XML file `path` leads: classes of the project, else of its libraries (the Java server
/// knows them), or folders.
pub async fn targets(host: &Host, window: &str, path: PathBuf, segment: Segment) -> IdeResult<Vec<Location>> {
    let found = named(host, window, path.clone(), segment.clone()).await?;
    if !found.is_empty() || !segment.guessed {
        return Ok(found);
    }
    named(host, window, path, Segment { class: !segment.class, ..segment }).await
}

async fn named(host: &Host, window: &str, path: PathBuf, segment: Segment) -> IdeResult<Vec<Location>> {
    let project = host.project(window)?;
    if !segment.class {
        let roots = ops::project::project_roots(host, window)?.roots;
        let root = project.root.clone();
        let dirs = ops::blocking(move || Ok(package_dirs(&root, &roots, &path, &segment.name))).await?;
        let zero = ide_core::Range::new(Pos::new(0, 0), Pos::new(0, 0));
        return Ok(dirs.into_iter().map(|d| Location { path: d.into(), range: zero, uri: None }).collect());
    }
    let qualified = segment.name.replace('$', ".");
    let (container, simple) = qualified.rsplit_once('.').unwrap_or(("", &qualified));
    let (container, simple) = (container.to_owned(), simple.to_owned());
    let found = ops::nav::find_symbols_named(host, window, vec![simple.clone()], project.root.as_path().into()).await?;
    let wanted = container.clone();
    let own = ops::blocking(move || {
        let types = [SymbolKind::Class, SymbolKind::Interface, SymbolKind::Enum, SymbolKind::Struct];
        let mut own: Vec<Location> = Vec::new();
        for s in found.into_iter().filter(|s| types.contains(&s.kind)) {
            let Ok(source) = ide_vfs::load_text(&s.path) else { continue };
            let package = package_of(&source.text);
            let outer = wanted.strip_prefix(package).map(|o| o.trim_start_matches('.'));
            // `wanted` is the package, or the package and the class around this one.
            let inside = s.container.as_deref().unwrap_or_default();
            let inside = inside.strip_prefix(package).unwrap_or(inside).trim_start_matches('.');
            if outer.is_some_and(|o| o == inside || (!inside.is_empty() && o.rsplit('.').next() == Some(inside))) {
                own.push(Location { path: s.path, range: s.range, uri: None });
            }
        }
        Ok(own)
    })
    .await?;
    if !own.is_empty() || !project.is_trusted() {
        return Ok(own);
    }
    let symbols = ops::lsp::lsp_workspace_symbols(host, window, RequestId::next(), simple.clone()).await?;
    let mut out: Vec<Location> = Vec::new();
    for s in symbols {
        let inside = s.container.as_deref().is_some_and(|c| c.replace('$', ".") == container);
        if s.name == simple && inside && !out.iter().any(|l| l.path == s.location.path) {
            out.push(s.location);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// The segment one character into `at`.
    fn seg(doc: &str, at: &str) -> Option<(String, bool)> {
        segment_at(doc, doc.find(at).unwrap() + 1).map(|s| (s.name, s.class))
    }

    fn beans(body: &str) -> String {
        format!("<?xml version=\"1.0\"?>\n<!-- c -->\n<beans xmlns=\"x\">\n{body}\n</beans>")
    }

    fn some(name: &str, class: bool) -> Option<(String, bool)> {
        Some((name.into(), class))
    }

    #[test]
    fn a_class_name_splits_into_package_and_type_segments() {
        let doc = beans("<bean class=\"com.acme.Outer$Inner\"/>");
        assert_eq!(seg(&doc, "acme"), some("com.acme", false));
        assert_eq!(seg(&doc, "Outer"), some("com.acme.Outer", true));
        assert_eq!(seg(&doc, "Inner"), some("com.acme.Outer$Inner", true));
        assert_eq!(seg(&beans("<bean class=\"com.acme.worker\"/>"), "worker"), some("com.acme.worker", true));
        assert_eq!(seg(&beans("<bean class=\"com.acme.服務\"/>"), "acme"), some("com.acme", false));
    }

    #[test]
    fn package_lists_and_web_xml_elements_hold_names() {
        let scan = beans("<context:component-scan base-package=\"a.b, com.ACME.web\"/>");
        assert_eq!(seg(&scan, "ACME"), some("com.ACME", false));
        assert_eq!(seg(&scan, "web"), some("com.ACME.web", false));
        for element in ["servlet-class", "filter-class", "listener-class", "exception-type"] {
            let doc = format!("<web-app>\n<x>\n<{element}>\n  com.acme.Foo\n</{element}>\n</x>\n</web-app>");
            assert_eq!(seg(&doc, "Foo"), some("com.acme.Foo", true), "{element}");
        }
        let prefixed = "<!DOCTYPE beans>\n<b:beans xmlns:b='x'><bean class='com.acme.Foo'/></b:beans>";
        assert_eq!(seg(prefixed, "Foo"), some("com.acme.Foo", true));
    }

    #[test]
    fn other_text_and_other_files_have_no_names() {
        for (body, at) in [
            ("<com.acme.Foo/>", "acme"),
            ("<!-- <bean class=\"com.acme.Foo\"/> -->", "acme"),
            ("<x-class><![CDATA[ com.acme.Foo ]]></x-class>", "acme"),
            ("<property name=\"url\" value=\"com.acme.Foo\"/>", "acme"),
            ("<bean class=\"a.B\" p:type=\"com.acme.Foo\"/>", "acme"),
            ("<bean class=\"classpath:com.acme.Foo\"/>", "acme"),
            ("<bean class=\"acme\"/>", "acme"),
        ] {
            assert_eq!(seg(&beans(body), at), None, "{body}");
        }
        assert_eq!(seg("<project><bean class=\"com.acme.Foo\"/></project>", "acme"), None);
    }

    #[test]
    fn the_files_of_java_frameworks_name_classes() {
        for doc in [
            r#"<beans><interceptors><class>com.acme.Foo</class></interceptors></beans>"#,
            r#"<beans><alternatives><stereotype>com.acme.Foo</stereotype></alternatives></beans>"#,
            r#"<log4j:configuration><renderer renderedClass="com.acme.Foo"/></log4j:configuration>"#,
            r#"<entity-mappings><entity-result entity-class="com.acme.Foo"/></entity-mappings>"#,
            r#"<entity-mappings><result-class>com.acme.Foo</result-class></entity-mappings>"#,
            r#"<hibernate-configuration><class-cache class="com.acme.Foo"/></hibernate-configuration>"#,
            r#"<hibernate-mapping><bag collection-type="com.acme.Foo"/></hibernate-mapping>"#,
            r#"<configuration><appender name="A" class="com.acme.Foo"/></configuration>"#,
            r#"<configuration><conversionRule converterClass="com.acme.Foo"/></configuration>"#,
            r#"<included><appender class="com.acme.Foo"/></included>"#,
            r#"<configuration><logger name="com.acme.Foo" level="INFO"/></configuration>"#,
            r#"<log4j:configuration><appender><layout class="com.acme.Foo"/></appender></log4j:configuration>"#,
            r#"<Configuration><Loggers><AsyncLogger name="com.acme.Foo"/></Loggers></Configuration>"#,
            r#"<persistence><persistence-unit><class>com.acme.Foo</class></persistence-unit></persistence>"#,
            "<persistence><persistence-unit><provider>\n com.acme.Foo\n</provider></persistence-unit></persistence>",
            r#"<entity-mappings><entity class="com.acme.Foo"/></entity-mappings>"#,
            r#"<entity-mappings><entity><one-to-many target-entity="com.acme.Foo"/></entity></entity-mappings>"#,
            r#"<hibernate-configuration><session-factory><mapping class="com.acme.Foo"/></session-factory></hibernate-configuration>"#,
            r#"<hibernate-mapping><class name="com.acme.Foo" table="foo"/></hibernate-mapping>"#,
            r#"<hibernate-mapping><joined-subclass name="com.acme.Foo"/></hibernate-mapping>"#,
            r#"<hibernate-mapping><class><property type="com.acme.Foo"/></class></hibernate-mapping>"#,
            r#"<faces-config><managed-bean><managed-bean-class>com.acme.Foo</managed-bean-class></managed-bean></faces-config>"#,
            r#"<faces-config><lifecycle><phase-listener>com.acme.Foo</phase-listener></lifecycle></faces-config>"#,
            r#"<faces-config><factory><faces-context-factory>com.acme.Foo</faces-context-factory></factory></faces-config>"#,
            r#"<struts><package name="p"><action name="a" class="com.acme.Foo"/></package></struts>"#,
            r#"<struts><package><global-exception-mappings><exception-mapping exception="com.acme.Foo"/></global-exception-mappings></package></struts>"#,
            r#"<suite><test><classes><class name="com.acme.Foo"/></classes></test></suite>"#,
            r#"<suite><listeners><listener class-name="com.acme.Foo"/></listeners></suite>"#,
        ] {
            assert_eq!(seg(doc, "Foo"), some("com.acme.Foo", true), "{doc}");
            assert_eq!(seg(doc, "acme"), some("com.acme", false), "{doc}");
        }
    }

    #[test]
    fn the_files_of_java_frameworks_name_packages() {
        for doc in [
            r#"<configuration><logger name="com.acme.web"/></configuration>"#,
            r#"<Configuration packages="com.acme.web, org.x"/>"#,
            r#"<entity-mappings><package>com.acme.web</package></entity-mappings>"#,
            r#"<hibernate-mapping package="com.acme.web"/>"#,
            r#"<suite><packages><package name="com.acme.web"/></packages></suite>"#,
            r#"<suite><packages><package name="com.acme.web.*"/></packages></suite>"#,
        ] {
            assert_eq!(seg(doc, "web"), some("com.acme.web", false), "{doc}");
        }
        // Only a logger's name may be either.
        let guessed = |doc: &str| segment_at(doc, doc.find("acme").unwrap()).unwrap().guessed;
        assert!(guessed(r#"<configuration><logger name="com.acme"/></configuration>"#));
        assert!(!guessed(r#"<configuration><appender class="com.acme"/></configuration>"#));
    }

    #[test]
    fn other_values_of_those_files_are_no_names() {
        for doc in [
            r#"<configuration><property name="com.acme.Foo" value="x"/></configuration>"#,
            r#"<configuration><mappers><mapper class="com.acme.Foo"/></mappers></configuration>"#,
            r#"<configuration><appender name="com.acme.Foo"/></configuration>"#,
            r#"<persistence><property name="com.acme.Foo" value="x"/></persistence>"#,
            r#"<hibernate-configuration><property name="com.acme.Foo"/></hibernate-configuration>"#,
            r#"<hibernate-mapping><property name="com.acme.Foo"/></hibernate-mapping>"#,
            r#"<struts><constant name="com.acme.Foo" value="true"/></struts>"#,
            r#"<suite name="com.acme.Foo"/>"#,
            r#"<suite><package name="com.acme.*.Foo"/></suite>"#,
            r#"<configuration><appender class="com.acme.Foo.*"/></configuration>"#,
        ] {
            assert_eq!(seg(doc, "acme"), None, "{doc}");
            assert_eq!(seg(doc, "Foo"), None, "{doc}");
        }
    }

    #[test]
    fn a_package_leads_to_its_folder_in_the_sources_first() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for dir in ["a/src/main/java", "a/src/test/java", "b/src/main/java"] {
            std::fs::create_dir_all(root.join(dir).join("com/acme")).unwrap();
        }
        let folder = |path: &str, kind| SourceFolder { path: path.into(), kind, detected_from: None };
        let roots = [
            folder("a/src/main/java", RootKind::Source),
            folder("a/src/test/java", RootKind::Test),
            folder("a/src/test/resources", RootKind::TestResources),
            folder("b/src/main/java", RootKind::Source),
        ];
        let main = package_dirs(root, &roots, &root.join("a/src/main/resources/beans.xml"), "com.acme");
        assert_eq!(main, [root.join("a/src/main/java/com/acme"), root.join("b/src/main/java/com/acme")]);
        let test = package_dirs(root, &roots, &root.join("a/src/test/resources/beans.xml"), "com.acme");
        assert_eq!(test.len(), 3);
    }
}
