//! View › Expression Type Info: the type of the symbol at the caret, taken from the signature in the hover answer.
//! `quickdoc.rs` asks for the hover and shows the type in its window.

use crate::quickdoc::Block;
use regex::Regex;
use std::sync::LazyLock;

macro_rules! re {
    ($pattern:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($pattern).unwrap());
        &*RE
    }};
}

/// Languages whose signatures are `[modifiers] Type name(params) [suffixes]`.
#[derive(Clone, Copy, PartialEq)]
enum Family {
    Java,
    CSharp,
    Cpp,
}

fn family(language: &str) -> Option<Family> {
    Some(match language.to_ascii_lowercase().as_str() {
        "java" => Family::Java,
        "csharp" | "cs" | "c#" => Family::CSharp,
        "c" | "cpp" | "c++" | "objective-c" | "objective-cpp" | "objc" | "obj-c" => Family::Cpp,
        _ => return None,
    })
}

const JAVA_MODIFIERS: &str = "public private protected static final abstract synchronized native transient volatile \
                              strictfp default sealed non-sealed open";
const CSHARP_MODIFIERS: &str = "public private protected internal static readonly const volatile virtual override \
                                abstract sealed extern unsafe async partial new required file event ref scoped";
/// `const` and `volatile` stay part of the type (`const char *`).
const CPP_MODIFIERS: &str = "static extern inline constexpr consteval constinit mutable register thread_local virtual \
                             explicit friend __inline __forceinline __inline__";
/// Words that are never a type on their own (`class Foo`, `return x`).
const NOT_A_TYPE: &str = "class interface enum record struct union namespace package import using typedef template type \
                          module def fun function val var let return if else for while switch case new throw operator \
                          implicit explicit";
/// Identifiers before a `(` that name a suffix expression, not a function.
const NOT_A_FUNCTION: &str = "noexcept throw throws decltype alignas sizeof new where if for while switch catch return";

fn has(words: &str, word: &str) -> bool {
    words.split_whitespace().any(|w| w == word)
}

/// The part of `s` after its leading attributes, modifiers and the type parameters of a generic method.
fn declaration(s: &str, family: Family) -> &str {
    let attributes = match family {
        Family::Java => re!(r"^(?:@[\w$.]+\s*(?:\([^)]*\))?\s*)+"),
        Family::CSharp => re!(r"^(?:\[[^\[\]]*\]\s*)+"),
        Family::Cpp => {
            re!(r"^(?:\[\[[^\]]*\]\]\s*)*(?:__declspec\s*\([^)]*\)\s*|__attribute__?\s*\(\(.*?\)\)\s*)*")
        }
    };
    let mut rest = attributes.find(s).map_or(s, |m| &s[m.end()..]).trim_start();
    let modifiers = match family {
        Family::Java => JAVA_MODIFIERS,
        Family::CSharp => CSHARP_MODIFIERS,
        Family::Cpp => CPP_MODIFIERS,
    };
    while let Some((_, after)) = rest.split_once(' ').filter(|(word, _)| has(modifiers, word)) {
        rest = after.trim_start();
    }
    if family == Family::Cpp {
        rest = rest.strip_prefix("template").map(str::trim_start).filter(|r| r.starts_with('<')).unwrap_or(rest);
    }
    if rest.starts_with('<') {
        let mut depth = 0;
        for (i, c) in rest.char_indices() {
            depth += i32::from(c == '<') - i32::from(c == '>');
            if depth == 0 {
                return rest[i + 1..].trim_start();
            }
        }
    }
    rest
}

/// The characters of `s` outside `<…>` and `[…]`, each with the number of parentheses it is in (a `)` counts as outside).
fn outside(s: &str) -> Vec<(usize, char, u32)> {
    let (mut angle, mut bracket, mut paren) = (0u32, 0u32, 0u32);
    let mut out = Vec::new();
    for (i, c) in s.char_indices() {
        match c {
            '<' => angle += 1,
            '>' if angle > 0 => angle -= 1,
            _ if angle > 0 => {}
            '[' => bracket += 1,
            ']' if bracket > 0 => bracket -= 1,
            _ if bracket > 0 => {}
            ')' => {
                paren = paren.saturating_sub(1);
                out.push((i, c, paren));
            }
            _ => {
                out.push((i, c, paren));
                paren += u32::from(c == '(');
            }
        }
    }
    out
}

fn balanced(t: &str) -> bool {
    let (mut paren, mut angle, mut bracket) = (0, 0, 0);
    for c in t.chars() {
        match c {
            '(' => paren += 1,
            ')' => paren -= 1,
            '<' => angle += 1,
            '>' if angle > 0 => angle -= 1,
            '[' => bracket += 1,
            ']' => bracket -= 1,
            _ => {}
        }
        if paren < 0 || bracket < 0 {
            return false;
        }
    }
    (paren, angle, bracket) == (0, 0, 0)
}

/// Not empty, not a declaration's keyword, no punctuation of a statement.
fn plausible(t: &str) -> bool {
    let mut words = t.split([' ', ',', '*', '&', '?']).filter(|w| !w.is_empty());
    let modifier = |w| [JAVA_MODIFIERS, CSHARP_MODIFIERS, CPP_MODIFIERS, NOT_A_TYPE].iter().any(|list| has(list, w));
    !t.contains(['=', ';', '{', '}'])
        && !t.ends_with('.')
        && !t.ends_with("::")
        && balanced(t)
        && words.any(|w| !modifier(w))
}

/// The possibly qualified name `s` ends with, and what is before it.
fn last_name(s: &str) -> Option<(&str, &str)> {
    let at = re!(r"(?:[A-Za-z_$][\w$]*(?:::|\.))*[A-Za-z_$][\w$]*$").find(s)?.start();
    Some((s[..at].trim_end(), &s[at..]))
}

/// `std::vector<int> foo(int a) const` → `std::vector<int>`; a field or variable likewise.
fn c_family_type(signature: &str, family: Family) -> Option<String> {
    let tag = re!(
        r"^\((?i:method|property|field|event|constructor|local variable|parameter|variable|class|struct|enum|interface|delegate|namespace|module|extension)\)\s*"
    );
    let s = declaration(tag.find(signature).map_or(signature, |m| &signature[m.end()..]), family);
    let chars = outside(s);
    let mut opened = 0;
    for &(close, c, depth) in &chars {
        if c == '(' && depth == 0 {
            opened = close;
        }
        if c != ')' || depth != 0 {
            continue;
        }
        if s[opened + 1..close].trim_start().starts_with(['*', '^']) {
            return None; // a function pointer or a block
        }
        let Some((prefix, name)) = last_name(s[..opened].trim_end()) else { continue };
        // `int x = foo()` is no declaration of `foo`.
        if has(NOT_A_FUNCTION, name)
            || prefix.contains(['=', ';', '{', '}'])
            || prefix.split(' ').any(|w| w == "operator")
        {
            continue;
        }
        if let Some(trailing) = s[close + 1..].trim().strip_prefix("->").filter(|_| family == Family::Cpp) {
            let end = re!(r"\s+(?:noexcept|override|final|requires)\b|[;{=]").find(trailing);
            let trailing = trailing[..end.map_or(trailing.len(), |m| m.start())].trim();
            if plausible(trailing) {
                return Some(trailing.to_owned());
            }
        }
        if plausible(prefix) {
            return Some(prefix.to_owned());
        }
        // A constructor has no return type: its class is the type.
        let simple = name.rsplit(['.', ':']).next().unwrap_or(name);
        let class = prefix.is_empty() && simple.starts_with(|c: char| c.is_ascii_uppercase() || c == '_' || c == '$');
        return class.then(|| simple.to_owned());
    }
    // A field, a property (`string Name { get; set; }`) or a variable (`int values[]`).
    let end = chars.iter().find(|(_, c, depth)| *depth == 0 && matches!(c, '{' | '=' | ',' | ';'));
    let rest = s[..end.map_or(s.len(), |e| e.0)].trim_end();
    let arrays = re!(r"(?:\s*\[\s*\])+$").find(rest).map_or(rest.len(), |m| m.start());
    let (kind, _) = last_name(rest[..arrays].trim_end())?;
    let suffix: String = rest[arrays..].split_whitespace().collect();
    plausible(kind).then(|| format!("{kind}{suffix}"))
}

/// The type of a variable's, property's, parameter's or C-like function's signature; other signatures as they are.
pub fn from_signature(signature: &str, language: &str) -> String {
    let sig = signature.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(found) = family(language).and_then(|f| c_family_type(&sig, f)) {
        return found;
    }
    // `(local var) x: T`, `let mut x: T`, `(property) a.b?: T`
    let typed = re!(
        r"^(?:\([\w ]+\)\s*)?(?:(?:let|const|var|val|mut|static|readonly|export|declare|public|private|protected|internal|final|ref)\s+)*[\w$.]+\??\s*:\s*([^:].*)$"
    );
    if let Some(m) = typed.captures(&sig).and_then(|c| c.get(1)) {
        return re!(r"\s=\s.*$").replace(m.as_str(), "").trim().to_owned();
    }
    // Go: `var x int`, `field x string`, `const x untyped int = 3`
    let go = re!(r"^(?:var|field|const)\s+[\w$]+\s+(.+?)(?:\s*=.*)?$");
    match go.captures(&sig).and_then(|c| c.get(1)) {
        Some(m) => m.as_str().trim().to_owned(),
        None => sig,
    }
}

/// The type a hover tells, with the language of its code block.
pub fn of_hover(blocks: &[Block]) -> Option<(String, String)> {
    let code = || blocks.iter().filter_map(|b| if let Block::Code(lang, code) = b { Some((lang, code)) } else { None });
    // rust-analyzer's first block is only the path of the module.
    let path = re!(r"^[\w$]+(?:(?:::|\.)[\w$]+)*$");
    if let Some((lang, code)) = code().find(|(_, c)| !path.is_match(c.trim())).or_else(|| code().next()) {
        // Plain text: its first line.
        let first = code.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let signature = if lang.is_empty() { first } else { code };
        return Some((lang.clone(), from_signature(signature, lang)));
    }
    let inline = blocks.iter().find_map(|b| match b {
        Block::Prose(text) => re!(r"`([^`]+)`").captures(text)?.get(1).map(|m| m.as_str().to_owned()),
        Block::Code(..) => None,
    })?;
    Some((String::new(), from_signature(&inline, "")))
}

#[cfg(test)]
mod tests {
    use super::{from_signature, of_hover};

    #[test]
    fn the_type_is_split_off_a_signature() {
        for (language, signature, expected) in [
            ("", "(local var) x: number", "number"),
            ("", "let mut v: Vec<i32>", "Vec<i32>"),
            ("", "(property) a.b?: string", "string"),
            ("", "const f: (a: number) => void", "(a: number) => void"),
            ("", "x: int = 3", "int"),
            ("", "var count int", "int"),
            ("", "fn add(a: i32, b: i32) -> i32", "fn add(a: i32, b: i32) -> i32"),
            ("", "String name", "String name"),
            ("java", "public static int foo(String name)", "int"),
            ("java", "private final Map<String, Integer> cache = new HashMap<>()", "Map<String, Integer>"),
            ("java", "java.util.List<String> items", "java.util.List<String>"),
            ("java", "@Override public <T extends Number> T get(Class<T> c)", "T"),
            ("java", "public String read() throws IOException", "String"),
            ("java", "int values[]", "int[]"),
            ("java", "public void run()", "void"),
            ("java", "public Foo(int a)", "Foo"),
            ("java", "public class Foo", "public class Foo"),
            ("java", "return foo(x)", "return foo(x)"),
            ("csharp", "public async Task<List<int>> GetAsync(int id)", "Task<List<int>>"),
            ("csharp", "public string? Name { get; set; }", "string?"),
            ("csharp", "public Dictionary<string, int> Map", "Dictionary<string, int>"),
            ("csharp", "public (int, string) Tuple()", "(int, string)"),
            ("csharp", "public int[][] Jagged", "int[][]"),
            ("csharp", "public event EventHandler Clicked", "EventHandler"),
            ("csharp", "public const int Max = 3", "int"),
            ("csharp", "public string Name => \"x\";", "string"),
            ("csharp", "namespace Foo.Bar", "namespace Foo.Bar"),
            ("cpp", "std::vector<int> foo(int a) const", "std::vector<int>"),
            ("cpp", "const char *name", "const char *"),
            ("cpp", "std::string& ref", "std::string&"),
            ("cpp", "static constexpr int kMax = 10", "int"),
            ("cpp", "auto f() -> int", "int"),
            ("cpp", "std::map<int, std::string> f()", "std::map<int, std::string>"),
            ("cpp", "void Foo::bar(int x)", "void"),
            ("cpp", "Foo::Foo(int x)", "Foo"),
            ("cpp", "std::function<void(int)> cb", "std::function<void(int)>"),
            ("cpp", "const std::string& get() const", "const std::string&"),
            ("cpp", "template <typename T> T id(T x)", "T"),
            ("cpp", "int (*fp)(int)", "int (*fp)(int)"),
            ("cpp", "class Foo", "class Foo"),
            ("cpp", "return x", "return x"),
        ] {
            assert_eq!(from_signature(signature, language), expected, "{language}: {signature}");
        }
    }

    #[test]
    fn the_signature_of_a_hover_is_its_first_block_that_is_no_module_path() {
        let of = |markdown: &str| of_hover(&crate::quickdoc::blocks(markdown));
        let found = |lang: &str, kind: &str| Some((lang.to_owned(), kind.to_owned()));
        assert_eq!(of("```rust\ncrate::util\n```\n\n```rust\nlet n: usize\n```\n---\nDocs"), found("rust", "usize"));
        assert_eq!(of("```typescript\nconst a: string[]\n```"), found("typescript", "string[]"));
        assert_eq!(of("```cpp\nconst std::string& name() const\n```"), found("cpp", "const std::string&"));
        assert_eq!(of("Just prose with `T` inline"), found("", "T"));
        assert_eq!(of("   "), None);
        let plain = [crate::quickdoc::Block::Code(String::new(), "\nint x\nmore".to_owned())];
        assert_eq!(of_hover(&plain), found("", "int x"));
    }
}
