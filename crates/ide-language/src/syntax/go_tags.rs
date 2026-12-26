//! GoLand's Change field name style in tags: the names a struct's field tags give under the key at the caret
//! (`json:"user_id"`) as `userId`, `UserId`, `user_id` or `user-id`.

use super::rewrites::{Edit, Intention, all_children, ancestors, rewrite, sides};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::{Node, Tree};

/// Keys whose value starts with a name; others hold rules or types (`validate:"required"`).
const NAME_KEYS: &str = " json yaml xml toml bson cbor msgpack codec csv ini hcl plist avro parquet db dynamodbav \
    firestore datastore bigquery spanner ch redis form query schema url uri path param header env mapstructure koanf ";

#[derive(Clone, Copy)]
enum Style {
    Camel,
    Pascal,
    Snake,
    Kebab,
}

const STYLES: [(Style, &str); 4] = [
    (Style::Camel, "camelCase"),
    (Style::Pascal, "PascalCase"),
    (Style::Snake, "snake_case"),
    (Style::Kebab, "kebab-case"),
];

static PAIR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^ *([^\p{Cc} ":]+):"((?:[^"\\]|\\(?s:.))*)""#).expect("a fixed pattern"));
/// Options of a tag without a name that leave the field its default one (unlike `,inline` or `,chardata`).
static NAMED_BY_DEFAULT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:,(?:omitempty|omitzero|string|attr))*$").expect("a fixed pattern"));

/// A `key:"name,option"` pair of a raw string tag.
struct TagPair<'t> {
    key: &'t str,
    range: Range<usize>,
    name: &'t str,
    name_at: usize,
    options: &'t str,
}

/// The pairs of the raw tag literal at `range`, read like `reflect.StructTag`: up to the first malformed one.
fn tag_pairs(text: &str, range: Range<usize>) -> Vec<TagPair<'_>> {
    let mut out = Vec::new();
    let mut at = range.start + 1;
    while let Some(m) = PAIR.captures(&text[at..range.end]) {
        let (key, value) = (m.get(1).expect("a key"), m.get(2).expect("a value"));
        let name = value.as_str().split(',').next().unwrap_or_default();
        let end = at + m.get(0).expect("a match").end();
        out.push(TagPair {
            key: key.as_str(),
            range: at + key.start()..end,
            name,
            name_at: at + value.start(),
            options: &value.as_str()[name.len()..],
        });
        at = end;
    }
    out
}

fn tag_of(field: Node) -> Option<Node> {
    field.child_by_field_name("tag")
}

/// The names under the tag key at `at` in its whole struct and what encoders call the fields without one.
fn names_at<'t>(tree: &Tree, text: &'t str, at: usize) -> Option<(Vec<TagPair<'t>>, HashSet<String>)> {
    'side: for node in sides(tree, at) {
        let Some(field) = ancestors(node).find(|n| n.kind() == "field_declaration") else { continue };
        let Some(tag) = tag_of(field).filter(|t| t.start_byte() <= at && at <= t.end_byte()) else { continue };
        let Some(body) = field.parent().filter(|p| p.kind() == "field_declaration_list") else { continue };
        let Some(pair) = tag_pairs(text, tag.byte_range())
            .into_iter()
            .find(|p| p.range.start <= at && at <= p.range.end && NAME_KEYS.contains(&format!(" {} ", p.key)))
        else {
            continue;
        };
        // Of an unfinished struct some fields would be left behind.
        if ancestors(body).any(|n| n.kind() == "field_declaration_list" && n.has_error() || n.is_error()) {
            continue;
        }
        let (mut names, mut implicit) = (Vec::new(), HashSet::new());
        for field in all_children(body).into_iter().filter(|n| n.kind() == "field_declaration") {
            let tag = tag_of(field);
            // A "json:\"name\"" tag can't be rewritten here, and leaving it out would split the struct's style.
            if tag.is_some_and(|t| t.kind() != "raw_string_literal") {
                return None;
            }
            // Go reads the first of two pairs with one key.
            let own = tag.and_then(|t| tag_pairs(text, t.byte_range()).into_iter().find(|p| p.key == pair.key));
            let named = own.as_ref().is_some_and(|p| !p.name.is_empty() || !NAMED_BY_DEFAULT.is_match(p.options));
            names.extend(own);
            if named {
                continue;
            }
            let mut cursor = field.walk();
            for name in field.children_by_field_name("name", &mut cursor).map(|n| &text[n.byte_range()]) {
                // Encoders skip unexported fields; those of YAML and BSON lower the names.
                if name.chars().next().is_some_and(char::is_uppercase) {
                    let lower = matches!(pair.key, "yaml" | "bson");
                    implicit.insert(if lower { name.to_lowercase() } else { name.to_owned() });
                }
            }
        }
        if !names.iter().any(|p| p.range.start == pair.range.start) {
            continue 'side;
        }
        return Some((names, implicit));
    }
    None
}

/// The words of an identifier: split at `_`, `-` and changes of case (`HTTPServer` is `HTTP`, `Server`).
fn words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut words = vec![String::new()];
    for (i, &c) in chars.iter().enumerate() {
        if matches!(c, '_' | '-') {
            words.push(String::new());
            continue;
        }
        let before = i.checked_sub(1).map(|b| chars[b]);
        let next_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
        let starts = c.is_uppercase() && before.is_some_and(|b| !b.is_uppercase() || next_lower);
        if starts {
            words.push(String::new());
        }
        words.last_mut().expect("a word").push(c);
    }
    words.retain(|w| !w.is_empty());
    words
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect())
}

/// `name` in `style`, keeping `_` around it (`_id`). Paths, `-` and names like `@type` stay as they are.
fn restyled(name: &str, style: Style) -> String {
    let outer = ['_', '-'];
    let core = name.trim_matches(outer);
    if core.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || outer.contains(&c)) {
        return name.to_owned();
    }
    let at = name.len() - name.trim_start_matches(outer).len();
    let words = words(core);
    let lower = |separator| words.iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join(separator);
    let styled = match style {
        Style::Snake => lower("_"),
        Style::Kebab => lower("-"),
        Style::Pascal => words.iter().map(|w| capitalized(w)).collect(),
        Style::Camel => {
            words.iter().enumerate().map(|(i, w)| if i == 0 { w.to_lowercase() } else { capitalized(w) }).collect()
        }
    };
    format!("{}{styled}{}", &name[..at], &name[at + core.len()..])
}

/// The edits that write `names` in `style`; `None` when nothing changes or two fields would get one name.
fn changes(names: &[TagPair], implicit: &HashSet<String>, style: Style) -> Option<Vec<Edit>> {
    let mut written = HashMap::new();
    let mut edits = Vec::new();
    for pair in names.iter().filter(|p| !p.name.is_empty()) {
        let next = restyled(pair.name, style);
        if *written.entry(next.clone()).or_insert(pair.name) != pair.name {
            return None;
        }
        if next == pair.name {
            continue;
        }
        if implicit.contains(&next) {
            return None;
        }
        edits.push((pair.name_at..pair.name_at + pair.name.len(), next));
    }
    (!edits.is_empty()).then_some(edits)
}

pub(super) fn rewrites(tree: &Tree, text: &str, at: usize) -> Vec<Intention> {
    let Some((names, implicit)) = names_at(tree, text, at) else { return Vec::new() };
    STYLES
        .into_iter()
        .filter_map(|(style, label)| {
            let edits = changes(&names, &implicit, style)?;
            Some(rewrite(format!("Change field name style in tags to '{label}'"), edits, at))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use crate::{IntentionStyle, LanguageId, Syntax};

    /// The source with the tags at `|` in `style`, or `None` when it isn't offered.
    fn changed(source: &str, style: &str) -> Option<String> {
        let at = source.find('|').unwrap();
        let text = source.replacen('|', "", 1);
        let found = Syntax::new().intentions(&LanguageId::new("go"), &text, at..at, &IntentionStyle::default());
        let title = format!("Change field name style in tags to '{style}'");
        let found = found.into_iter().find(|i| i.title == title)?;
        let mut out = text;
        for (range, new) in found.edits.into_iter().rev() {
            out.replace_range(range, &new);
        }
        Some(out)
    }

    fn fields(fields: &[&str]) -> String {
        let lines: String = fields.iter().map(|f| format!("\t{f}\n")).collect();
        format!("package a\n\ntype T struct {{\n{lines}}}\n")
    }

    #[track_caller]
    fn camel(before: &[&str], after: Option<&[&str]>) {
        assert_eq!(changed(&fields(before), "camelCase"), after.map(fields), "{before:?}");
    }

    #[track_caller]
    fn pascal(before: &[&str], after: Option<&[&str]>) {
        assert_eq!(changed(&fields(before), "PascalCase"), after.map(fields), "{before:?}");
    }

    #[test]
    fn every_field_of_the_struct_takes_the_style() {
        let source = fields(&[
            r#"UserID int `json:"user|_id,omitempty" db:"user_id"`"#,
            r#"First string `db:"f" json:"first_name"`"#,
        ]);
        for (style, id, first) in [
            ("camelCase", "userId", "firstName"),
            ("PascalCase", "UserId", "FirstName"),
            ("kebab-case", "user-id", "first-name"),
        ] {
            let expected = fields(&[
                &format!(r#"UserID int `json:"{id},omitempty" db:"user_id"`"#),
                &format!(r#"First string `db:"f" json:"{first}"`"#),
            ]);
            assert_eq!(changed(&source, style), Some(expected));
        }
        assert_eq!(changed(&source, "snake_case"), None);
    }

    #[test]
    fn offered_from_the_key_to_the_closing_quote() {
        for tag in [r#"`|json:"a_b" db:"c"`"#, r#"`js|on:"a_b" db:"c"`"#, r#"`json:"a_b"| db:"c"`"#] {
            camel(&[&format!("A int {tag}")], Some(&[r#"A int `json:"aB" db:"c"`"#]));
        }
        for field in [r#"|A int `json:"a_b"`"#, r#"A int `json:"a_b"  | db:"c"`"#, r#"A int `json:"a_b"` // |x"#] {
            camel(&[field], None);
        }
    }

    #[test]
    fn other_keys_options_paths_and_prefixed_names_stay() {
        pascal(&[r#"A int `validate:"requi|red"`"#], None);
        pascal(&[r#"A int `json:"|-"`"#, r#"B int `json:",omitempty"`"#], None);
        camel(
            &[r#"A int `xml:"a_b>c|_d"`"#, r#"B int `xml:"b_c,attr"`"#],
            Some(&[r#"A int `xml:"a_b>c_d"`"#, r#"B int `xml:"bC,attr"`"#]),
        );
        camel(
            &[r#"A int `json:"@at_time"`"#, r#"ID int `bson:"_id" json:"i|_d"`"#],
            Some(&[r#"A int `json:"@at_time"`"#, r#"ID int `bson:"_id" json:"iD"`"#]),
        );
        camel(
            &[r#"ID int `bson:"_|id"`"#, r#"At int `bson:"_created_at"`"#],
            Some(&[r#"ID int `bson:"_id"`"#, r#"At int `bson:"_createdAt"`"#]),
        );
    }

    #[test]
    fn only_the_struct_of_the_caret_and_all_its_kinds_of_fields() {
        let nested = |outer: &str, inner: &str| {
            fields(&[&format!("A struct {{\n\t\tB int `json:\"{inner}\"`\n\t}} `json:\"{outer}\"`")])
        };
        assert_eq!(changed(&nested("a_|b", "c_d"), "camelCase"), Some(nested("aB", "c_d")));
        assert_eq!(changed(&nested("a_b", "c_|d"), "camelCase"), Some(nested("a_b", "cD")));
        camel(
            &[
                r#"*pkg.Base[int] `json:"the_base"`"#,
                r#"X, Y atomic.Pointer[T] `json:"x|_y"`"#,
                r#"F func(a int) (b string, err error) `json:"on_done"`"#,
                r#"M map[string][]*T `json:"by_name"` // note"#,
                r#"C <-chan [4]int `json:"the_chan"`"#,
            ],
            Some(&[
                r#"*pkg.Base[int] `json:"theBase"`"#,
                r#"X, Y atomic.Pointer[T] `json:"xY"`"#,
                r#"F func(a int) (b string, err error) `json:"onDone"`"#,
                r#"M map[string][]*T `json:"byName"` // note"#,
                r#"C <-chan [4]int `json:"theChan"`"#,
            ]),
        );
    }

    #[test]
    fn two_fields_never_get_one_name() {
        let user = r#"A int `json:"user_|id"`"#;
        camel(&[user, r#"B int `json:"userId"`"#], None);
        camel(&[user, r#"B int `json:"userId"`"#, r#"C int `json:"Title"`"#, "Title string"], None);
        camel(&[r#"A int `yaml:"Na|me"`"#, "Name string"], None);
        camel(&[r#"A int `json:"Na|me"`"#, "Name string"], Some(&[r#"A int `json:"name"`"#, "Name string"]));
        camel(&[r#"URL int `json:"U|RL"`"#, "url int"], Some(&[r#"URL int `json:"url"`"#, "url int"]));
        // The names were the same before.
        camel(
            &[r#"A int `xml:"a_|b,attr"`"#, r#"B int `xml:"a_b"`"#],
            Some(&[r#"A int `xml:"aB,attr"`"#, r#"B int `xml:"aB"`"#]),
        );
        pascal(&[r#"A int `json:"na|me"`"#, "Name string"], None);
        pascal(&[r#"A int `json:"na|me"`"#, r#"Name string `json:",omitempty"`"#], None);
        pascal(
            &[r#"A int `xml:"va|lue,attr"`"#, r#"Value string `xml:",chardata"`"#],
            Some(&[r#"A int `xml:"Value,attr"`"#, r#"Value string `xml:",chardata"`"#]),
        );
        // Go reads the first of two pairs with one key.
        camel(&[r#"A int `json:"user_id" json:"x|_y"`"#], None);
        camel(&[r#"A int `json:"user|_id" json:"x_y"`"#], Some(&[r#"A int `json:"userId" json:"x_y"`"#]));
    }

    #[test]
    fn nothing_where_fields_would_be_left_behind() {
        let user = r#"A int `json:"user_|id"`"#;
        camel(&[user, r#"B int `json:"first_name""#, r#"C int `json:"last_name"`"#, "D int"], None);
        camel(&[user, r#"B int "json:\"first_name\"""#], None);
        camel(&["X struct {", user, r#"B int `json:"outer_name"`"#], None);
        camel(&[r#"A int `json: "a_|b"`"#], None);
        for source in
            ["package a\n\ntype T struct {\n\tA int `json:\"a_|b\"`\n", "package a\n\nvar s = `json:\"a_|b\"`\n"]
        {
            assert_eq!(changed(source, "camelCase"), None);
        }
    }
}
