//! Generate in a PHP class or trait: a constructor for the chosen properties, getters and setters, and the magic
//! methods to implement. The servers PHP projects run (Intelephense) offer none, so the entries come from the syntax
//! tree.

use super::rewrites::{Edit, all_children, ancestors, child_of_kind, sides};
use crate::{LanguageId, Syntax};
use std::collections::HashSet;
use tree_sitter::{Node, Tree};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhpProperty {
    /// Without the `$`.
    pub name: String,
    /// The declared type as written (`?string`, `int|null`).
    pub ty: Option<String>,
    pub readonly: bool,
    /// Declared as a constructor parameter (`private string $x`).
    pub promoted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhpGenerator {
    Constructor,
    Getters,
    Setters,
    GettersAndSetters,
    MagicMethods,
}

impl PhpGenerator {
    pub const ALL: [PhpGenerator; 5] =
        [Self::Constructor, Self::Getters, Self::Setters, Self::GettersAndSetters, Self::MagicMethods];

    fn getters(self) -> bool {
        matches!(self, Self::Getters | Self::GettersAndSetters)
    }

    fn setters(self) -> bool {
        matches!(self, Self::Setters | Self::GettersAndSetters)
    }
}

/// The class or trait at the caret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhpClass {
    /// Its instance properties: the declared ones, then the promoted constructor parameters.
    pub properties: Vec<PhpProperty>,
    /// Lower-case names of the methods it declares.
    methods: HashSet<String>,
}

/// A magic method: its name, its parameters and return type, its body and whether it is static.
type Magic = (&'static str, &'static str, &'static str, bool);

/// The magic methods PHP calls itself, with the signatures PHP 8 gives them.
const MAGIC_METHODS: [Magic; 17] = [
    ("__construct", "()", "", false),
    ("__destruct", "()", "", false),
    ("__call", "(string $name, array $arguments): mixed", "return null;", false),
    ("__callStatic", "(string $name, array $arguments): mixed", "return null;", true),
    ("__get", "(string $name): mixed", "return null;", false),
    ("__set", "(string $name, mixed $value): void", "", false),
    ("__isset", "(string $name): bool", "return false;", false),
    ("__unset", "(string $name): void", "", false),
    ("__sleep", "(): array", "return [];", false),
    ("__wakeup", "(): void", "", false),
    ("__serialize", "(): array", "return [];", false),
    ("__unserialize", "(array $data): void", "", false),
    ("__toString", "(): string", "return '';", false),
    ("__invoke", "(): mixed", "return null;", false),
    ("__set_state", "(array $properties): object", "return new static();", true),
    ("__clone", "(): void", "", false),
    ("__debugInfo", "(): ?array", "return [];", false),
];

/// `first_name` → `FirstName`.
fn pascal(name: &str) -> String {
    let parts = name.split('_').filter(|p| !p.is_empty());
    parts
        .flat_map(|part| {
            let mut chars = part.chars();
            chars.next().into_iter().flat_map(char::to_uppercase).chain(chars)
        })
        .collect()
}

/// `Ready` of `isReady`.
fn after_is(name: &str) -> Option<&str> {
    name.strip_prefix("is").filter(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase()))
}

impl PhpProperty {
    fn getter(&self) -> String {
        let ty = self.ty.as_deref().unwrap_or_default();
        match ty.trim_start_matches('?').to_ascii_lowercase().as_str() {
            "bool" | "boolean" if after_is(&self.name).is_some() => self.name.clone(),
            "bool" | "boolean" => format!("is{}", pascal(&self.name)),
            _ => format!("get{}", pascal(&self.name)),
        }
    }

    fn setter(&self) -> String {
        format!("set{}", pascal(after_is(&self.name).unwrap_or(&self.name)))
    }

    fn parameter(&self) -> String {
        self.ty.iter().map(|ty| format!("{ty} ")).chain([format!("${}", self.name)]).collect()
    }
}

/// A method's head and the lines of its body.
type Method = (String, Vec<String>);

impl PhpClass {
    fn lacks(&self, method: &str) -> bool {
        !self.methods.contains(&method.to_ascii_lowercase())
    }

    /// Whether the constructor is still to be written.
    pub fn wants_constructor(&self) -> bool {
        self.lacks("__construct")
    }

    /// What `what` lets the user choose from: each with a detail to show.
    pub fn candidates(&self, what: PhpGenerator) -> Vec<(String, String)> {
        if what == PhpGenerator::MagicMethods {
            let free = MAGIC_METHODS.into_iter().filter(|(name, ..)| self.lacks(name));
            return free.map(|(name, signature, ..)| (name.to_owned(), signature.to_owned())).collect();
        }
        self.offered(what)
            .map(|p| (format!("${}", p.name), p.ty.as_ref().map(|ty| format!(": {ty}")).unwrap_or_default()))
            .collect()
    }

    fn offered(&self, what: PhpGenerator) -> impl Iterator<Item = &PhpProperty> {
        self.properties.iter().filter(move |p| match what {
            PhpGenerator::Constructor => !p.promoted,
            _ => {
                (what.getters() && self.lacks(&p.getter()))
                    || (what.setters() && !p.readonly && self.lacks(&p.setter()))
            }
        })
    }

    fn methods(&self, what: PhpGenerator, chosen: &[usize]) -> Vec<Method> {
        let method = |head: String, body: String| (format!("public function {head}"), vec![body]);
        if what == PhpGenerator::MagicMethods {
            let free: Vec<Magic> = MAGIC_METHODS.into_iter().filter(|(name, ..)| self.lacks(name)).collect();
            let chosen = chosen.iter().filter_map(|i| free.get(*i));
            return chosen
                .map(|(name, signature, body, is_static)| {
                    let head = format!("public {}function {name}{signature}", if *is_static { "static " } else { "" });
                    (head, Some(*body).filter(|b| !b.is_empty()).map(str::to_owned).into_iter().collect())
                })
                .collect();
        }
        let offered: Vec<&PhpProperty> = self.offered(what).collect();
        let chosen = chosen.iter().filter_map(|i| offered.get(*i).copied());
        if what == PhpGenerator::Constructor {
            let chosen: Vec<&PhpProperty> = chosen.collect();
            let parameters: Vec<String> = chosen.iter().map(|p| p.parameter()).collect();
            let body = chosen.iter().map(|p| format!("$this->{0} = ${0};", p.name)).collect();
            return vec![(format!("public function __construct({})", parameters.join(", ")), body)];
        }
        let mut out: Vec<Method> = Vec::new();
        let mut written = HashSet::new();
        for p in chosen {
            if what.getters() && self.lacks(&p.getter()) && written.insert(p.getter().to_ascii_lowercase()) {
                let ty = p.ty.as_ref().map(|ty| format!(": {ty}")).unwrap_or_default();
                out.push(method(format!("{}(){ty}", p.getter()), format!("return $this->{};", p.name)));
            }
            let set = what.setters() && !p.readonly && self.lacks(&p.setter());
            if set && written.insert(p.setter().to_ascii_lowercase()) {
                let head = format!("{}({}): void", p.setter(), p.parameter());
                out.push(method(head, format!("$this->{0} = ${0};", p.name)));
            }
        }
        out
    }
}

/// The class or trait around the caret and its body; none in an anonymous class.
fn class_node(tree: &Tree, at: usize) -> Option<(Node<'_>, Node<'_>)> {
    sides(tree, at).into_iter().rev().find_map(|node| {
        let class = ancestors(node).find(|n| {
            n.is_named()
                && matches!(
                    n.kind(),
                    "class_declaration"
                        | "trait_declaration"
                        | "anonymous_class"
                        | "interface_declaration"
                        | "enum_declaration"
                )
        })?;
        let body = class.child_by_field_name("body")?;
        (matches!(class.kind(), "class_declaration" | "trait_declaration") && at <= class.end_byte())
            .then_some((class, body))
    })
}

fn class_of(class: Node, body: Node, text: &str) -> PhpClass {
    let written = |node: Node| text[node.byte_range()].to_owned();
    let read_only = |node: Node| child_of_kind(node, "readonly_modifier").is_some();
    let property = |node: Node, variable: Node, promoted: bool| PhpProperty {
        name: written(variable).trim_start_matches(['&', '$']).to_owned(),
        ty: node.child_by_field_name("type").map(written),
        readonly: read_only(class) || read_only(node),
        promoted,
    };
    let (mut declared, mut promoted, mut methods) = (Vec::new(), Vec::new(), HashSet::new());
    for member in all_children(body) {
        match member.kind() {
            "property_declaration" if child_of_kind(member, "static_modifier").is_none() => {
                let elements = all_children(member).into_iter().filter(|n| n.kind() == "property_element");
                let names = elements.filter_map(|e| e.child_by_field_name("name"));
                declared.extend(names.map(|name| property(member, name, false)));
            }
            "method_declaration" => {
                let Some(name) = member.child_by_field_name("name").map(|n| written(n).to_ascii_lowercase()) else {
                    continue;
                };
                if name == "__construct" {
                    let parameters = member.child_by_field_name("parameters").map(all_children).unwrap_or_default();
                    let own = parameters.into_iter().filter(|p| p.kind() == "property_promotion_parameter");
                    promoted.extend(own.filter_map(|p| Some(property(p, p.child_by_field_name("name")?, true))));
                }
                methods.insert(name);
            }
            _ => {}
        }
    }
    declared.append(&mut promoted);
    PhpClass { properties: declared, methods }
}

/// Where the blocks go: after the last member, or for a constructor after the last member in front of the first method
/// and that method's comments.
fn insertion(class: Node, body: Node, text: &str, blocks: &[Method], unit: &str, constructor: bool) -> Edit {
    let indent_of = |at: usize| {
        let line = &text[text[..at].rfind('\n').map_or(0, |i| i + 1)..];
        line[..line.len() - line.trim_start_matches([' ', '\t']).len()].to_owned()
    };
    let class_indent = indent_of(class.start_byte());
    let members: Vec<Node> = all_children(body).into_iter().filter(Node::is_named).collect();
    let one_line = class.start_position().row == body.end_position().row;
    let indent = match members.first() {
        Some(first) if !one_line => indent_of(first.start_byte()),
        _ => format!("{class_indent}{unit}"),
    };
    let written: Vec<String> = blocks
        .iter()
        .map(|(head, lines)| {
            let lines: String = lines.iter().map(|l| format!("{indent}{unit}{l}\n")).collect();
            format!("{indent}{head}\n{indent}{{\n{lines}{indent}}}")
        })
        .collect();
    let written = written.join("\n\n");
    let method = members.iter().position(|m| constructor && m.kind() == "method_declaration");
    let mut before = &members[..method.unwrap_or(members.len())];
    // A comment behind a property on its line belongs to that property.
    while let (Some(_), Some((comment, rest))) = (method, before.split_last()) {
        let line = text[..comment.start_byte()].rfind('\n').map_or(0, |i| i + 1);
        if comment.kind() != "comment" || !text[line..comment.start_byte()].trim().is_empty() {
            break;
        }
        before = rest;
    }
    if let Some(last) = before.last() {
        let end = last.start_byte() + text[last.byte_range()].trim_end().len();
        // On one line the closing brace gets a line of its own.
        let tail = if one_line && method.is_none() { format!("\n{class_indent}") } else { String::new() };
        let to = if tail.is_empty() { end } else { body.end_byte() - 1 };
        return (end..to, format!("\n\n{written}{tail}"));
    }
    let (open, close) = (body.start_byte() + 1, body.end_byte() - 1);
    if members.is_empty() && !text[open..close].contains('\n') {
        (open..close, format!("\n{written}\n{class_indent}"))
    } else {
        (open..open, format!("\n{written}{}", if members.is_empty() { "" } else { "\n" }))
    }
}

impl Syntax {
    /// The PHP class or trait at `caret`, for Generate.
    pub fn php_class(&self, text: &str, caret: usize) -> Option<PhpClass> {
        self.analyze(&LanguageId::new("php"), text, |_, tree, text| {
            let (class, body) = class_node(tree, caret)?;
            text[body.byte_range()].ends_with('}').then(|| class_of(class, body, text))
        })
    }

    /// The edit that writes what `what` makes of the `chosen` candidates.
    pub fn php_generate(
        &self,
        text: &str,
        caret: usize,
        what: PhpGenerator,
        chosen: &[usize],
        unit: &str,
    ) -> Option<Edit> {
        self.analyze(&LanguageId::new("php"), text, |_, tree, text| {
            let (class, body) = class_node(tree, caret)?;
            let blocks = class_of(class, body, text).methods(what, chosen);
            let constructor = what == PhpGenerator::Constructor;
            (!blocks.is_empty()).then(|| insertion(class, body, text, &blocks, unit, constructor))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PhpGenerator::*;

    const CLASS: &str = "<?php\nnamespace App;\n\nclass User\n{|\n    private ?string $name = null;\n    public readonly int $age;\n    protected bool $active;\n    public static int $count = 0;\n\n    public function run(): void\n    {\n    }\n}\n";

    fn class(marked: &str) -> Option<PhpClass> {
        Syntax::new().php_class(&marked.replacen('|', "", 1), marked.find('|').unwrap())
    }

    /// The text after `what` with the candidates `pick` accepts.
    fn generated(marked: &str, what: PhpGenerator, pick: impl Fn(&str) -> bool) -> String {
        let (at, mut text) = (marked.find('|').unwrap(), marked.replacen('|', "", 1));
        let offered = class(marked).unwrap().candidates(what);
        let chosen: Vec<usize> = (0..offered.len()).filter(|i| pick(&offered[*i].0)).collect();
        let (range, new) = Syntax::new().php_generate(&text, at, what, &chosen, "    ").unwrap();
        text.replace_range(range, &new);
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&tree_sitter_php::LANGUAGE_PHP.into()).unwrap();
        assert!(!parser.parse(&text, None).unwrap().root_node().has_error(), "{text}");
        text
    }

    fn all(marked: &str, what: PhpGenerator) -> String {
        generated(marked, what, |_| true)
    }

    fn property(name: &str, ty: Option<&str>, readonly: bool, promoted: bool) -> PhpProperty {
        PhpProperty { name: name.into(), ty: ty.map(Into::into), readonly, promoted }
    }

    #[test]
    fn instance_properties_and_their_types() {
        assert_eq!(
            class(CLASS).unwrap().properties,
            [
                property("name", Some("?string"), false, false),
                property("age", Some("int"), true, false),
                property("active", Some("bool"), false, false),
            ]
        );
        let attributes = "<?php\nclass A\n{|\n    #[ORM\\Column(length: 5)]\n    private ?string $name;\n    public function __construct(#[Id] private readonly int $id, $plain) {}\n}\n";
        assert_eq!(
            class(attributes).unwrap().properties,
            [property("name", Some("?string"), false, false), property("id", Some("int"), true, true)]
        );
        for head in ["readonly class", "final readonly class", "readonly final class"] {
            let marked = format!("<?php\n{head} A\n{{|\n    private int $x;\n}}\n");
            assert_eq!(class(&marked).unwrap().properties, [property("x", Some("int"), true, false)], "{head}");
        }
    }

    #[test]
    fn only_in_a_class_or_trait() {
        assert!(class("<?php\ntrait T { |public $x; }\n").is_some());
        for marked in [
            "<?php\n$a = 1;|\n",
            "<?php\ninterface I { |public function f(); }\n",
            "<?php\nclass A { private int $a; function f() { return new class { |private int $b; }; } }\n",
        ] {
            assert_eq!(class(marked), None, "{marked}");
        }
    }

    #[test]
    fn a_constructor_goes_before_the_first_method_and_its_comments() {
        assert!(all(CLASS, Constructor).contains(
            "    public static int $count = 0;\n\n    public function __construct(?string $name, int $age, bool $active)\n    {\n        $this->name = $name;\n        $this->age = $age;\n        $this->active = $active;\n    }\n\n    public function run(): void"
        ));
        assert_eq!(
            all(
                "<?php\nclass A\n{|\n    private int $x; // count\n\n    /** Runs. */\n    #[Test]\n    public function run() {}\n}\n",
                Constructor
            ),
            "<?php\nclass A\n{\n    private int $x; // count\n\n    public function __construct(int $x)\n    {\n        $this->x = $x;\n    }\n\n    /** Runs. */\n    #[Test]\n    public function run() {}\n}\n"
        );
        assert_eq!(
            all("<?php\nclass A\n{|\n    /** Runs. */\n    public function run() {}\n}\n", Constructor),
            "<?php\nclass A\n{\n    public function __construct()\n    {\n    }\n\n    /** Runs. */\n    public function run() {}\n}\n"
        );
        assert!(!class("<?php\nclass A { public function __CONSTRUCT() {} |}\n").unwrap().wants_constructor());
    }

    #[test]
    fn getters_and_setters() {
        let getters = all(CLASS, Getters);
        assert!(
            getters.contains("public function getName(): ?string\n    {\n        return $this->name;\n    }"),
            "{getters}"
        );
        assert!(getters.contains("public function getAge(): int"));
        assert!(getters.contains("public function isActive(): bool"));
        let setters = all(CLASS, Setters);
        assert!(
            setters
                .contains("public function setName(?string $name): void\n    {\n        $this->name = $name;\n    }")
        );
        assert!(setters.contains("public function setActive(bool $active): void"));
        assert!(!setters.contains("setAge"));

        let exists = CLASS.replace("{|", "{|\n    public function getName(): ?string { return $this->name; }");
        let both = all(&exists, GettersAndSetters);
        assert_eq!(both.matches("function getName").count(), 1);
        for name in ["setName(", "getAge(", "isActive("] {
            assert!(both.contains(&format!("function {name}")), "{name}");
        }
        let snake = "<?php\nclass A { private string $first_name; private bool $isReady; |}\n";
        assert_eq!(
            all(snake, GettersAndSetters),
            "<?php\nclass A { private string $first_name; private bool $isReady;\n\n    public function getFirstName(): string\n    {\n        return $this->first_name;\n    }\n\n    public function setFirstName(string $first_name): void\n    {\n        $this->first_name = $first_name;\n    }\n\n    public function isReady(): bool\n    {\n        return $this->isReady;\n    }\n\n    public function setReady(bool $isReady): void\n    {\n        $this->isReady = $isReady;\n    }\n}\n"
        );
    }

    #[test]
    fn magic_methods_the_class_lacks() {
        assert_eq!(
            generated("<?php\nclass A {|}\n", MagicMethods, |name| name == "__construct"),
            "<?php\nclass A {\n    public function __construct()\n    {\n    }\n}\n"
        );
        let marked =
            "<?php\nclass A\n{\n    private $d;\n    public function __toString(): string { return ''; }\n    |\n}\n";
        let offered = class(marked).unwrap().candidates(MagicMethods);
        assert_eq!(offered.len(), 16);
        assert!(offered.iter().all(|(name, _)| name != "__toString"));
        let text = generated(marked, MagicMethods, |name| ["__get", "__clone"].contains(&name));
        assert!(text.contains("public function __get(string $name): mixed\n    {\n        return null;\n    }"));
        assert!(text.contains("public function __clone(): void\n    {\n    }"));
        let text = all("<?php\nclass A\n{|\n}\n", MagicMethods);
        assert!(text.contains("function __construct()\n") && text.contains("function __destruct()\n"), "{text}");
    }
}
