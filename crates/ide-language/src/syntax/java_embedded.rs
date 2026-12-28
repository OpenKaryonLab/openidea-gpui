//! The languages inside Java annotation strings, as IntelliJ IDEA's Spring support injects them: JPQL (SQL with
//! `nativeQuery = true`) in Spring Data JPA's `@Query`, SpEL in `@PreAuthorize`, `@Cacheable(key = …)` and the like,
//! SpEL `#{…}` with property placeholders `${…}` in `@Value` and `@ConditionalOnExpression`, and SQL in MyBatis's
//! `@Select`, `@Insert`, `@Update` and `@Delete`.
//!
//! An annotation counts only by its class: written fully qualified, or by a simple name the file imports (the class
//! itself or its package with `.*`), so a project's own `@Query` stays a plain string. Escape sequences stay outside the
//! embedded text and keep the string's colours.

use super::highlight::SyntaxHighlightKind as K;
use crate::{LanguageId, Syntax};
use std::ops::Range;
use tree_sitter::Node;

#[derive(Clone, Copy, PartialEq)]
enum Embedded {
    /// JPQL, or SQL with `nativeQuery = true`.
    Query,
    Sql,
    Spel,
    SpelTemplate,
}

/// The language of `attribute` of the annotation class `class`.
fn embedded(class: &str, attribute: &str) -> Option<Embedded> {
    use Embedded::{Query, Spel, SpelTemplate, Sql};
    let (package, name) = class.rsplit_once('.')?;
    let value = attribute == "value";
    match (package, name) {
        ("org.springframework.data.jpa.repository", "Query") if value || attribute == "countQuery" => Some(Query),
        ("org.springframework.beans.factory.annotation", "Value")
        | ("org.springframework.boot.autoconfigure.condition", "ConditionalOnExpression")
            if value =>
        {
            Some(SpelTemplate)
        }
        (
            "org.springframework.security.access.prepost",
            "PreAuthorize" | "PostAuthorize" | "PreFilter" | "PostFilter",
        ) if value => Some(Spel),
        ("org.springframework.cache.annotation", "Cacheable" | "CachePut" | "CacheEvict")
            if matches!(attribute, "key" | "condition" | "unless") =>
        {
            Some(Spel)
        }
        ("org.apache.ibatis.annotations", "Select" | "Insert" | "Update" | "Delete") if value => Some(Sql),
        _ => None,
    }
}

const PACKAGES: &[&str] = &["org.springframework.", "org.apache.ibatis."];

type Tokens = Vec<(Range<usize>, K)>;

impl Syntax {
    /// The pieces of the languages inside the annotation strings of a Java file, by bytes, in order; none spans lines.
    /// Pieces that look like a Java string (their own string literals) are left out.
    pub fn java_embedded(&self, text: &str) -> Tokens {
        if !PACKAGES.iter().any(|p| text.contains(p)) {
            return Vec::new();
        }
        let tokens = self.analyze(&LanguageId::new("java"), text, |_, tree, text| {
            let root = tree.root_node();
            let imports = imports(root, text);
            let (mut out, mut cursor) = (Vec::new(), root.walk());
            loop {
                let node = cursor.node();
                if node.kind() == "annotation" {
                    annotation(node, &imports, text, &mut out);
                }
                // Annotations nest in one another's arguments (`@Caching(evict = @CacheEvict(…))`).
                if cursor.goto_first_child() {
                    continue;
                }
                while !cursor.goto_next_sibling() {
                    if !cursor.goto_parent() {
                        return Some(out);
                    }
                }
            }
        });
        tokens.unwrap_or_default()
    }
}

fn name_of(node: Node, text: &str) -> String {
    text[node.byte_range()].split_whitespace().collect()
}

/// The imported names, with `.*` for a package.
fn imports(root: Node, text: &str) -> Vec<String> {
    let mut cursor = root.walk();
    root.named_children(&mut cursor)
        .filter(|n| n.kind() == "import_declaration")
        .filter_map(|n| {
            let mut cursor = n.walk();
            let children: Vec<Node> = n.children(&mut cursor).collect();
            if children.iter().any(|c| c.kind() == "static") {
                return None;
            }
            let name = name_of(*children.iter().find(|c| c.kind() == "scoped_identifier")?, text);
            Some(if children.iter().any(|c| c.kind() == "asterisk") { format!("{name}.*") } else { name })
        })
        .collect()
}

fn annotation(node: Node, imports: &[String], text: &str, out: &mut Tokens) {
    let (Some(name), Some(arguments)) = (node.child_by_field_name("name"), node.child_by_field_name("arguments"))
    else {
        return;
    };
    let name = name_of(name, text);
    let mut cursor = arguments.walk();
    let arguments: Vec<Node> = arguments.named_children(&mut cursor).collect();
    fn pair<'t>(n: &Node<'t>, text: &str) -> Option<(String, Node<'t>)> {
        Some((name_of(n.child_by_field_name("key")?, text), n.child_by_field_name("value")?))
    }
    let classes = || -> Vec<String> {
        if name.contains('.') {
            return vec![name.clone()];
        }
        let own = imports.iter().find(|i| i.rsplit_once('.').is_some_and(|(_, last)| last == name));
        own.map_or_else(
            || imports.iter().filter_map(|i| Some(format!("{}.{name}", i.strip_suffix(".*")?))).collect(),
            |own| vec![own.clone()],
        )
    };
    let classes = classes();
    for argument in &arguments {
        // `@Ann("…")` is short for the `value` attribute.
        let (attribute, value) = match argument.kind() {
            "element_value_pair" => match pair(argument, text) {
                Some(found) => found,
                None => continue,
            },
            _ => ("value".to_owned(), *argument),
        };
        let Some(language) = classes.iter().find_map(|c| embedded(c, &attribute)) else { continue };
        let mut parts = Vec::new();
        literals(value, &mut parts);
        let joined: String = parts.iter().map(|r| &text[r.clone()]).collect();
        let tokens = match language {
            Embedded::Query => {
                let native = arguments.iter().filter_map(|n| pair(n, text));
                let native = native.into_iter().any(|(key, v)| key == "nativeQuery" && &text[v.byte_range()] == "true");
                sql(&joined, if native { SQL_KEYWORDS } else { JPQL_KEYWORDS })
            }
            // Dynamic SQL in XML.
            Embedded::Sql if joined.trim_start().starts_with("<script>") => continue,
            Embedded::Sql => sql(&joined, SQL_KEYWORDS),
            Embedded::Spel => spel(&joined, false),
            Embedded::SpelTemplate => spel(&joined, true),
        };
        place(&tokens, &parts, text, out);
    }
}

/// The text of the string literals of an attribute value without quotes and escape sequences: one literal, several
/// joined with `+`, or an array of parts.
fn literals(value: Node, out: &mut Vec<Range<usize>>) {
    match value.kind() {
        "string_literal" => {
            let mut cursor = value.walk();
            let fragments = value
                .children(&mut cursor)
                .filter(|c| matches!(c.kind(), "string_fragment" | "multiline_string_fragment"));
            out.extend(fragments.map(|c| c.byte_range()));
        }
        "binary_expression" | "parenthesized_expression" | "element_value_array_initializer" => {
            let mut cursor = value.walk();
            for child in value.named_children(&mut cursor) {
                literals(child, out);
            }
        }
        _ => {}
    }
}

/// `tokens` of the joined `parts` at their places in `text`, cut where a part or a line ends.
fn place(tokens: &Tokens, parts: &[Range<usize>], text: &str, out: &mut Tokens) {
    let mut start = 0;
    for part in parts {
        let end = start + part.len();
        let first = tokens.partition_point(|(r, _)| r.end <= start);
        for (r, kind) in tokens[first..].iter().take_while(|(r, _)| r.start < end) {
            let mut at = part.start + r.start.max(start) - start;
            let to = part.start + r.end.min(end) - start;
            for line in text[at..to].split_inclusive('\n') {
                let shown = line.trim_end_matches(['\n', '\r']).len();
                if shown > 0 {
                    out.push((at..at + shown, *kind));
                }
                at += line.len();
            }
        }
        start = end;
    }
}

const SQL_KEYWORDS: &str = " add all alter and any as asc between by case cast collate column commit constraint \
    create cross current_date current_time current_timestamp current_user database declare default delete desc distinct \
    drop else end escape except exists false fetch filter first following for foreign from full function grant group \
    having if ignore ilike in index inner insert intersect interval into is join key lateral left like limit lock \
    materialized merge natural next not null nulls of offset on only or order outer over partition preceding primary \
    procedure range recursive references replace returning revoke right rollback row rows select set some table then \
    to trigger true truncate unbounded union unique update user using values view when where window with bigint binary \
    bit blob boolean char character clob date decimal double float int integer json numeric real smallint text time \
    timestamp tinyint uuid varchar ";

/// JPQL and HQL: names of entities such as `User` are no keywords, unlike in SQL.
const JPQL_KEYWORDS: &str = " select from where and or not as join left right inner outer full cross fetch on with \
    distinct order by group having asc desc nulls first last in like escape between is null empty member of exists all \
    any some case when then else end new update set delete insert into union intersect except true false count sum avg \
    min max upper lower trim leading trailing both length locate abs sqrt mod size index key value entry treat type \
    coalesce nullif concat substring cast extract function current_date current_time current_timestamp object limit \
    offset ";

/// Reads `text` a token at a time.
struct Scan<'a> {
    text: &'a str,
    at: usize,
    out: Tokens,
}

impl<'a> Scan<'a> {
    fn new(text: &'a str) -> Self {
        Self { text, at: 0, out: Vec::new() }
    }

    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    /// How many bytes from `skip` on hold characters `take` accepts.
    fn run(&self, skip: usize, take: impl Fn(char) -> bool) -> usize {
        let rest = self.rest().get(skip..).unwrap_or_default();
        skip + rest.find(|c| !take(c)).unwrap_or(rest.len())
    }

    fn step(&mut self, len: usize, kind: Option<K>) {
        if let Some(kind) = kind.filter(|_| len > 0) {
            self.out.push((self.at..self.at + len, kind));
        }
        self.at += len;
    }

    /// The length of a literal in `quote`s, in which a doubled one stands for itself.
    fn quoted(&self, quote: char) -> usize {
        let mut chars = self.rest().char_indices().skip(1).peekable();
        while let Some((at, c)) = chars.next() {
            if c == quote && chars.next_if(|(_, next)| *next == quote).is_none() {
                return at + 1;
            }
        }
        self.rest().len()
    }

    fn number(&self) -> usize {
        let digits = self.run(0, |c| c.is_ascii_digit());
        let fraction =
            self.rest()[digits..].starts_with('.') && self.run(digits + 1, |c| c.is_ascii_digit()) > digits + 1;
        let end = if fraction { self.run(digits + 1, |c| c.is_ascii_digit()) } else { digits };
        self.run(end, |c| c.is_ascii_alphanumeric())
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$')
}

fn sql(text: &str, keywords: &str) -> Tokens {
    let mut s = Scan::new(text);
    while let Some(c) = s.rest().chars().next() {
        let rest = s.rest();
        let (len, kind) = if c.is_whitespace() {
            (s.run(0, char::is_whitespace), None)
        } else if rest.starts_with("--") {
            (rest.find('\n').unwrap_or(rest.len()), Some(K::Comment))
        } else if rest.starts_with("/*") {
            (rest.find("*/").map_or(rest.len(), |end| end + 2), Some(K::Comment))
        } else if rest.starts_with("#{") || rest.starts_with("${") {
            (rest.find('}').map_or(rest.len(), |end| end + 1), Some(K::Attribute))
        } else if c == '\'' {
            (s.quoted(c), None)
        } else if matches!(c, '"' | '`') {
            (s.quoted(c), Some(K::Variable))
        } else if c.is_ascii_digit() {
            (s.number(), Some(K::Number))
        } else if matches!(c, ':' | '?') && s.run(1, is_word) > 1 {
            (s.run(1, is_word), Some(K::Attribute))
        } else if is_word(c) {
            let len = s.run(0, is_word);
            let keyword = keywords.contains(&format!(" {} ", rest[..len].to_ascii_lowercase()));
            let member = text[..s.at].ends_with('.');
            (len, Some(if keyword && !member { K::Keyword } else { K::Variable }))
        } else {
            (c.len_utf8(), Some(K::Operator))
        };
        s.step(len, kind);
    }
    s.out
}

/// An open `#{` or `${`.
struct Frame {
    placeholder: bool,
    /// Past the `:` before a placeholder's default value.
    fallback: bool,
    /// Open `{` of the inline lists and maps of an expression.
    braces: usize,
}

const SPEL_KEYWORDS: &[&str] = &[
    "and",
    "or",
    "not",
    "eq",
    "ne",
    "lt",
    "gt",
    "le",
    "ge",
    "div",
    "mod",
    "instanceof",
    "matches",
    "between",
    "new",
    "T",
];

/// SpEL; with `template`, only inside `#{…}`, and the text around is a string.
fn spel(text: &str, template: bool) -> Tokens {
    let mut s = Scan::new(text);
    let mut stack: Vec<Frame> = Vec::new();
    // After a `.`: a property or method name follows.
    let mut member = false;
    while let Some(c) = s.rest().chars().next() {
        let rest = s.rest();
        if rest.starts_with("#{") || rest.starts_with("${") {
            stack.push(Frame { placeholder: c == '$', fallback: false, braces: 0 });
            s.step(2, Some(K::Attribute));
            continue;
        }
        if c == '}' && stack.last().is_some_and(|f| f.placeholder || f.braces == 0) {
            stack.pop();
            s.step(1, Some(K::Attribute));
            continue;
        }
        match stack.last_mut() {
            None if template => {
                s.step(c.len_utf8(), None);
                continue;
            }
            Some(frame) if frame.placeholder => {
                if !frame.fallback && c == ':' {
                    frame.fallback = true;
                    s.step(1, Some(K::Operator));
                } else if frame.fallback {
                    s.step(c.len_utf8(), None);
                } else {
                    let len = s.run(c.len_utf8(), |c| !matches!(c, ':' | '#' | '$' | '}'));
                    s.step(len, Some(K::Property));
                }
                continue;
            }
            Some(frame) if c == '{' => frame.braces += 1,
            Some(frame) if c == '}' => frame.braces -= 1,
            _ => {}
        }
        let after_dot = std::mem::take(&mut member);
        let (len, kind) = if c.is_whitespace() {
            (s.run(0, char::is_whitespace), None)
        } else if c == '\'' {
            (s.quoted(c), None)
        } else if c.is_ascii_digit() {
            (s.number(), Some(K::Number))
        } else if c == '#' && s.run(1, is_word) > 1 {
            (s.run(1, is_word), Some(K::Variable))
        } else if matches!(c, '@' | '&') && s.run(1, is_word) > 1 {
            (s.run(1, is_word), Some(K::Attribute))
        } else if is_word(c) {
            let len = s.run(0, is_word);
            let word = &rest[..len];
            let kind = if rest[len..].trim_start().starts_with('(') && !(SPEL_KEYWORDS.contains(&word) && !after_dot) {
                K::FunctionCall
            } else if after_dot {
                K::Property
            } else if SPEL_KEYWORDS.contains(&word) || matches!(word, "true" | "false" | "null") {
                K::Keyword
            } else {
                K::Variable
            };
            (len, Some(kind))
        } else {
            member = c == '.' || rest.starts_with("?.");
            (if rest.starts_with("?.") { 2 } else { c.len_utf8() }, Some(K::Operator))
        };
        s.step(len, kind);
    }
    s.out
}

#[cfg(test)]
mod tests {
    use super::*;

    const JPA: &str = "import org.springframework.data.jpa.repository.Query;\n";
    const VALUE: &str = "import org.springframework.beans.factory.annotation.Value;\n";

    fn tokens(text: &str) -> Vec<(&str, K)> {
        let tokens = Syntax::new().java_embedded(text);
        assert!(tokens.windows(2).all(|w| w[0].0.end <= w[1].0.start), "{tokens:?}");
        tokens.into_iter().map(|(r, kind)| (&text[r], kind)).collect()
    }

    fn has(text: &str, expected: &[(&str, K)]) {
        let got = tokens(text);
        for token in expected {
            assert!(got.contains(token), "{token:?} in {got:?}");
        }
    }

    #[test]
    fn jpql_of_a_spring_query_is_read_across_its_parts() {
        let text = format!(
            "{JPA}interface Repo {{\n  @Query(value = \"select u from User u \" + \"where u.email = :email\", countQuery = \"select count(u) from User u\")\n  User find(String email);\n}}"
        );
        has(
            &text,
            &[
                ("select", K::Keyword),
                ("where", K::Keyword),
                ("count", K::Keyword),
                ("User", K::Variable),
                (":email", K::Attribute),
            ],
        );
        assert!(tokens(&text).iter().all(|(t, _)| !t.contains('"')), "the quotes stay the Java string's");
    }

    #[test]
    fn a_native_query_in_a_text_block_is_sql() {
        let text = format!(
            "{JPA}interface Repo {{\n  @Query(nativeQuery = true, value = \"\"\"\n      SELECT * FROM User -- all\n      WHERE id = 1 /* a\n      b */\n      \"\"\")\n  User find();\n}}"
        );
        has(
            &text,
            &[
                ("SELECT", K::Keyword),
                ("User", K::Keyword),
                ("-- all", K::Comment),
                ("1", K::Number),
                ("/* a", K::Comment),
                ("      b */", K::Comment),
            ],
        );
    }

    #[test]
    fn an_annotation_counts_by_its_class() {
        for (prefix, name, found) in [
            ("import org.springframework.data.jpa.repository.*;", "Query", true),
            ("", "org.springframework.data.jpa.repository.Query", true),
            ("import com.example.Query; import org.springframework.data.jpa.repository.*;", "Query", false),
            ("import org.springframework.data.mongodb.repository.Query;", "Query", false),
            ("import static org.springframework.data.jpa.repository.Query;", "Query", false),
            ("// org.springframework.data.jpa.repository.Query", "Query", false),
        ] {
            let text = format!("{prefix}\ninterface R {{ @{name}(\"select 1\") void f(); }}");
            assert_eq!(tokens(&text).contains(&("select", K::Keyword)), found, "{prefix} {name}");
        }
    }

    #[test]
    fn escape_sequences_stay_the_strings() {
        let text = format!("{JPA}interface R {{ @Query(\"select u where u.name = \\\"x\\\"\") void f(); }}");
        let got = tokens(&text);
        assert!(got.contains(&("where", K::Keyword)) && got.contains(&("x", K::Variable)), "{got:?}");
        assert!(got.iter().all(|(t, _)| !t.contains('\\')));
    }

    #[test]
    fn placeholders_and_expressions_of_a_value() {
        let text = format!(
            "{VALUE}class C {{\n  @Value(\"${{app.timeout:30}}\") int timeout;\n  @Value(\"#{{systemProperties['user.region'] ?: 'eu'}}\") String region;\n  @Value(\"prefix-#{{@config.name()}}\") String name;\n  @Value(\"#{{ {{1, 2}}.size() }} items\") int n;\n}}"
        );
        has(
            &text,
            &[
                ("${", K::Attribute),
                ("app.timeout", K::Property),
                ("systemProperties", K::Variable),
                ("@config", K::Attribute),
                ("name", K::FunctionCall),
                ("size", K::FunctionCall),
            ],
        );
        let plain = ["prefix", "items", "30", "'eu'"];
        assert!(tokens(&text).iter().all(|(t, _)| !plain.iter().any(|p| t.contains(p))), "still the Java string's");
    }

    #[test]
    fn whole_values_of_security_and_cache_annotations_are_expressions() {
        let text = "import org.springframework.security.access.prepost.PreAuthorize;\nimport org.springframework.cache.annotation.*;\nclass C {\n  @PreAuthorize(\"hasRole('ADMIN') and #id == authentication.principal.id\")\n  @Caching(evict = @CacheEvict(cacheNames = \"users\", key = \"#id\", condition = \"#result != null\"))\n  User find(long id) { return null; }\n}";
        has(
            text,
            &[
                ("hasRole", K::FunctionCall),
                ("and", K::Keyword),
                ("#id", K::Variable),
                ("principal", K::Property),
                ("null", K::Keyword),
            ],
        );
        assert!(tokens(text).iter().all(|(t, _)| *t != "users"), "no expression");
    }

    #[test]
    fn mybatis_statements_are_sql_but_scripts_are_not() {
        let text = |sql: &str| {
            format!("import org.apache.ibatis.annotations.Select;\ninterface M {{ @Select({sql}) User f(int id); }}")
        };
        has(
            &text("{\"select * from user\", \" where id = #{id}\"}"),
            &[("select", K::Keyword), ("where", K::Keyword), ("#{id}", K::Attribute)],
        );
        assert_eq!(tokens(&text("\"<script>select 1</script>\"")), []);
    }
}
