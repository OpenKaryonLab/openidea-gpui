//! Which of several same-named classes a Java, Kotlin, Groovy or Scala file means, the way the compiler resolves a simple
//! name: a single-type import, then the file's own package, then an on-demand import (`a.b.*`).

use regex::Regex;
use std::sync::LazyLock;

pub fn is_jvm(language: &str) -> bool {
    matches!(language, "java" | "kotlin" | "groovy" | "scala")
}

static PACKAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+([\w.]+)").unwrap());
/// An import's clauses; Scala's `{…}` selectors may span lines.
static IMPORT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[ \t]*import[ \t]+((?:[^\n;{]|\{[^{}]*\})+)").unwrap());
static CLAUSES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:[^,{]|\{[^{}]*\})+").unwrap());
/// Strings are matched too, so that `"libs/*.jar"` does not open a comment.
static COMMENT_OR_STRING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#""(?:[^"\\\n]|\\.)*"|//[^\n]*|(?s:/\*.*?\*/)"#).unwrap());
/// `a.b.C`, `a.b.C as D`, `a.b.*`, `a.b._` or `a.b.{…}`.
static CLAUSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([\w.]+?)(?:\.([*_])|\.\{([^}]*)\}|\s+as\s+(\w+))?$").unwrap());
static SELECTOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(\w+)(?:\s*(?:=>|\bas\b)\s*(\w+))?$").unwrap());

/// The package a JVM source file declares, or "" (the default package).
pub fn package_of(text: &str) -> &str {
    PACKAGE.captures(text).and_then(|c| c.get(1)).map_or("", |m| m.as_str())
}

struct Single {
    fqn: String,
    /// What the file calls the class: its own name unless the import renames it ("_" hides it).
    name: String,
    from: usize,
    to: usize,
}

struct OnDemand {
    package: String,
    /// The names a Scala import renames or hides next to its wildcard.
    except: Vec<String>,
}

fn simple_name(fqn: &str) -> &str {
    fqn.rsplit('.').next().unwrap_or(fqn)
}

fn imports_of(text: &str) -> (Vec<Single>, Vec<OnDemand>) {
    let code = COMMENT_OR_STRING.replace_all(text, |m: &regex::Captures| match m[0].starts_with('"') {
        true => m[0].to_owned(),
        // As many bytes, so that places stay where they are.
        false => m[0].bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }).collect(),
    });
    let (mut single, mut on_demand) = (Vec::new(), Vec::new());
    for statement in IMPORT.captures_iter(&code).filter_map(|c| c.get(1)) {
        if statement.as_str().strip_prefix("static").is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric())) {
            continue;
        }
        for clause in CLAUSES.find_iter(statement.as_str()) {
            let Some(m) = CLAUSE.captures(clause.as_str().trim()) else { continue };
            let (path, from) = (&m[1], statement.start() + clause.start());
            if m.get(2).is_some() {
                on_demand.push(OnDemand { package: path.to_owned(), except: Vec::new() });
            } else if let Some(selectors) = m.get(3) {
                let (mut except, mut all) = (Vec::new(), false);
                let mut at = from + clause.as_str().find('{').unwrap_or(0) + 1;
                for selector in selectors.as_str().split(',') {
                    let start = at;
                    at += selector.len() + 1;
                    let trimmed = selector.trim();
                    let found = SELECTOR.captures(trimmed).filter(|c| &c[1] != "_");
                    let Some(found) = found else {
                        all |= matches!(trimmed, "*" | "_");
                        continue;
                    };
                    let renamed = found.get(2).map(|m| m.as_str().to_owned());
                    if renamed.is_some() {
                        except.push(found[1].to_owned());
                    }
                    single.push(Single {
                        fqn: format!("{path}.{}", &found[1]),
                        name: renamed.unwrap_or_else(|| found[1].to_owned()),
                        from: start,
                        to: start + selector.len(),
                    });
                }
                if all {
                    on_demand.push(OnDemand { package: path.to_owned(), except });
                }
            } else {
                let name = m.get(4).map_or(simple_name(path), |m| m.as_str()).to_owned();
                single.push(Single { fqn: path.to_owned(), name, from, to: from + clause.len() });
            }
        }
    }
    (single, on_demand)
}

/// The fully qualified names the single-type imports of `text` give the simple `name`. For a name written in an import,
/// at the byte `offset`, that import decides, also by the name it renames.
pub fn imported_names(text: &str, name: &str, offset: Option<usize>) -> Vec<String> {
    let (single, _) = imports_of(text);
    let own = |i: &&Single| simple_name(&i.fqn) == name;
    let called = |i: &&Single| i.name == name;
    let Some(offset) = offset else {
        return single.iter().filter(called).map(|i| i.fqn.clone()).collect();
    };
    let here = single.iter().find(|i| i.from <= offset && offset <= i.to && (called(i) || own(i)));
    match here {
        Some(here) => vec![here.fqn.clone()],
        None => single.iter().filter(called).filter(own).map(|i| i.fqn.clone()).collect(),
    }
}

/// The names the classes imported as `name` are declared with.
pub fn declared_names(imported: &[String], name: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for own in imported.iter().map(|fqn| simple_name(fqn)) {
        if !names.iter().any(|n| n == own) {
            names.push(own.to_owned());
        }
    }
    if names.is_empty() { vec![name.to_owned()] } else { names }
}

/// The candidates `text` refers to by the simple `name`, given the fully qualified name of each (`None` when unknown) and
/// what [`imported_names`] says; none when the imports and the package name none of them.
pub fn matching(text: &str, name: &str, qualified: &[Option<String>], imported: &[String]) -> Vec<usize> {
    let pick = |wanted: &[String]| -> Vec<usize> {
        let named = |q: &Option<String>| q.as_ref().is_some_and(|q| wanted.contains(q));
        qualified.iter().enumerate().filter(|(_, q)| named(q)).map(|(i, _)| i).collect()
    };
    // A single-type import shadows the package's own classes: when it names a class the candidates don't include,
    // nothing else decides either.
    if !imported.is_empty() {
        return pick(imported);
    }
    let join = |package: &str| if package.is_empty() { name.to_owned() } else { format!("{package}.{name}") };
    let own = pick(&[join(package_of(text))]);
    if !own.is_empty() {
        return own;
    }
    let (_, on_demand) = imports_of(text);
    let open = on_demand.iter().filter(|i| !i.except.iter().any(|e| e == name));
    pick(&open.map(|i| join(&i.package)).collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// The packages of the `User` classes that `text` means; "all" when it singles none out.
    fn user(text: &str) -> String {
        let classes = ["com.example", "com.example.a", "com.example.b"];
        let qualified: Vec<_> = classes.iter().map(|p| Some(format!("{p}.User"))).collect();
        let found = matching(text, "User", &qualified, &imported_names(text, "User", None));
        match found.as_slice() {
            [] => "all".to_owned(),
            all => all.iter().map(|i| classes[*i]).collect::<Vec<_>>().join(" "),
        }
    }

    #[test]
    fn a_class_is_the_one_the_file_names() {
        for (text, expected) in [
            ("package com.example;\nimport com.example.a.User;\n", "com.example.a"),
            ("package com.example;\n", "com.example"),
            ("package other;\nimport com.example.b.*;\n", "com.example.b"),
            ("package other;\nimport static com.example.b.User;\n", "all"),
            ("package other\nimport com.example.b.{Order, User}\n", "com.example.b"),
            ("package other\nimport com.example.b.{\n  Order, // the {new} one, moved\n  User,\n}\n", "com.example.b"),
            ("package other\nimport com.example.a.Order, com.example.b.{Item, User}\n", "com.example.b"),
            ("package other\nimport com.example.b.{Order => _, _}\n", "com.example.b"),
            ("package other\nimport com.example.b.{given, *}\n", "com.example.b"),
            // Not the classes the import leaves out or hides.
            ("package other\nimport com.example.b.{Order}\n", "all"),
            ("package other\nimport com.example.a.{User => _, _}\nimport com.example.b._\n", "com.example.b"),
            // An unfinished selector list doesn't swallow the imports below it.
            (
                "package other\nimport com.example.a.{Order\nimport com.example.b.User\nclass X { User }\n",
                "com.example.b",
            ),
            // A renamed import is not the class's own name.
            ("package com.example\n\nimport com.example.a.User as Person\n", "com.example"),
            ("import com.example.a.{User => Person, _}\nimport com.example.b._\n", "com.example.b"),
            ("package other;\nimport com.example.a.User; // the old one\n", "com.example.a"),
            ("package other\nimport com.example.a.User /* old */\n", "com.example.a"),
            ("package com.example;\nimport \nimport com.example.b.User;\n", "com.example.b"),
            ("@file:DependsOn(\"libs/*.jar\")\nimport com.example.b.User\n/** Docs. */\nclass X\n", "com.example.b"),
            ("/*\nimport com.example.b.User;\n*/\nimport com.example.a.User;\n", "com.example.a"),
        ] {
            assert_eq!(user(text), expected, "{text}");
        }
    }

    #[test]
    fn a_renamed_import_stands_for_the_class_it_names() {
        for statement in [
            "import com.example.a.User as Person",
            "import com.example.a.User /* legacy */ as Person",
            "import com.example.a.{User => Person}",
            "import com.example.a.{Order, User as Person}",
        ] {
            let imported = imported_names(statement, "Person", None);
            assert_eq!(imported, ["com.example.a.User"], "{statement}");
            assert_eq!(declared_names(&imported, "Person"), ["User"]);
            // The class's own name means it only inside the import itself.
            assert!(imported_names(statement, "User", None).is_empty());
            assert_eq!(imported_names(statement, "User", statement.find("User")), ["com.example.a.User"]);
        }
        assert_eq!(declared_names(&[], "Person"), ["Person"]);
        // Kotlin overloads can share a name.
        let overloads = imported_names("import b.serialize as encode\nimport a.encode\n", "encode", None);
        assert_eq!(declared_names(&overloads, "encode"), ["serialize", "encode"]);
    }

    #[test]
    fn a_name_in_an_import_is_read_by_that_import_alone() {
        let swap = "import com.example.a.{User => Person, Person => Human}";
        assert_eq!(imported_names(swap, "Person", swap.find("Person")), ["com.example.a.User"]);
        assert_eq!(imported_names(swap, "Person", swap.rfind("Person")), ["com.example.a.Person"]);
        let hidden = "import com.example.a.{User => _, _}";
        assert_eq!(imported_names(hidden, "User", hidden.find("User")), ["com.example.a.User"]);
        let segment = "import com.x.toJson as json\nimport com.example.json.Mapper";
        assert!(imported_names(segment, "json", segment.rfind("json")).is_empty());
    }
}
