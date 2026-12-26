//! The type declarations of a C# file that only a reference can show used, for "Class is never used". A type a
//! framework creates, finds by scanning or fills by itself is left out, as is one its author marks: the warning must
//! not be wrong.

use super::Syntax;
use super::lines::LineIndex;
use super::rewrites::{all_children, children};
use crate::LanguageId;
use ide_core::Range;
use tree_sitter::Node;

/// A type that may be unused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CsharpType {
    pub name: String,
    /// `class`, `struct`, `interface` or `enum`; a record is a class or a struct.
    pub kind: &'static str,
    /// Where the name is.
    pub at: Range,
    /// The whole declaration, its attributes included.
    pub range: Range,
    /// Visible outside its assembly: public or protected, and so is every type it is nested in.
    pub exported: bool,
    /// The types it derives from or implements, without namespaces and type arguments.
    pub bases: Vec<String>,
    /// A class a container may create: not abstract.
    pub instantiable: bool,
}

/// Attributes that only describe a type: with others it counts as used.
const DESCRIPTIVE: &[&str] = &[
    "Obsolete",
    "Flags",
    "Description",
    "DisplayName",
    "Category",
    "Browsable",
    "EditorBrowsable",
    "DebuggerDisplay",
    "DebuggerStepThrough",
    "DebuggerNonUserCode",
    "DebuggerTypeProxy",
    "ExcludeFromCodeCoverage",
    "SuppressMessage",
    "GeneratedCode",
    "CompilerGenerated",
    "StructLayout",
    "SkipLocalsInit",
    "CLSCompliant",
    "Experimental",
    "StackTraceHidden",
    "DefaultMember",
    "Pure",
];
/// Attributes of members a framework calls or fills by itself: tests, benchmarks, serialized members and methods Unity
/// or the runtime run.
const IMPLICIT_MEMBERS: &[&str] = &[
    "Test",
    "TestCase",
    "TestCaseSource",
    "TestMethod",
    "DataTestMethod",
    "UnityTest",
    "Benchmark",
    "JsonProperty",
    "JsonPropertyName",
    "JsonInclude",
    "JsonConstructor",
    "JsonExtensionData",
    "DataMember",
    "XmlElement",
    "XmlAttribute",
    "XmlArray",
    "XmlText",
    "ProtoMember",
    "Key",
    "BsonElement",
    "BsonId",
    "SerializeField",
    "SerializeReference",
    "RuntimeInitializeOnLoadMethod",
    "InitializeOnLoadMethod",
    "MenuItem",
    "ModuleInitializer",
];
/// Bases whose subtypes a framework creates or finds by scanning an assembly: ASP.NET Core, hosted services,
/// AutoMapper, MediatR, FluentValidation, EF Core, Quartz, MassTransit, NServiceBus, Orleans, JSON converters, Blazor
/// and Unity.
const IMPLICIT_BASES: &[&str] = &[
    "ControllerBase",
    "Controller",
    "Hub",
    "BackgroundService",
    "IHostedService",
    "IHostedLifecycleService",
    "IMiddleware",
    "Profile",
    "IRequestHandler",
    "INotificationHandler",
    "IPipelineBehavior",
    "IStreamRequestHandler",
    "AbstractValidator",
    "IEntityTypeConfiguration",
    "IDesignTimeDbContextFactory",
    "Migration",
    "IJob",
    "IConsumer",
    "IHandleMessages",
    "Grain",
    "JsonConverter",
    "TagHelper",
    "ViewComponent",
    "PageModel",
    "MonoBehaviour",
    "NetworkBehaviour",
    "ScriptableObject",
    "StateMachineBehaviour",
    "EditorWindow",
    "Editor",
    "PropertyDrawer",
    "ScriptedImporter",
    "AssetPostprocessor",
    "PlayableAsset",
    "PlayableBehaviour",
];
const IMPLICIT_BASE_ENDINGS: &[&str] = &["DbContext", "ComponentBase", "Attribute"];

impl Syntax {
    /// The types of a C# `text`, nested ones included, that are used only if code refers to them.
    pub fn csharp_types(&self, lang: &LanguageId, text: &str) -> Vec<CsharpType> {
        self.analyze(lang, text, |g, tree, text| {
            (g.spec.name == "csharp").then(|| {
                let (index, mut out) = (LineIndex::new(text), Vec::new());
                // `(node, whether the types around it are visible outside)`.
                let mut stack = vec![(tree.root_node(), true)];
                while let Some((node, outer)) = stack.pop() {
                    let kind = kind_of(node);
                    let mut exported = outer;
                    if let Some(kind) = kind {
                        let modifiers = modifiers(node, text);
                        let has = |m: &str| modifiers.contains(&m);
                        exported &= has("public") || has("protected") && !has("private");
                        out.extend(candidate(node, kind, &modifiers, exported, text, &index));
                    }
                    let inner = children(node).into_iter().rev();
                    stack.extend(inner.filter(|n| !n.kind().ends_with("_statement")).map(|n| (n, exported)));
                }
                out
            })
        })
        .unwrap_or_default()
    }
}

fn kind_of(node: Node) -> Option<&'static str> {
    Some(match node.kind() {
        "class_declaration" => "class",
        "struct_declaration" => "struct",
        "interface_declaration" => "interface",
        "enum_declaration" => "enum",
        "record_struct_declaration" => "struct",
        "record_declaration" if all_children(node).iter().any(|n| n.kind() == "struct") => "struct",
        "record_declaration" => "class",
        _ => return None,
    })
}

fn modifiers<'t>(node: Node, text: &'t str) -> Vec<&'t str> {
    children(node).into_iter().filter(|n| n.kind() == "modifier").map(|n| &text[n.byte_range()]).collect()
}

fn candidate(
    node: Node,
    kind: &'static str,
    modifiers: &[&str],
    exported: bool,
    text: &str,
    index: &LineIndex,
) -> Option<CsharpType> {
    let name_node = node.child_by_field_name("name")?;
    let name = &text[name_node.byte_range()];
    // Half-typed code may hide an attribute or a member.
    if name.is_empty() || node.has_error() || modifiers.iter().any(|m| matches!(*m, "partial" | "static")) {
        return None;
    }
    if matches!(name, "Program" | "Startup") || kind == "class" && name.ends_with("Controller") {
        return None;
    }
    fn lists(n: Node<'_>) -> Vec<Node<'_>> {
        children(n).into_iter().filter(|c| c.kind() == "attribute_list").collect()
    }
    let own = lists(node);
    if own.iter().flat_map(|l| attributes(*l, text)).any(|a| !DESCRIPTIVE.contains(&a)) {
        return None;
    }
    let base_list = children(node).into_iter().find(|n| n.kind() == "base_list");
    if let Some(list) = base_list
        && descendants(list).into_iter().filter(|n| n.kind() == "identifier").any(|n| {
            let name = &text[n.byte_range()];
            IMPLICIT_BASES.contains(&name) || IMPLICIT_BASE_ENDINGS.iter().any(|end| name.ends_with(end))
        })
    {
        return None;
    }
    let inside = children(node).into_iter().filter(|n| n.kind() != "attribute_list").flat_map(descendants);
    if inside.into_iter().any(|n| match n.kind() {
        "attribute_list" => attributes(n, text).into_iter().any(is_implicit_member),
        "method_declaration" => is_entry(n, text),
        _ => false,
    }) {
        return None;
    }
    Some(CsharpType {
        name: name.to_owned(),
        kind,
        at: index.range(name_node.start_byte(), name_node.end_byte()),
        range: index.range(node.start_byte(), node.end_byte()),
        exported,
        bases: base_list
            .map(|l| children(l).into_iter().filter_map(|n| last_name(n, text)).collect())
            .unwrap_or_default(),
        instantiable: kind == "class" && !modifiers.contains(&"abstract"),
    })
}

fn descendants(root: Node) -> Vec<Node> {
    let (mut out, mut stack) = (Vec::new(), vec![root]);
    while let Some(node) = stack.pop() {
        out.push(node);
        stack.extend(children(node));
    }
    out
}

/// The names of the attributes of a list, without namespaces and the `Attribute` suffix.
fn attributes<'t>(list: Node, text: &'t str) -> Vec<&'t str> {
    let named = children(list).into_iter().filter(|n| n.kind() == "attribute");
    named
        .filter_map(|n| {
            let path = text[n.child_by_field_name("name")?.byte_range()].split('<').next()?;
            let name = path.rsplit(['.', ':']).next()?.trim();
            Some(name.strip_suffix("Attribute").filter(|n| !n.is_empty()).unwrap_or(name))
        })
        .collect()
}

/// Also xUnit's `[Fact]` and `[Theory]` and those derived from them, as `[WpfFact]`.
fn is_implicit_member(name: &str) -> bool {
    IMPLICIT_MEMBERS.contains(&name)
        || ["Fact", "Theory"].iter().any(|end| name.ends_with(end))
            && name.starts_with(|c: char| c.is_ascii_uppercase())
}

/// An entry point, or the `Invoke(HttpContext …)` of conventional ASP.NET Core middleware.
fn is_entry(method: Node, text: &str) -> bool {
    let name = method.child_by_field_name("name").map_or("", |n| &text[n.byte_range()]);
    let modifiers = modifiers(method, text);
    match name {
        "Main" => modifiers.contains(&"static"),
        "Invoke" | "InvokeAsync" => {
            let first = method
                .child_by_field_name("parameters")
                .and_then(|list| children(list).into_iter().find(|n| n.kind() == "parameter"));
            let of = first.and_then(|p| p.child_by_field_name("type")).and_then(|t| last_name(t, text));
            modifiers.contains(&"public") && of.as_deref() == Some("HttpContext")
        }
        _ => false,
    }
}

/// `B` of the type `A.B<C>`.
fn last_name(node: Node, text: &str) -> Option<String> {
    match node.kind() {
        "identifier" => Some(text[node.byte_range()].to_owned()),
        "qualified_name" | "alias_qualified_name" => last_name(node.child_by_field_name("name")?, text),
        "nullable_type" => last_name(node.child_by_field_name("type")?, text),
        "generic_name" | "primary_constructor_base_type" => last_name(*children(node).first()?, text),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use crate::{LanguageId, Syntax};

    const SOURCE: &str = r#"namespace App;

[UsedImplicitly]
sealed class Marked { }
[JetBrains.Annotations.PublicAPI]
public sealed class ForOtherSolutions { }
public class Outer
{
    public sealed class Inner { }
}
public sealed class CouponIssueActionService : ICouponIssueActionService
{
    public string Label => nameof(CouponIssueActionService);
}
[ApiController]
class Orders : ControllerBase { }
class UsersController { }
partial class Split { }
static class Extensions { }
class Notifications : Hub { }
class OrderTests
{
    [Fact]
    public void Works() { }
}
class WindowTests
{
    [WpfFact]
    public void Opens() { }
}
enum Color { Red }
class CreateOrderHandler : MediatR.IRequestHandler<CreateOrder, int> { }
class ShopContext : IdentityDbContext<User> { }
class AuditAttribute : System.Attribute { }
class RequestTiming
{
    public async Task InvokeAsync(HttpContext context) { }
}
class Plain : IDisposable, Shop.IRepo<int>
{
    public void Invoke(string name) { }
}
[Serializable]
class Snapshot { }
[Obsolete("Use Color"), DebuggerDisplay("{Name}")]
class Legacy { }
class TraitTests
{
    [Trait("Category", "Slow"), Xunit.FactAttribute]
    public void Works() { }
}
class Payload
{
    [JsonPropertyName("id")]
    public int Id { get; set; }
}
class Indexed
{
    public int First(int[] values) => values[0];
    public Item[] All(Item catFact) =>
        [catFact];
}
internal class Hidden
{
    public class Nested { }
}
public class Shown
{
    private protected class Guarded { }
}
class Launcher { static void Main() { } }
record Line(int Number);
readonly record struct Point(int X, int Y);
abstract class Shape<T> where T : new() { }
class Broken { void Half( }
"#;

    #[test]
    fn types_only_a_reference_shows_used() {
        let found = Syntax::new().csharp_types(&LanguageId::new("csharp"), SOURCE);
        let names: Vec<String> = found
            .iter()
            .map(|t| format!("{} {}{}", t.kind, t.name, if t.exported { " exported" } else { "" }))
            .collect();
        assert_eq!(
            names,
            [
                "class Outer exported",
                "class Inner exported",
                "class CouponIssueActionService exported",
                "enum Color",
                "class Plain",
                "class Legacy",
                "class Indexed",
                "class Hidden",
                "class Nested",
                "class Shown exported",
                "class Guarded",
                "class Line",
                "struct Point",
                "class Shape",
            ]
        );
        let named = |name: &str| found.iter().find(|t| t.name == name).unwrap();
        assert_eq!(named("Plain").bases, ["IDisposable", "IRepo"]);
        assert!(named("Plain").instantiable && !named("Shape").instantiable && !named("Color").instantiable);
        let legacy = named("Legacy");
        assert_eq!(legacy.range.start.line + 1, legacy.at.start.line, "the attributes belong to the declaration");
        assert_eq!((legacy.at.start.col, legacy.at.end.col), (6, 12));
    }
}
