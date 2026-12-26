//! The variable name a template suggests for an expression, IDEA-style: `getUserName()` gives `userName`.

use crate::postfixscan::c_family;
use crate::templates::{camel_case, decapitalize, snake_case};
use regex::Regex;
use std::sync::OnceLock;

const STOP_WORDS: &str = "get new iter into_iter iter_mut clone unwrap expect to_string to_owned as_ref collect await \
     toString valueOf build of static_cast dynamic_cast const_cast reinterpret_cast";

const KEYWORDS: &str = "if else for while do return class fn let const var val def func type match in is as new this \
     self super import package struct enum impl trait loop break continue true false null nil None default switch case \
     try catch";

fn is_ts(language: &str) -> bool {
    matches!(language, "typescript" | "typescriptreact" | "javascript" | "javascriptreact" | "vue" | "svelte")
}

/// Keywords that are ordinary names in the other languages (Go `db.Select()`, C# `args.Object`).
fn language_keywords(language: &str) -> &'static str {
    match language {
        "c" | "cpp" | "objective-c" | "objective-cpp" => {
            "alignas alignof and asm auto bool catch char concept consteval constexpr constinit decltype delete double \
             explicit export extern float friend goto inline int long mutable namespace noexcept not nullptr operator \
             or private protected public register requires restrict short signed sizeof static template throw typedef \
             typeid typename union unsigned using virtual void volatile xor"
        }
        "python" => {
            "and assert async await del elif except finally from global lambda nonlocal not or pass raise with yield"
        }
        "rust" => {
            "abstract async await become box crate do dyn extern final gen macro mod move mut override priv pub ref \
             static typeof unsafe unsized use virtual where yield"
        }
        "java" => {
            "abstract assert boolean byte char double extends final finally float goto implements instanceof int \
             interface long native private protected public short static strictfp synchronized throw throws transient \
             void volatile"
        }
        "kotlin" => "fun interface object throw typealias typeof when",
        "zig" => {
            "addrspace align allowzero and anyerror anyframe anyopaque anytype asm async await bool callconv comptime \
             defer errdefer error export extern inline isize linksection noalias noinline noreturn nosuspend opaque or \
             orelse packed pub resume suspend test threadlocal undefined union unreachable usize usingnamespace void \
             volatile"
        }
        "go" => "chan defer fallthrough go goto interface map range select",
        "csharp" => {
            "abstract base bool byte char checked decimal delegate double event explicit extern finally fixed float \
             foreach goto implicit int interface internal lock long namespace object operator out override params \
             private protected public readonly ref sbyte sealed short sizeof stackalloc static string throw typeof uint \
             ulong unchecked unsafe ushort using virtual void volatile"
        }
        _ if is_ts(language) => {
            "arguments await debugger delete eval export extends finally function implements instanceof interface \
             private protected public static throw typeof void with yield"
        }
        _ => "",
    }
}

fn listed(words: &str, word: &str) -> bool {
    words.split_whitespace().any(|w| w == word)
}

/// Where a variable can't be read in its own initializer; Rust, Go and Kotlin still see the outer one there.
fn hides_itself(language: &str) -> bool {
    c_family(language) || is_ts(language) || matches!(language, "python" | "java" | "csharp" | "zig")
}

/// Whether the word `name` stands in `code` as a use of it, not as a member or a word's part. `...user` and
/// `0..user` use it, `a.user`, `A::user` and C's `a->user` don't. Java looks methods up apart from variables.
fn stands_in(code: &str, name: &str, language: &str) -> bool {
    let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '$');
    code.match_indices(name).any(|(at, _)| {
        let (head, tail) = (&code[..at], &code[at + name.len()..]);
        let member = (head.ends_with('.') && !head.ends_with(".."))
            || head.ends_with("::")
            || (c_family(language) && head.ends_with("->"));
        let call = language == "java" && tail.trim_start().starts_with('(');
        !(head.ends_with(part) || tail.starts_with(part) || member || call)
    })
}

/// Whether `expr` uses `name` itself, not an argument label or a word in a string.
fn uses_name(expr: &str, name: &str, language: &str) -> bool {
    static STRING: OnceLock<Regex> = OnceLock::new();
    static KEYS: OnceLock<Regex> = OnceLock::new();
    static ARGUMENTS: OnceLock<Regex> = OnceLock::new();
    if c_family(language) {
        return stands_in(expr, name, language);
    }
    let string = STRING
        .get_or_init(|| Regex::new(r#"(?s)`(?:[^`\\]|\\.)*`|"(?:[^"\\]|\\[^\n])*"|'(?:[^'\\]|\\[^\n])*'"#).unwrap());
    // Strings that may interpolate the name; one with quotes inside its braces comes in pieces.
    let interpolates = |s: &str| {
        let kind = if is_ts(language) { s.starts_with('`') } else { matches!(language, "python" | "csharp") };
        kind && s.contains(['{', '}'])
    };
    let interpolated: Vec<&str> = string.find_iter(expr).map(|m| m.as_str()).filter(|s| interpolates(s)).collect();
    let mut code = string.replace_all(expr, "\"\"").into_owned();
    if is_ts(language) || language == "csharp" {
        let keys = KEYS.get_or_init(|| Regex::new(r"([{(,]\s*)[\w$]+(\s*:)([^:]|$)").unwrap());
        code = keys.replace_all(&code, "$1$2$3").into_owned();
    }
    if language == "python" {
        let arguments = ARGUMENTS.get_or_init(|| Regex::new(r"([(,]\s*)\w+(\s*=)([^=]|$)").unwrap());
        code = arguments.replace_all(&code, "$1$2$3").into_owned();
    }
    stands_in(&code, name, language) || interpolated.iter().any(|s| stands_in(s, name, language))
}

pub fn suggest_variable_name(expr: &str, language: &str, fallback: &str) -> String {
    static GENERIC: OnceLock<Regex> = OnceLock::new();
    static NESTED: OnceLock<Regex> = OnceLock::new();
    static CALLS: OnceLock<Regex> = OnceLock::new();
    static GET: OnceLock<Regex> = OnceLock::new();
    static ZIG_TYPE: OnceLock<Regex> = OnceLock::new();
    let c_family = c_family(language);
    let mut source = expr.to_owned();
    if c_family || language == "csharp" {
        // An initializer (C# `new Person { Name = n }`, C++ `Point{x, y}`) doesn't name the value.
        if let (Some(open), Some(close)) = (source.find('{'), source.rfind('}'))
            && open < close
        {
            source.replace_range(open..=close, "");
        }
    }
    // `std::map<int, std::vector<int>>`
    let nested = NESTED.get_or_init(|| Regex::new(r"<[^<>]*>").unwrap());
    while c_family && nested.is_match(&source) {
        source = nested.replace_all(&source, "").into_owned();
    }
    let generic = GENERIC.get_or_init(|| Regex::new(r"<[^<>()]*>").unwrap());
    let calls = CALLS.get_or_init(|| Regex::new(r"\((?:[^()]|\([^()]*\))*\)|\[(?:[^\[\]])*\]").unwrap());
    let cleaned = calls.replace_all(&generic.replace_all(&source, ""), "").replace(['?', '!', '&', '*'], "");
    let parts: Vec<&str> = cleaned
        .split(|c: char| c == '.' || c.is_whitespace())
        .flat_map(|p| p.split("::"))
        .flat_map(|p| p.split("->"))
        .filter(|p| {
            p.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
                && p.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        })
        .collect();
    let at = |from_end: usize| parts.len().checked_sub(from_end).map(|i| parts[i]).unwrap_or("");
    let mut word = at(1).to_owned();
    if word == "new" || word.is_empty() {
        word = at(2).to_owned();
    }
    let get = GET.get_or_init(|| Regex::new(r"^(get|is|has|to|as)([A-Z_].*)$").unwrap());
    if let Some(m) = get.captures(&word) {
        word = m[2].strip_prefix('_').unwrap_or(&m[2]).to_owned();
    }
    if listed(STOP_WORDS, &word) {
        word = at(2).to_owned();
    }
    // C and C++ code uses either style: `get_name()` gives `name`, `make_unique()` stays as it is.
    let snake = matches!(language, "rust" | "python") || (c_family && word.contains('_'));
    let name = if snake {
        snake_case(&word)
    } else if word.starts_with(|c: char| c.is_ascii_uppercase()) {
        decapitalize(&word)
    } else {
        let camel = camel_case(&word);
        decapitalize(if camel.is_empty() { &word } else { &camel })
    };
    // `const user = user(id)`: the new name hides the function in its own initializer.
    let zig_type = ZIG_TYPE.get_or_init(|| Regex::new(r"^[iuf]\d+$").unwrap());
    let taken = |n: &str| {
        listed(KEYWORDS, n)
            || listed(language_keywords(language), n)
            || (language == "zig" && zig_type.is_match(n))
            || (hides_itself(language) && uses_name(expr, n, language))
    };
    let mut free = name;
    if free.is_empty() || free.starts_with(|c: char| c.is_ascii_digit()) {
        if !taken("value") {
            return fallback.to_owned();
        }
        free = "result".to_owned();
    }
    while taken(&free) {
        free.push_str(if snake { "_value" } else { "Value" });
    }
    free
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggested_names() {
        let mut wrong = Vec::new();
        for (language, expr, want) in [
            ("java", "getUserName()", "userName"),
            ("java", "new ArrayList<>()", "arrayList"),
            ("rust", "self.items.iter()", "items"),
            ("python", "loadUserProfile(id)", "load_user_profile"),
            ("csharp", "args.Object", "objectValue"),
            ("java", "args.object", "object"),
            ("cpp", "user->get_name()", "name"),
            ("cpp", "getUser(my_id)", "user"),
            ("cpp", "Point{first_x, y}", "point"),
            ("c", "load_user(id)", "load_user_value"),
            ("cpp", "std::placeholders::_1", "value"),
            ("cpp", "*it", "itValue"),
            ("c", "node->next", "next"),
            ("cpp", "static_cast<int>(x)", "value"),
            ("cpp", "std::map<int, std::vector<int>>()", "map"),
            ("cpp", "Foo::Register()", "registerValue"),
            ("typescript", "user(id)", "userValue"),
            ("vue", "user", "userValue"),
            ("typescript", "api.user(user)", "userValue"),
            ("typescript", "max(...max)", "maxValue"),
            ("typescript", "getUser({ user })", "userValue"),
            ("typescript", "getUser(ok ? user : guest)", "userValue"),
            ("typescript", "getUser(ok ? guest:user)", "userValue"),
            ("typescript", "getUser(`${user}`)", "userValue"),
            ("typescript", "getUser(`${ok ? `x` : user}`)", "userValue"),
            ("typescript", "getUser({id:1,user:user})", "userValue"),
            ("typescript", "user(userValue)", "userValueValue"),
            ("typescript", "$(id)", "$Value"),
            ("typescript", "(value + 1)", "result"),
            ("typescript", "(value + result)", "resultValue"),
            ("python", "user(id)", "user_value"),
            ("python", r#"get_user(f"{user}")"#, "user_value"),
            ("python", r#"get_user(f"{user=}")"#, "user_value"),
            ("python", "get_user(user=user)", "user_value"),
            ("python", "get_user({user: 1})", "user_value"),
            ("java", "repo.user(user)", "userValue"),
            ("java", "repo.user(id->user)", "userValue"),
            ("csharp", "user(id)", "userValue"),
            ("csharp", "repo.user(user:user)", "userValue"),
            ("csharp", r#"clock.date($"{date:yyyy-MM-dd}")"#, "dateValue"),
            ("csharp", r#"repo.user($"{(ok ? "a" : user)}")"#, "userValue"),
            ("zig", "user(id)", "userValue"),
            ("typescript", "this.user", "user"),
            ("typescript", "api?.user(id)", "user"),
            ("typescript", "getUser(userId, $user)", "user"),
            ("typescript", r#"getUser("user")"#, "user"),
            ("typescript", "getUser({ user: 1 })", "user"),
            ("typescript", "(1 + 2)", "value"),
            ("python", "get_user(user=1)", "user"),
            ("java", "user(id)", "user"),
            ("java", r#"api.user("/users/{user}")"#, "user"),
            ("csharp", "repo.user(user: 1)", "user"),
            ("csharp", "User(id)", "user"),
            ("rust", "user(id)", "user"),
            ("go", "user(id)", "user"),
            ("kotlin", "user(id)", "user"),
            ("typescript", "api.delete(id)", "deleteValue"),
            ("javascript", "x.function", "functionValue"),
            ("python", "msg.from", "from_value"),
            ("python", "x.lambda", "lambda_value"),
            ("java", "x.getInt()", "intValue"),
            ("rust", "x.ref()", "ref_value"),
            ("kotlin", "x.getObject()", "objectValue"),
            ("zig", "x.error", "errorValue"),
            ("zig", "x.f32", "f32Value"),
            ("typescript", "msg.from", "from"),
            ("python", "api.delete(id)", "delete"),
            ("java", "x.ref()", "ref"),
        ] {
            let name = suggest_variable_name(expr, language, "value");
            if name != want {
                wrong.push(format!("{language} {expr}: {name}, not {want}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}
