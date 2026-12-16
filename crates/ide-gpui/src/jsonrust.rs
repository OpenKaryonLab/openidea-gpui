//! Paste JSON as Structs, the Rust half: field and type identifiers, serde derives and renames, `serde_json::Value`
//! for what the sample leaves open, and which of those the crate that owns the file can use (read from its
//! Cargo.toml, which is never changed).

use crate::jsontypes::{Choice, Field, Lang, Tree, Ty, Why, order, top_level};
use std::collections::HashSet;
use std::path::Path;

const NO_CRATE: &str = "No Cargo.toml with a [package] was found for this file";
const NO_SERDE: &str = "The crate has no serde dependency with the derive feature in its Cargo.toml";

const KEYWORDS: &[&str] = &[
    "as", "break", "const", "continue", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let",
    "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "static", "struct", "trait", "true", "type",
    "unsafe", "use", "where", "while", "async", "await", "dyn", "abstract", "become", "box", "do", "final", "macro",
    "override", "priv", "typeof", "unsized", "virtual", "yield", "try", "gen",
];

/// Names the generated code uses, and the ones of the prelude and of serde that a type of the same name would
/// shadow in the file.
const RESERVED: &[&str] = &[
    "String",
    "Vec",
    "Option",
    "bool",
    "i64",
    "u64",
    "i128",
    "f64",
    "serde",
    "serde_json",
    "std",
    "core",
    "Result",
    "Box",
    "Some",
    "None",
    "Ok",
    "Err",
    "Default",
    "Iterator",
    "IntoIterator",
    "Send",
    "Sync",
    "Sized",
    "Copy",
    "Clone",
    "Drop",
    "Debug",
    "Fn",
    "FnMut",
    "FnOnce",
    "From",
    "Into",
    "TryFrom",
    "TryInto",
    "ToString",
    "ToOwned",
    "AsRef",
    "AsMut",
    "PartialEq",
    "Eq",
    "PartialOrd",
    "Ord",
    "Extend",
    "FromIterator",
    "DoubleEndedIterator",
    "ExactSizeIterator",
    "Unpin",
];

pub struct Rust {
    serde: bool,
    serde_json: bool,
    /// serde is only an optional dependency: the checkbox starts unticked.
    serde_optional: bool,
    unavailable: Option<&'static str>,
}

impl Rust {
    pub fn new(serde: bool, serde_json: bool) -> Self {
        Self { serde, serde_json, serde_optional: false, unavailable: (!serde).then_some(NO_SERDE) }
    }

    /// What the crate owning `file` (the nearest Cargo.toml with a `[package]`) depends on.
    pub fn for_file(file: &Path) -> Self {
        match crate_support(file) {
            Some((serde, serde_json, serde_optional)) => {
                Self { serde_json, serde_optional, ..Self::new(serde, serde_json) }
            }
            None => Self { serde: false, serde_json: false, serde_optional: false, unavailable: Some(NO_CRATE) },
        }
    }

    fn ty(&self, ty: &Ty, names: &[String]) -> String {
        match ty {
            Ty::Bool => "bool".into(),
            Ty::Int => "i64".into(),
            Ty::Uint(_) => "u64".into(),
            Ty::Big(_) => "i128".into(),
            Ty::Float => "f64".into(),
            Ty::Str => "String".into(),
            Ty::Unknown(_) => if self.serde_json { "serde_json::Value" } else { "String" }.into(),
            Ty::Object(i) => names[*i].clone(),
            Ty::List(item) => {
                let inner = self.ty(&item.ty, names);
                if item.nullable { format!("Vec<Option<{inner}>>") } else { format!("Vec<{inner}>") }
            }
        }
    }

    fn field_ty(&self, f: &Field, names: &[String]) -> String {
        let t = self.ty(&f.node.ty, names);
        // `Value` holds a null by itself.
        let value_null = matches!(f.node.ty, Ty::Unknown(Why::Null)) && self.serde_json && !f.optional;
        if (f.optional || f.node.nullable) && !value_null { format!("Option<{t}>") } else { t }
    }
}

impl Lang for Rust {
    fn syntax(&self) -> &'static str {
        "rust"
    }

    fn option(&self) -> Option<Choice> {
        Some(Choice { label: "Derive Serialize and Deserialize (serde)", disabled: self.unavailable })
    }

    fn option_default(&self) -> bool {
        !self.serde_optional
    }

    fn defined(&self, existing: &str) -> HashSet<String> {
        let top = top_level(existing);
        let mut names = HashSet::new();
        if let Ok(re) = regex::Regex::new(r"\b(?:struct|enum|union|trait|type|mod)\s+(\w+)") {
            names.extend(re.captures_iter(&top).map(|c| c[1].to_owned()));
        }
        // A `use` names what it imports among its words (a group is blanked in `top`, so read the statement).
        if let (Ok(uses), Ok(word)) = (regex::Regex::new(r"\buse\b"), regex::Regex::new(r"\w+")) {
            for m in uses.find_iter(&top) {
                let rest = &existing[m.end()..];
                let statement = &rest[..rest.find(';').unwrap_or(rest.len())];
                names.extend(word.find_iter(statement).map(|w| w.as_str().to_owned()));
            }
        }
        names
    }

    fn name_error(&self, name: &str, defined: &HashSet<String>) -> Option<&'static str> {
        if !valid_type_name(name) {
            return Some("Not a valid Rust type name");
        }
        if RESERVED.contains(&name) {
            return Some("Clashes with a type the generated code uses");
        }
        defined.contains(name).then_some("Already defined in this file")
    }

    fn render(&self, tree: &Tree, names: &[String], option: bool) -> String {
        let serde = option && self.serde;
        let derive = if serde {
            "#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]"
        } else {
            "#[derive(Debug, Clone)]"
        };
        let mut structs = Vec::new();
        for i in order(tree) {
            let fields = &tree.objects[i].fields;
            let mut s = format!("{derive}\npub struct {}", names[i]);
            if fields.is_empty() {
                s.push_str(" {}\n");
            } else {
                s.push_str(" {\n");
                let idents = idents(fields.iter().map(|f| f.key.as_str()));
                for (f, ident) in fields.iter().zip(&idents) {
                    if serde && ident.strip_prefix("r#").unwrap_or(ident) != f.key {
                        s.push_str(&format!("    #[serde(rename = {:?})]\n", f.key));
                    }
                    s.push_str(&format!("    pub {ident}: {},\n", self.field_ty(f, names)));
                }
                s.push_str("}\n");
            }
            structs.push(s);
        }
        structs.join("\n")
    }
}

fn valid_type_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name != "_"
        && !KEYWORDS.contains(&name)
        && !["self", "Self", "super", "crate"].contains(&name)
}

fn snake(key: &str) -> String {
    let cs: Vec<char> = key.chars().collect();
    let mut out = String::new();
    for (i, &c) in cs.iter().enumerate() {
        if !c.is_ascii_alphanumeric() {
            if !out.ends_with('_') {
                out.push('_');
            }
        } else if c.is_ascii_uppercase() {
            let prev = i.checked_sub(1).map(|p| cs[p]);
            let next = cs.get(i + 1);
            let word = prev.is_some_and(|p| {
                p.is_ascii_lowercase()
                    || p.is_ascii_digit()
                    || (p.is_ascii_uppercase() && next.is_some_and(|n| n.is_ascii_lowercase()))
            });
            if word && !out.ends_with('_') {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    if out.chars().all(|c| c == '_') {
        out = "field".into();
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert_str(0, "field_");
    }
    out
}

/// The field identifier of each key, in order: snake_case, a numeric suffix where two keys give the same one
/// (after the raw or underscore form is applied), raw for a keyword and a trailing underscore for the few that
/// cannot be raw.
fn idents<'a>(keys: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut taken: HashSet<String> = HashSet::new();
    keys.map(|key| {
        let base = snake(key);
        let mut n = 1;
        loop {
            let name = if n == 1 { base.clone() } else { format!("{base}_{n}") };
            let ident = match name.as_str() {
                "self" | "super" | "crate" => format!("{name}_"),
                k if KEYWORDS.contains(&k) => format!("r#{k}"),
                _ => name,
            };
            if taken.insert(ident.clone()) {
                return ident;
            }
            n += 1;
        }
    })
    .collect()
}

fn read_manifest(dir: &Path) -> Option<toml::Table> {
    std::fs::read_to_string(dir.join("Cargo.toml")).ok()?.parse().ok()
}

fn derives(dep: &toml::Value) -> bool {
    dep.get("features").and_then(|f| f.as_array()).is_some_and(|f| f.iter().any(|f| f.as_str() == Some("derive")))
}

/// `(serde with derive, serde_json, serde only as an optional dependency)` among the dependencies of the crate that
/// owns `file`; the dev-dependencies count for a test, an example or a benchmark.
fn crate_support(file: &Path) -> Option<(bool, bool, bool)> {
    let (dir, doc) = file.ancestors().skip(1).find_map(|dir| {
        let doc = read_manifest(dir)?;
        doc.contains_key("package").then_some((dir, doc))
    })?;
    let dev = file
        .strip_prefix(dir)
        .ok()
        .and_then(|p| p.components().next())
        .is_some_and(|c| ["tests", "examples", "benches"].iter().any(|d| c.as_os_str() == *d));
    let tables: Vec<&toml::Table> = ["dependencies", "dev-dependencies"]
        .iter()
        .take(if dev { 2 } else { 1 })
        .filter_map(|t| doc.get(*t)?.as_table())
        .collect();
    let serde: Vec<&toml::Value> = tables
        .iter()
        .filter_map(|t| t.get("serde"))
        .filter(|dep| {
            derives(dep)
                || (dep.get("workspace").and_then(|w| w.as_bool()) == Some(true)
                    && dir
                        .ancestors()
                        .find_map(|d| read_manifest(d)?.get("workspace")?.get("dependencies")?.get("serde").cloned())
                        .is_some_and(|w| derives(&w)))
        })
        .collect();
    let optional = |dep: &&toml::Value| dep.get("optional").and_then(|o| o.as_bool()) == Some(true);
    Some((
        !serde.is_empty(),
        tables.iter().any(|t| t.get("serde_json").is_some_and(|dep| !optional(&dep))),
        !serde.is_empty() && serde.iter().all(optional),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jsontypes::parse;

    const SAMPLE: &str = r#"{
        "id": 1, "type": "user", "self": true, "user-name": "a", "userName": "b", "Content-Type": "x",
        "profile": {"name": "Ann", "age": 30.5},
        "items": [{"sku": "a", "price": 1.5, "tags": []}, {"sku": "b", "note": null}, {"sku": "c", "note": "x"}],
        "nothing": null, "": 1, "9lives": 2, "big": 123456789012345678901234567890
    }"#;

    fn generated(json: &str, rust: &Rust, option: bool) -> String {
        let tree = parse(json).unwrap();
        let names: Vec<String> = tree.objects.iter().map(|o| o.name.clone()).collect();
        rust.render(&tree, &names, option)
    }

    #[test]
    fn the_fixture_gives_valid_rust_with_the_renames_serde_needs() {
        let code = generated(SAMPLE, &Rust::new(true, true), true);
        syn::parse_file(&code).unwrap_or_else(|e| panic!("{e}\n{code}"));
        for line in [
            "#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]\npub struct Root {",
            "    pub id: i64,",
            "    pub r#type: String,",
            "    #[serde(rename = \"self\")]\n    pub self_: bool,",
            "    #[serde(rename = \"user-name\")]\n    pub user_name: String,",
            "    #[serde(rename = \"userName\")]\n    pub user_name_2: String,",
            "    #[serde(rename = \"Content-Type\")]\n    pub content_type: String,",
            "    pub profile: Profile,",
            "    pub items: Vec<Item>,",
            "    pub nothing: serde_json::Value,",
            "    #[serde(rename = \"\")]\n    pub field: i64,",
            "    #[serde(rename = \"9lives\")]\n    pub field_9lives: i64,",
            "    pub big: i128,",
            "pub struct Item {",
            "    pub price: Option<f64>,",
            "    pub tags: Option<Vec<serde_json::Value>>,",
            "    pub note: Option<String>,",
        ] {
            assert!(code.contains(line), "{line}\n{code}");
        }
        assert!(!code.contains("rename = \"type\""), "{code}");
        assert!(code.find("struct Root") < code.find("struct Profile"));
    }

    #[test]
    fn without_serde_there_are_no_attributes_and_the_guess_is_a_string() {
        let code = generated(SAMPLE, &Rust::new(false, false), true);
        syn::parse_file(&code).unwrap_or_else(|e| panic!("{e}\n{code}"));
        assert!(code.contains("#[derive(Debug, Clone)]") && !code.contains("serde"), "{code}");
        assert!(
            code.contains("pub nothing: Option<String>,") && code.contains("pub tags: Option<Vec<String>>,"),
            "{code}"
        );
        let off = generated(SAMPLE, &Rust::new(true, true), false);
        assert!(!off.contains("serde::") && !off.contains("#[serde"), "{off}");
    }

    #[test]
    fn identifiers_follow_the_rules() {
        let keys = ["userID", "HTTPServer", "type", "crate", "super", "_id", "a b", "---", "a__b", "async", "x", "X"];
        let got = idents(keys.into_iter());
        assert_eq!(
            got,
            [
                "user_id",
                "http_server",
                "r#type",
                "crate_",
                "super_",
                "_id",
                "a_b",
                "field",
                "a_b_2",
                "r#async",
                "x",
                "x_2"
            ]
        );
    }

    #[test]
    fn type_names_are_checked_against_the_language_and_the_file() {
        let rust = Rust::new(true, false);
        let file = "use x::{Imported, other as Renamed};\npub struct Taken {}\nenum Other { A }\nfn Fn2() {}\n\
                    // struct Commented;\nimpl Taken { type Item = u8; }\nmod m { struct Inner; }\nconst S: &str = \"struct Quoted;\";\n";
        let defined = rust.defined(file);
        let check = |n: &str| rust.name_error(n, &defined);
        assert_eq!(check("Fine"), None);
        for free in ["Item", "Inner", "Commented", "Quoted", "Fn2"] {
            assert_eq!(check(free), None, "{free}");
        }
        for taken in ["Taken", "Other", "m", "Imported", "Renamed"] {
            assert_eq!(check(taken), Some("Already defined in this file"), "{taken}");
        }
        for reserved in
            ["String", "Vec", "Option", "Result", "Box", "Some", "None", "Ok", "Err", "Default", "Iterator", "serde"]
        {
            assert_eq!(check(reserved), Some("Clashes with a type the generated code uses"), "{reserved}");
        }
        for bad in ["", "9a", "a-b", "type", "Self", "_", "a b"] {
            assert_eq!(check(bad), Some("Not a valid Rust type name"), "{bad:?}");
        }
    }

    #[test]
    fn field_identifiers_are_unique_in_their_final_form() {
        assert_eq!(idents(["self", "self_", "self"].into_iter()), ["self_", "self__2", "self_2"]);
        assert_eq!(
            idents(["crate", "crate_", "type", "r#type"].into_iter()),
            ["crate_", "crate__2", "r#type", "r_type"]
        );
    }

    fn write(dir: &Path, name: &str, text: &str) {
        std::fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
    }

    #[test]
    fn names_defined_after_a_byte_or_c_raw_string_are_found() {
        let text = "const A: &[u8] = br\"\\\";\nstruct One;\nconst B: &CStr = cr#\"}\"#;\nstruct Two;\n";
        let names = Rust::new(true, true).defined(text);
        assert!(names.contains("One") && names.contains("Two"), "{names:?}");
    }

    #[test]
    fn the_crate_decides_what_serde_offers() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let lib = |name: &str| d.join(name).join("src/lib.rs");
        write(
            d,
            "Cargo.toml",
            "[workspace]\nmembers = [\"a\", \"b\", \"c\", \"d\", \"e\", \"f\", \"g\"]\n[workspace.dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\nserde_json = \"1\"\n",
        );
        write(
            d,
            "a/Cargo.toml",
            "[package]\nname = \"a\"\n[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\nserde_json = \"1\"\n",
        );
        write(d, "b/Cargo.toml", "[package]\nname = \"b\"\n[dependencies]\nserde = { workspace = true }\n");
        write(d, "c/Cargo.toml", "[package]\nname = \"c\"\n[dependencies]\nserde = \"1\"\n");
        write(d, "d/Cargo.toml", "[package]\nname = \"d\"\n");
        write(
            d,
            "e/Cargo.toml",
            "[package]\nname = \"e\"\n[dependencies.serde]\nversion = \"1\"\nfeatures = [\"derive\"]\n",
        );
        assert_eq!(crate_support(&lib("a")), Some((true, true, false)));
        assert_eq!(crate_support(&lib("b")), Some((true, false, false)));
        assert_eq!(crate_support(&lib("c")), Some((false, false, false)));
        assert_eq!(crate_support(&lib("d")), Some((false, false, false)));
        assert_eq!(crate_support(&lib("e")), Some((true, false, false)));
        write(
            d,
            "f/Cargo.toml",
            "[package]\nname = \"f\"\n[dependencies]\nserde = { version = \"1\", features = [\"derive\"], optional = true }\n",
        );
        write(
            d,
            "g/Cargo.toml",
            "[package]\nname = \"g\"\n[dev-dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\nserde_json = \"1\"\n",
        );
        write(
            d,
            "h/Cargo.toml",
            "[package]\nname = \"h\"\n[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\nserde_json = { version = \"1\", optional = true }\n",
        );
        assert_eq!(crate_support(&lib("h")), Some((true, false, false)), "an optional serde_json is not there");
        assert_eq!(crate_support(&lib("f")), Some((true, false, true)));
        assert!(!Rust::for_file(&lib("f")).option_default() && Rust::for_file(&lib("a")).option_default());
        assert_eq!(Rust::for_file(&lib("f")).option().unwrap().disabled, None);
        assert_eq!(crate_support(&lib("g")), Some((false, false, false)), "dev-dependencies are not for src");
        for dir in ["tests", "examples", "benches"] {
            assert_eq!(crate_support(&d.join("g").join(dir).join("t.rs")), Some((true, true, false)), "{dir}");
        }
        assert_eq!(crate_support(&d.join("x/y.rs")), None, "the workspace manifest has no [package]");
        assert_eq!(Rust::for_file(&lib("c")).option().unwrap().disabled, Some(NO_SERDE));
        assert_eq!(Rust::for_file(&d.join("x/y.rs")).option().unwrap().disabled, Some(NO_CRATE));
        assert_eq!(Rust::for_file(&lib("a")).option().unwrap().disabled, None);
    }
}
