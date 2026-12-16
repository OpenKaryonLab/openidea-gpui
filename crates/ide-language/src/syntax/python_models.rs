//! Pydantic models in one Python module: the classes with their bases as written, their fields
//! (annotated assignments in the body) and the names `@field_validator("…")` lists. From the
//! syntax tree only; the host follows the bases through the project's imports.

use super::lines::LineIndex;
use super::python_fixtures::{string_content, text_of};
use crate::{LanguageId, Syntax};
use ide_core::{Pos, Range};
use tree_sitter::{Node, Tree};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PydanticModule {
    pub classes: Vec<PydanticClass>,
    /// Every `import` and `from … import …` of the file, wherever it is.
    pub bindings: Vec<PydanticBinding>,
    /// Modules named by `from … import *`, and where.
    pub stars: Vec<(String, usize)>,
    /// Names the file also binds by assignment, `def`, or a class in a nested block.
    pub rebound: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PydanticBinding {
    /// The name bound here.
    pub local: String,
    /// As written, leading dots of a relative import included.
    pub module: String,
    /// The imported name; none when the module itself is bound.
    pub name: Option<String>,
    /// Byte offset of the statement.
    pub at: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PydanticClass {
    pub name: String,
    /// Byte offset of the class.
    pub at: usize,
    pub selection: Range,
    /// The bases as written (`Base`, `models.Base`); `Model[int]` is `Model`.
    pub bases: Vec<String>,
    pub fields: Vec<PydanticField>,
    pub validators: Vec<PydanticValidator>,
    /// The class may declare fields the tree does not show: it is decorated, has a metaclass, a base or
    /// statements the reader cannot follow, or does not parse.
    pub opaque: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PydanticField {
    pub name: String,
    pub selection: Range,
}

/// One `@field_validator(…)` decorator.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PydanticValidator {
    pub args: Vec<PydanticArg>,
    /// Pydantic does not check the names: `check_fields=False`, a `check_fields` that is not a literal,
    /// `**options`, or `"*"`.
    pub unchecked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PydanticArg {
    /// The content of a plain string; none for anything else (a name, an f-string, `*names`).
    pub name: Option<String>,
    /// The content of the string (between the quotes), else the whole argument.
    pub range: Range,
}

/// What a name written in the file stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PydanticLookup {
    /// Not imported: a class of the file, a builtin, or unknown.
    Unbound,
    /// Bound more than once, to different things.
    Ambiguous,
    /// `name` of `module` (`module` as written, relative dots included).
    Found { module: String, name: String },
}

impl PydanticModule {
    /// The index of the class called `name`, when the file has exactly one and nothing else binds the name.
    pub fn class_index(&self, name: &str) -> Option<usize> {
        let mut found = self.classes.iter().enumerate().filter(|(_, c)| c.name == name);
        let (at, class) = found.next().filter(|_| found.next().is_none())?;
        let shadowed = self.rebound.iter().any(|n| n == name) || self.stars.iter().any(|(_, s)| *s > class.at);
        (!shadowed).then_some(at)
    }

    pub fn class_named(&self, name: &str) -> Option<&PydanticClass> {
        self.class_index(name).map(|i| &self.classes[i])
    }

    /// The class and the string argument of a `field_validator` whose content covers `pos`.
    pub fn slot_at(&self, pos: Pos) -> Option<(&PydanticClass, &PydanticArg)> {
        self.classes.iter().find_map(|class| {
            let arg = class
                .validators
                .iter()
                .flat_map(|v| &v.args)
                .find(|a| a.name.is_some() && a.range.start <= pos && pos <= a.range.end)?;
            Some((class, arg))
        })
    }

    /// What the dotted name `written` refers to through the file's imports.
    pub fn lookup(&self, written: &str) -> PydanticLookup {
        let segments: Vec<&str> = written.split('.').collect();
        let (first, rest) = (segments[0], &segments[1..]);
        if self.rebound.iter().any(|n| n == first) {
            return PydanticLookup::Ambiguous;
        }
        let mut targets = self.bindings.iter().filter(|b| b.local == first);
        let Some(binding) = targets.next() else {
            if self.stars.is_empty() || self.classes.iter().any(|c| c.name == first) {
                return PydanticLookup::Unbound;
            }
            return match (self.stars.as_slice(), rest) {
                ([(module, _)], []) => PydanticLookup::Found { module: module.clone(), name: first.to_owned() },
                _ => PydanticLookup::Ambiguous,
            };
        };
        let star_after = self.stars.iter().any(|(_, at)| *at > binding.at);
        if star_after || targets.any(|b| b.module != binding.module || b.name != binding.name) {
            return PydanticLookup::Ambiguous;
        }
        if self.classes.iter().any(|c| c.name == first) {
            return PydanticLookup::Ambiguous;
        }
        let Some((last, between)) = rest.split_last() else {
            return match &binding.name {
                Some(name) => PydanticLookup::Found { module: binding.module.clone(), name: name.clone() },
                None => PydanticLookup::Ambiguous,
            };
        };
        let mut module = match &binding.name {
            Some(name) => join(&binding.module, name),
            None => binding.module.clone(),
        };
        for segment in between {
            module = join(&module, segment);
        }
        PydanticLookup::Found { module, name: (*last).to_owned() }
    }

    fn is_field_validator(&self, written: &str) -> bool {
        matches!(
            self.lookup(written),
            PydanticLookup::Found { module, name }
                if name == "field_validator" && (module == "pydantic" || module == "pydantic.functional_validators")
        )
    }
}

fn join(module: &str, segment: &str) -> String {
    if module.ends_with('.') { format!("{module}{segment}") } else { format!("{module}.{segment}") }
}

impl Syntax {
    /// The classes of a Python `text` that may be pydantic models; empty for other languages.
    pub fn pydantic_module(&self, lang: &LanguageId, text: &str) -> PydanticModule {
        self.analyze(lang, text, |g, tree, text| (g.spec.name == "python").then(|| extract(tree, text)))
            .unwrap_or_default()
    }
}

fn extract(tree: &Tree, text: &str) -> PydanticModule {
    let idx = LineIndex::new(text);
    let mut out = PydanticModule::default();
    let root = tree.root_node();
    let mut walker = root.walk();
    visit(&mut walker, &mut |node| match node.kind() {
        "import_statement" => import(node, text, &mut out),
        "import_from_statement" => import_from(node, text, &mut out),
        _ => {}
    });
    let mut classes = Vec::new();
    let mut c = root.walk();
    for node in root.named_children(&mut c) {
        let (definition, decorated) = match node.kind() {
            "decorated_definition" => (node.child_by_field_name("definition"), true),
            _ => (Some(node), false),
        };
        if let Some(definition) = definition.filter(|d| d.kind() == "class_definition") {
            classes.extend(class(definition, decorated, text, &idx, &out));
        }
    }
    out.classes = classes;
    let mut c = root.walk();
    for node in root.named_children(&mut c) {
        rebinds(node, true, text, &mut out.rebound);
    }
    out
}

/// The names an assignment binds: its targets, tuple and chained ones included.
fn targets(node: Node, text: &str, out: &mut Vec<String>) {
    match node.kind() {
        "identifier" => out.push(text_of(node, text)),
        "assignment" => {
            for side in ["left", "right"] {
                let target = node.child_by_field_name(side).filter(|n| side == "left" || n.kind() == "assignment");
                if let Some(target) = target {
                    targets(target, text, out);
                }
            }
        }
        "pattern_list" | "tuple_pattern" | "list_pattern" | "list_splat_pattern" => {
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                targets(child, text, out);
            }
        }
        _ => {}
    }
}

/// The names `node` binds other than as a top-level class, imports aside.
fn rebinds(node: Node, top: bool, text: &str, out: &mut Vec<String>) {
    match node.kind() {
        "decorated_definition" => {
            if let Some(def) = node.child_by_field_name("definition") {
                rebinds(def, top, text, out)
            }
        }
        "class_definition" if top => {}
        "class_definition" | "function_definition" => {
            out.extend(node.child_by_field_name("name").map(|n| text_of(n, text)));
        }
        "expression_statement" => {
            if let Some(assignment) = node.named_child(0) {
                targets(assignment, text, out);
            }
        }
        "import_statement" | "import_from_statement" => {}
        _ => {
            let mut c = node.walk();
            for child in node.named_children(&mut c) {
                rebinds(child, false, text, out);
            }
        }
    }
}

/// `import a.b`, `import a.b as c`.
fn import(statement: Node, text: &str, out: &mut PydanticModule) {
    let mut c = statement.walk();
    for name in statement.children_by_field_name("name", &mut c) {
        let binding = match name.kind() {
            "aliased_import" => match (name.child_by_field_name("name"), name.child_by_field_name("alias")) {
                (Some(module), Some(alias)) => (text_of(alias, text), text_of(module, text)),
                _ => continue,
            },
            _ => {
                let first = text_of(name, text).split('.').next().unwrap_or_default().to_owned();
                (first.clone(), first)
            }
        };
        let at = statement.start_byte();
        out.bindings.push(PydanticBinding { local: binding.0, module: binding.1, name: None, at });
    }
}

/// `from a import b, c as d`, `from . import *`.
fn import_from(statement: Node, text: &str, out: &mut PydanticModule) {
    let Some(module) = statement.child_by_field_name("module_name").map(|m| text_of(m, text)) else { return };
    let mut c = statement.walk();
    if statement.named_children(&mut c).any(|n| n.kind() == "wildcard_import") {
        out.stars.push((module.clone(), statement.start_byte()));
    }
    let mut c = statement.walk();
    for name in statement.children_by_field_name("name", &mut c) {
        let (local, imported) = match name.kind() {
            "aliased_import" => match (name.child_by_field_name("alias"), name.child_by_field_name("name")) {
                (Some(alias), Some(name)) => (text_of(alias, text), text_of(name, text)),
                _ => continue,
            },
            _ => (text_of(name, text), text_of(name, text)),
        };
        let at = statement.start_byte();
        out.bindings.push(PydanticBinding { local, module: module.clone(), name: Some(imported), at });
    }
}

fn class(def: Node, decorated: bool, text: &str, idx: &LineIndex, module: &PydanticModule) -> Option<PydanticClass> {
    let name = def.child_by_field_name("name")?;
    let mut out = PydanticClass {
        name: text_of(name, text),
        at: def.start_byte(),
        selection: idx.range(name.start_byte(), name.end_byte()),
        opaque: decorated || def.has_error(),
        ..Default::default()
    };
    if let Some(bases) = def.child_by_field_name("superclasses") {
        let mut c = bases.walk();
        for base in bases.named_children(&mut c) {
            let written = match base.kind() {
                "comment" => continue,
                "identifier" | "attribute" => Some(base),
                "subscript" => {
                    base.child_by_field_name("value").filter(|v| matches!(v.kind(), "identifier" | "attribute"))
                }
                "keyword_argument" => {
                    out.opaque |= base.child_by_field_name("name").is_some_and(|n| text_of(n, text) == "metaclass");
                    continue;
                }
                _ => None,
            };
            match written.map(|n| text_of(n, text)).filter(|w| !w.contains(char::is_whitespace)) {
                Some(written) => out.bases.push(written),
                None => out.opaque = true,
            }
        }
    }
    let Some(body) = def.child_by_field_name("body") else { return Some(PydanticClass { opaque: true, ..out }) };
    let mut c = body.walk();
    for statement in body.named_children(&mut c) {
        match statement.kind() {
            "expression_statement" => field(statement, text, idx, &mut out),
            "decorated_definition" => validators(statement, text, idx, module, &mut out),
            "if_statement" | "try_statement" | "for_statement" | "while_statement" | "with_statement"
            | "match_statement" | "ERROR" => out.opaque = true,
            _ => {}
        }
    }
    Some(out)
}

/// An annotated assignment (`name: int`, `name: int = 1`) that declares a field.
fn field(statement: Node, text: &str, idx: &LineIndex, out: &mut PydanticClass) {
    let Some(assignment) = statement.named_child(0).filter(|n| n.kind() == "assignment") else { return };
    let left = assignment.child_by_field_name("left");
    let (Some(left), Some(annotation)) = (left, assignment.child_by_field_name("type")) else { return };
    if left.kind() != "identifier" {
        return;
    }
    let name = text_of(left, text);
    if name.starts_with('_') || name == "model_config" || class_var(&text_of(annotation, text)) {
        return;
    }
    out.fields.push(PydanticField { name, selection: idx.range(left.start_byte(), left.end_byte()) });
}

/// Whether the annotation is `ClassVar` or `ClassVar[…]` (also `typing.ClassVar`, and quoted).
fn class_var(annotation: &str) -> bool {
    let annotation = annotation.trim().trim_matches(['"', '\'']).trim();
    let head = annotation.split('[').next().unwrap_or_default().trim();
    head.rsplit('.').next() == Some("ClassVar")
}

fn validators(decorated: Node, text: &str, idx: &LineIndex, module: &PydanticModule, out: &mut PydanticClass) {
    let mut c = decorated.walk();
    for decorator in decorated.children(&mut c).filter(|n| n.kind() == "decorator") {
        let Some(call) = decorator.named_child(0).filter(|n| n.kind() == "call") else { continue };
        let Some(callee) = call.child_by_field_name("function").map(|f| text_of(f, text)) else { continue };
        if !module.is_field_validator(&callee) {
            continue;
        }
        let Some(arguments) = call.child_by_field_name("arguments").filter(|a| a.kind() == "argument_list") else {
            continue;
        };
        out.validators.push(validator(arguments, text, idx));
    }
}

fn validator(arguments: Node, text: &str, idx: &LineIndex) -> PydanticValidator {
    let mut out = PydanticValidator::default();
    let mut c = arguments.walk();
    for arg in arguments.named_children(&mut c) {
        match arg.kind() {
            "comment" => {}
            "string" => match string_content(arg, text, idx) {
                Some((name, range)) => {
                    out.unchecked |= name == "*";
                    out.args.push(PydanticArg { name: Some(name), range });
                }
                None => out.args.push(other(arg, idx)),
            },
            "keyword_argument" => {
                let named = arg.child_by_field_name("name").map(|n| text_of(n, text));
                if named.as_deref() == Some("check_fields") {
                    out.unchecked |= arg.child_by_field_name("value").is_none_or(|v| v.kind() != "true");
                }
            }
            "dictionary_splat" => out.unchecked = true,
            _ => out.args.push(other(arg, idx)),
        }
    }
    out
}

fn other(arg: Node, idx: &LineIndex) -> PydanticArg {
    PydanticArg { name: None, range: idx.range(arg.start_byte(), arg.end_byte()) }
}

fn visit(cursor: &mut tree_sitter::TreeCursor, f: &mut impl FnMut(Node)) {
    loop {
        f(cursor.node());
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(src: &str) -> PydanticModule {
        static S: std::sync::OnceLock<Syntax> = std::sync::OnceLock::new();
        S.get_or_init(Syntax::new).pydantic_module(&LanguageId::new("python"), src)
    }

    fn names(args: &[PydanticArg]) -> Vec<Option<&str>> {
        args.iter().map(|a| a.name.as_deref()).collect()
    }

    const MODELS: &str = r#"from typing import ClassVar, Generic
import pydantic as p
from pydantic import BaseModel, field_validator as fv
from . import models
from .base import Base as Root


class User(BaseModel):
    """Doc."""
    name: str
    age: int = 0
    kind: ClassVar[str] = "user"
    quoted: "typing.ClassVar[int]" = 1
    _secret: int = 0
    model_config = {"extra": "forbid"}
    plain = 3

    @fv("name", "emial", mode="before")
    @classmethod
    def clean(cls, v):
        return v

    @p.field_validator("age", "*")
    def any(cls, v):
        return v


class Admin(models.User, Root, Generic[T], metaclass=Meta):
    level: int

    @fv("level", name_var, f"x{y}", "a" "b", *more, check_fields=False)
    def level_ok(cls, v):
        return v

    @other.field_validator("zzz")
    def not_pydantic(cls, v):
        return v

    @field_validator("local")
    def local(cls, v):
        return v
"#;

    #[test]
    fn reads_fields_validators_and_bases() {
        let m = module(MODELS);
        let user = m.class_named("User").unwrap();
        assert_eq!(user.bases, ["BaseModel"]);
        let fields: Vec<&str> = user.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(fields, ["name", "age"]);
        assert!(!user.opaque);
        assert_eq!(user.validators.len(), 2);
        assert_eq!(names(&user.validators[0].args), [Some("name"), Some("emial")]);
        assert!(!user.validators[0].unchecked);
        assert_eq!(names(&user.validators[1].args), [Some("age"), Some("*")]);
        assert!(user.validators[1].unchecked, "a star turns the check off");
        let emial = &user.validators[0].args[1];
        assert_eq!((emial.range.start.line, emial.range.start.col, emial.range.end.col), (17, 17, 22));

        let admin = m.class_named("Admin").unwrap();
        assert_eq!(admin.bases, ["models.User", "Root", "Generic"]);
        assert!(admin.opaque, "a metaclass may add fields");
        assert_eq!(admin.validators.len(), 1, "other decorators with the same name are not read");
        assert_eq!(names(&admin.validators[0].args), [Some("level"), None, None, None, None]);
        assert!(admin.validators[0].unchecked);
    }

    #[test]
    fn follows_imports_by_what_they_bind() {
        let m = module(MODELS);
        let found = |module: &str, name: &str| PydanticLookup::Found { module: module.into(), name: name.into() };
        assert_eq!(m.lookup("BaseModel"), found("pydantic", "BaseModel"));
        assert_eq!(m.lookup("fv"), found("pydantic", "field_validator"));
        assert_eq!(m.lookup("p.BaseModel"), found("pydantic", "BaseModel"));
        assert_eq!(m.lookup("models.User"), found(".models", "User"));
        assert_eq!(m.lookup("Root"), found(".base", "Base"));
        assert_eq!(m.lookup("Missing"), PydanticLookup::Unbound);
        assert_eq!(m.lookup("p"), PydanticLookup::Ambiguous, "a module is no class");
    }

    #[test]
    fn a_name_bound_twice_or_next_to_a_class_is_ambiguous() {
        let m = module(
            r#"try:
    from a import M
except ImportError:
    from b import M

from c import N

class N: ...
"#,
        );
        assert_eq!(m.lookup("M"), PydanticLookup::Ambiguous);
        assert_eq!(m.lookup("N"), PydanticLookup::Ambiguous);
    }

    #[test]
    fn a_plain_dotted_import_binds_its_first_segment() {
        let m = module("import app.base\n\nclass A(app.base.Base): ...\n");
        let found = PydanticLookup::Found { module: "app.base".into(), name: "Base".into() };
        assert_eq!(m.lookup("app.base.Base"), found);
    }

    #[test]
    fn a_name_bound_by_other_statements_or_a_later_star_is_ambiguous() {
        let m = module(
            r#"from a import P, Q, R, S

P = make()
Q2, R2 = other()
S2 = T2 = 1

def Q(): ...

if FLAG:
    class R: ...

class Own: ...

from b import *
"#,
        );
        assert!(["Q2", "R2", "S2", "T2"].iter().all(|n| m.rebound.iter().any(|r| r == n)), "{:?}", m.rebound);
        for name in ["P", "Q", "R"] {
            assert_eq!(m.lookup(name), PydanticLookup::Ambiguous, "{name}");
        }
        assert_eq!(m.lookup("S"), PydanticLookup::Ambiguous, "a star import after the binding may rebind it");
        assert!(m.class_named("Own").is_none(), "so may it a class defined before it");
        assert!(module("class Own: ...\n").class_named("Own").is_some());
    }

    #[test]
    fn a_star_import_binds_unknown_names_but_not_local_classes() {
        let m = module("from pydantic import *\n\nclass A(BaseModel):\n    x: int\n\nclass B(A): ...\n");
        let found = PydanticLookup::Found { module: "pydantic".into(), name: "BaseModel".into() };
        assert_eq!(m.lookup("BaseModel"), found);
        assert_eq!(m.lookup("A"), PydanticLookup::Unbound);
        let two = module("from a import *\nfrom b import *\n");
        assert_eq!(two.lookup("X"), PydanticLookup::Ambiguous);
    }

    #[test]
    fn a_body_the_reader_cannot_follow_is_opaque() {
        let m = module(
            r#"from pydantic import BaseModel

class A(BaseModel):
    if FLAG:
        x: int

@dec
class B(BaseModel):
    y: int

class C(make()):
    z: int
"#,
        );
        assert!(m.class_named("A").unwrap().opaque);
        assert!(m.class_named("B").unwrap().opaque);
        assert!(m.class_named("C").unwrap().opaque);
    }

    #[test]
    fn the_string_under_a_position_is_the_slot() {
        let src = r#"from pydantic import BaseModel, field_validator

class A(BaseModel):
    x: int

    @field_validator("x", "")
    def f(cls, v):
        return v
"#;
        let m = module(src);
        let (class, arg) = m.slot_at(Pos::new(5, 22)).unwrap();
        assert_eq!((class.name.as_str(), arg.name.as_deref()), ("A", Some("x")));
        let (_, empty) = m.slot_at(Pos::new(5, 27)).unwrap();
        assert_eq!(empty.name.as_deref(), Some(""));
        assert!(m.slot_at(Pos::new(3, 5)).is_none());
    }

    #[test]
    fn a_file_that_is_not_python_has_no_models() {
        static S: std::sync::OnceLock<Syntax> = std::sync::OnceLock::new();
        let m = S.get_or_init(Syntax::new).pydantic_module(&LanguageId::new("rust"), "struct A;");
        assert!(m.classes.is_empty());
    }
}
