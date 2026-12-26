//! The xUnit, NUnit and MSTest classes and methods of a C# file for the gutter's run icons (upstream
//! `features/run/csharpTargets.ts`).

use crate::targets::{Kind, Target};
use regex::Regex;
use std::sync::LazyLock;

/// The end of the literal, comment or preprocessor line at `at`: what the scan must not read as code.
fn opaque(b: &[u8], at: usize) -> Option<usize> {
    let starts = |i: usize, s: &[u8]| b.get(i..).is_some_and(|r| r.starts_with(s));
    let line_end = |i: usize| b[i..].iter().position(|c| *c == b'\n').map_or(b.len(), |n| i + n);
    match b[at] {
        b'/' if starts(at, b"/*") => b[at + 2..].windows(2).position(|w| w == b"*/").map(|n| at + 2 + n + 2),
        b'/' if starts(at, b"//") => Some(line_end(at)),
        b'#' if b[..at].iter().rev().take_while(|c| **c != b'\n').all(|c| matches!(c, b' ' | b'\t')) => {
            Some(line_end(at))
        }
        b'@' if starts(at, b"@\"") || starts(at, b"@$\"") => {
            let mut i = at + if b[at + 1] == b'$' { 3 } else { 2 };
            loop {
                match (b.get(i)?, b.get(i + 1)) {
                    (b'"', Some(b'"')) => i += 2,
                    (b'"', _) => return Some(i + 1),
                    _ => i += 1,
                }
            }
        }
        b'$' if starts(at, b"$\"") && !starts(at + 2, b"\"\"") => interpolated(b, at + 2),
        b'"' => raw(b, at).or_else(|| quoted(b, at)),
        b'\'' => quoted(b, at),
        _ => None,
    }
}

/// The end of `$"{Parse("a")}"`, whose text starts at `i`.
fn interpolated(b: &[u8], mut i: usize) -> Option<usize> {
    loop {
        match b.get(i)? {
            b'"' => return Some(i + 1),
            b'\\' => i += 2,
            b'{' if b.get(i + 1) == Some(&b'{') => i += 2,
            b'{' => {
                let end = b[i + 1..].iter().position(|c| matches!(c, b'{' | b'}' | b'\r' | b'\n'))? + i + 1;
                if b[end] != b'}' {
                    return None;
                }
                i = end + 1;
            }
            _ => i += 1,
        }
    }
}

/// The end of the raw string at `at`; one of several lines ends at quotes that start a line.
fn raw(b: &[u8], at: usize) -> Option<usize> {
    let quotes = |i: usize| b[i..].iter().take_while(|c| **c == b'"').count();
    let blanks = |i: usize| b[i..].iter().take_while(|c| matches!(c, b' ' | b'\t')).count();
    let count = quotes(at);
    if count < 3 {
        return None;
    }
    let mut i = at + count;
    while i < b.len() && !matches!(b[i], b'\r' | b'\n') {
        let run = quotes(i);
        if run >= count {
            return Some(i + run);
        }
        i += run.max(1);
    }
    let open = at + count;
    if !b.get(open + blanks(open)..i)?.is_empty() {
        return None;
    }
    while let Some(next) = b[i..].iter().position(|c| *c == b'\n') {
        i += next + 1;
        let start = i + blanks(i);
        if quotes(start) >= count {
            return Some(start + count);
        }
    }
    None
}

fn quoted(b: &[u8], at: usize) -> Option<usize> {
    let mut i = at + 1;
    loop {
        match b.get(i)? {
            b'\\' => i += 2,
            c if *c == b[at] => return Some(i + 1),
            _ => i += 1,
        }
    }
}

/// Spaces for the bytes of `range`, line breaks kept.
fn blank(b: &mut [u8], range: std::ops::Range<usize>) {
    b[range].iter_mut().filter(|c| !matches!(c, b'\r' | b'\n')).for_each(|c| *c = b' ');
}

fn text_of(b: Vec<u8>) -> String {
    String::from_utf8(b).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

/// `text` without its comments, preprocessor lines and literals, at the same offsets.
fn masked(text: &str) -> String {
    /// `new[] { 1, 2 }` in an attribute: its brackets and braces are not the attribute's or a block's.
    static ARRAY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bnew\b[^;{}()\[\]]*\[[^;{}\[\]]*\]\s*\{[^{}]*\}").unwrap());
    let mut b = text.as_bytes().to_vec();
    let mut i = 0;
    while i < b.len() {
        match opaque(&b, i) {
            Some(end) => {
                let end = end.min(b.len());
                blank(&mut b, i..end);
                i = end;
            }
            None => i += 1,
        }
    }
    let code = text_of(b);
    let arrays: Vec<_> = ARRAY.find_iter(&code).map(|m| m.range()).collect();
    let mut b = code.into_bytes();
    arrays.into_iter().for_each(|range| blank(&mut b, range));
    text_of(b)
}

/// Blanks what is inside `[…]`, an attribute's arguments or a collection's items, whose braces and nested brackets are
/// not the class's. A `[` still open at a `;` or at the end of its block is being typed and is left alone.
fn blank_brackets(code: &str) -> String {
    let mut open: Vec<(u8, usize)> = Vec::new();
    let mut pairs: Vec<(usize, usize)> = Vec::new();
    for (i, c) in code.bytes().enumerate() {
        match c {
            b'[' | b'{' => open.push((c, i)),
            b']' => {
                let Some(start) = open.iter().rposition(|o| o.0 == b'[') else { continue };
                let from = open[start].1 + 1;
                open.truncate(start);
                while pairs.last().is_some_and(|p| p.0 > from) {
                    pairs.pop();
                }
                pairs.push((from, i));
            }
            b'}' | b';' => {
                while open.last().is_some_and(|o| o.0 == b'[') {
                    open.pop();
                }
                if c == b'}' {
                    open.pop();
                }
            }
            _ => {}
        }
    }
    let mut b = code.as_bytes().to_vec();
    pairs.into_iter().for_each(|(from, to)| blank(&mut b, from..to));
    text_of(b)
}

/// Whether the attribute list `inside` (the text between its brackets) marks a test.
fn marks_test(inside: &str) -> bool {
    static CALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\([^()]*\)").unwrap());
    /// Type arguments, and arguments with an unpaired bracket.
    static REST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^<>]*>|\((?s:.*)").unwrap());
    /// xUnit is extended by deriving from `Fact` and `Theory`: `[SkippableFact]`, a project's own `[DockerFact]`.
    static TEST: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?:^|[.,\s])(?:(?:[A-Z]\w*)?(?:Fact|Theory)|Test|TestCase|TestCaseSource|TestMethod|DataTestMethod|UnityTest)(?:Attribute)?\s*(?:[,\[]|$)",
        )
        .unwrap()
    });
    let mut names = inside.to_owned();
    loop {
        let less = CALL.replace_all(&names, "").into_owned();
        if less == names {
            break;
        }
        names = less;
    }
    TEST.is_match(&REST.replace_all(&names, ""))
}

struct Scope {
    name: String,
    depth: i32,
    row: u32,
    class: bool,
}

pub fn targets(text: &str) -> Vec<Target> {
    /// A namespace, a type, an attribute list, a method up to its body, or a brace.
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"\bnamespace\s+([\w.]+)\s*([;{])|\b(?:class|record|struct)\s+(\w+)[^;{}]*\{|(\[[^\];{}]*\])|\b(\w+)(?:\s*<[\w\s,]*>)?\s*\([^;{}]*\)\s*(?:where\s+\w+\s*:[^;{}=]*)?(\{|=>)|[{};]",
        )
        .unwrap()
    });
    let code = masked(text);
    let scan = blank_brackets(&code);
    let mut scopes: Vec<Scope> = Vec::new();
    let mut out: Vec<Target> = Vec::new();
    let mut file_namespace: Option<String> = None;
    let (mut depth, mut row, mut offset, mut at, mut test) = (0, 0u32, 0, 0, false);
    while let Some(m) = TOKEN.captures_at(&scan, at) {
        let whole = m.get(0).map(|m| m.range()).unwrap_or_default();
        // A method's body is a token of its own.
        at = m.get(6).map_or(whole.end, |body| body.start());
        row += code.as_bytes()[offset..whole.start].iter().filter(|c| **c == b'\n').count() as u32;
        offset = whole.start;
        if let Some(name) = m.get(1) {
            if &m[2] == ";" {
                file_namespace = Some(name.as_str().to_owned());
            } else {
                depth += 1;
                scopes.push(Scope { name: name.as_str().to_owned(), depth, row, class: false });
            }
        } else if let Some(name) = m.get(3) {
            depth += 1;
            scopes.push(Scope { name: name.as_str().to_owned(), depth, row, class: true });
            test = false;
        } else if m.get(4).is_some() {
            // `all[Kind.Test]` is an index.
            let before = code[..whole.start].chars().next_back();
            if !before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | ')' | '?')) {
                test |= marks_test(&code[whole.start + 1..whole.end - 1]);
            }
        } else if let Some(name) = m.get(5) {
            if let Some(owner) = scopes.iter().rfind(|s| s.class).filter(|_| test) {
                let classes: Vec<&str> = scopes.iter().filter(|s| s.class).map(|s| s.name.as_str()).collect();
                let class = file_namespace
                    .as_deref()
                    .into_iter()
                    .chain(scopes.iter().filter(|s| !s.class).map(|s| s.name.as_str()))
                    .chain([classes.join("+").as_str()])
                    .collect::<Vec<_>>()
                    .join(".");
                if !out.iter().any(|t| t.kind == Kind::Suite && t.path[0] == class) {
                    let name = owner.name.clone();
                    out.push(Target { row: owner.row, kind: Kind::Suite, name, path: vec![class.clone()] });
                }
                let name = name.as_str().to_owned();
                out.push(Target { row, kind: Kind::Test, name: name.clone(), path: vec![class, name] });
            }
            test = false;
        } else {
            match &scan[whole] {
                "{" => depth += 1,
                "}" => {
                    depth -= 1;
                    while scopes.last().is_some_and(|s| s.depth > depth) {
                        scopes.pop();
                    }
                }
                _ => {}
            }
            test = false;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<(u32, String)> {
        targets(text).into_iter().map(|t| (t.row, t.path.join(" "))).collect()
    }

    fn names(text: &str) -> Vec<String> {
        targets(text).into_iter().map(|t| t.name).collect()
    }

    fn want(rows: &[(u32, &str)]) -> Vec<(u32, String)> {
        rows.iter().map(|(r, n)| (*r, n.to_string())).collect()
    }

    #[test]
    fn qualified_and_multiline_attributes_nested_types_and_namespaces() {
        let text = "namespace Demo.Tests;
public class Calculator {
 // [Fact] public void NotATest() {}
 [Xunit.Fact]
 public void Adds() { var s = \"}\"; }
 [Theory, InlineData(1)]
 public async Task Values(int n) { }
 public class Nested {
   [TestMethod] public void Child() {}
 }
}
class Second {
  [TestCase(
    1)]
  void Two(int value) {}
}";
        assert_eq!(
            found(text),
            want(&[
                (1, "Demo.Tests.Calculator"),
                (4, "Demo.Tests.Calculator Adds"),
                (6, "Demo.Tests.Calculator Values"),
                (7, "Demo.Tests.Calculator+Nested"),
                (8, "Demo.Tests.Calculator+Nested Child"),
                (11, "Demo.Tests.Second"),
                (14, "Demo.Tests.Second Two"),
            ])
        );
        let blocks = "namespace A { namespace B { class C { [Test] void T() {} } } }";
        assert_eq!(found(blocks)[1].1, "A.B.C T");
    }

    #[test]
    fn a_test_after_strings_and_directives_with_quotes_and_braces() {
        for body in [
            r#"var s = @$"C:\{Dir}\";"#,
            r#"var s = $@"C:\{Dir}\";"#,
            r#"var s = @"""a { b""";"#,
            r#"var s = """C:\""";"#,
            r#"var s = """5" {""";"#,
            r#"var s = """"{ """a" """";"#,
            "var s = \"\"\"\n      5\" { it's\n      \"\"\";",
            "var s = $\"\"\"\n  \"a\" {(b ? $@\" \"\"{c}\"\"\" : \"\")}\n  \"\"\";",
            r#"Equal($"{{{Parse("""a""")}}}", """b"""); Equal($"{Trim("""a""")}", @"""a""", $"");"#,
            "\n#region Bob's {\n#endregion\n",
            r#"var s = new string('"', 1) + '\'' + '{';"#,
            r#"var é = "ü{"; // {"#,
        ] {
            let text = format!(
                "class Paths {{\n  [Fact] public void First() {{ {body}\n }}\n  [Fact] public void Second() {{ Log(\"it's }}\"); }}\n}}\nclass After {{\n  [Fact] public void Third() {{}}\n}}"
            );
            let added = body.matches('\n').count() as u32;
            let rows = [
                (0, "Paths"),
                (1, "Paths First"),
                (3 + added, "Paths Second"),
                (5 + added, "After"),
                (6 + added, "After Third"),
            ];
            assert_eq!(found(&text), want(&rows), "{body}");
        }
        let text = "class Generator {
  const string Raw = \"\"\"
    class A { [Fact] public void InRaw() {} }
    \"\"\";
  const string Verbatim = @$\"C:\\\"; const string Code = \"class B { [Fact] public void InString() {} }\";
  [Fact] public void Real() {}
}";
        assert_eq!(names(text), ["Generator", "Real"]);
    }

    #[test]
    fn a_test_after_nested_and_unpaired_brackets_and_array_initializers() {
        for (attributes, body) in [
            ("[Theory, InlineData(typeof(byte[]), typeof(int[][]))]", ""),
            ("[InlineData(typeof(byte[]), typeof(int)), Theory]", ""),
            ("[Theory] [InlineData(new[] { 1, 2 }, 3)]", "var all = new[] { 1, 2 };"),
            ("[Fact]", r#"Item[] all = [new() { Items = ["a"] }, new() { Items = [] }];"#),
            ("[Fact]", "Action[] all = [() => { Add(ids[0]); }, () => { }];"),
            ("[Fact]", "all[ids[0], new Key { Id = 1 }] = all[^1];"),
            ("[Fact]", "var a = all[0;"),
            ("[Theory] [InlineData(typeof(byte[))]", ""),
            ("[Theory [InlineData(1)]", ""),
            ("[Theory, InlineData(new object[] { 1, 2 )]", r#"var v = all[$"{Key("{", 1)}"];"#),
        ] {
            let text = format!(
                "class Nested {{\n  {attributes}\n  public void First(int a) {{ {body} }}\n  [Fact] public void Second() {{}}\n  public void Helper(byte[] all) {{}}\n}}"
            );
            assert_eq!(names(&text), ["Nested", "First", "Second"], "{attributes} {body}");
        }
    }

    #[test]
    fn only_a_method_under_a_test_attribute_is_a_test() {
        let text = "class Kinds {
  [SetUp, Use(typeof(int[]), Categories.Test)]
  public void Init() {}
  [Test]
  public void Values([Values(new object[] { new[] { 1 }, new[] { 2 } })] object v) { if (v != null) { Use(v); } }
  public int Pick() { return all[ids[0], Kind.Test] switch { Some(var x) => x, _ => 0 }; }
  [Theory, InlineData(1, \"a\")]
  public void Two<TKey, TValue>(TKey key, TValue value)
    where TKey : struct
  {}
  [Fact]
  public Task<List<int>> Three<T>() where T : new() => Load<T>();
  [DomainFact] public int X { get { if (a) { } return 1; } }
}";
        assert_eq!(names(text), ["Kinds", "Values", "Two", "Three"]);
    }

    #[test]
    fn attributes_derived_from_fact_and_theory_mark_tests() {
        let text = "class Windows {
  [SkippableFact(typeof(NotSupportedException))]
  public void Skips() {}
  [Xunit.StaFactAttribute]
  public void Sta() {}
  [WpfTheory, InlineData(1)]
  public async Task Wpf(int n) {}
  [Trait(\"a\", \"b\")][RequiresDockerFact]
  public void Docker() {}
  [Factory]
  public void Factory() {}
  [Artifact, FactSource, TheoryData(1)]
  public void Other() {}
}";
        assert_eq!(names(text), ["Windows", "Skips", "Sta", "Wpf", "Docker"]);
        for (attribute, body) in [
            ("[HttpGet, ProducesResponseType(typeof(Models.CatFact), 200)]", ""),
            ("[ProducesResponseType<Models.CatFact>(200)]", ""),
            ("[Produces(typeof(Dictionary<string, CatFact>))]", ""),
            ("[Produces(typeof(Models.CatFact), typeof(int[]))]", ""),
            ("", "cache[0][lastFact].ForEach((x) => Use(x));"),
            ("", "Assert.All([catFact, dogFact], f => { if (f.Ok) { Use(f); } });"),
        ] {
            let text = format!("class Facts {{\n  {attribute}\n  public void Get() {{ {body} }}\n}}");
            assert_eq!(names(&text), [] as [&str; 0], "{attribute} {body}");
        }
    }
}
