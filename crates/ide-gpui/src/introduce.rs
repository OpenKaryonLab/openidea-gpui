//! In-place rename after Extract Variable / Constant / Method (`serverIntroduce.ts`): the server's edit introduces a
//! name it picked (`var_name`, `x`, `newMethod`…); the name is found by comparing the text before and after the edit
//! (a server may apply it through a command, so the edit itself is not always known) and renamed in place at once.

use crate::editor::DocView;
use gpui_kit::*;
use std::ops::Range;
use std::sync::LazyLock;

static TOKEN: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"[\p{L}_$][\p{L}\p{N}_$]*|\S").expect("a valid pattern"));

/// Names servers give new declarations before the user names them.
static SERVER_DEFAULT: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"^(new[A-Z_]\w*|NewType(?:_\d+)?|newLocal\w*|var_name\d*|fun_name\d*|extracted\w*|new_\w+|value\d*)$",
    )
    .expect("a valid pattern")
});

/// For languages without a list of their own.
const KEYWORDS: &str = "abstract and as assert async await begin bool boolean break byte case catch char class const \
    continue def default defer del delete do double elif else elsif end ensure enum except export extends extern false \
    final finally float fn for from func function global go goto if impl import in instanceof int interface is lambda \
    let local long loop match mod module mut native new nil none not null of or package pass private protected public \
    raise rescue return self short static struct super switch synchronized then this throw throws trait true try typeof \
    undefined unless until use val var void volatile when where while with yield";

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The words reserved in `language`; none for one without a list. Go's include the predeclared names its code cannot
/// do without.
#[rustfmt::skip]
fn reserved(language: &str) -> Option<&'static str> {
    Some(match language {
        "javascript" | "javascriptreact" => {
            "arguments await break case catch class const continue debugger default delete do else enum eval \
            export extends false finally for function if implements import in instanceof interface let new null \
            package private protected public return static super switch this throw true try typeof undefined var \
            void while with yield"
        }
        "typescript" | "typescriptreact" | "vue" | "svelte" => {
            "arguments await break case catch class const continue debugger default delete do else enum eval \
            export extends false finally for function if implements import in instanceof interface let new null \
            package private protected public return static super switch this throw true try typeof undefined var \
            void while with yield boolean"
        }
        "java" => {
            "_ abstract assert boolean break byte case catch char class const continue default do double else \
            enum extends false final finally float for goto if implements import instanceof int interface long \
            native new null package private protected public return short static strictfp super switch \
            synchronized this throw throws transient true try var void volatile while yield"
        }
        "kotlin" => {
            "as break class continue do else false for fun if in interface is null object package return super \
            this throw true try typealias typeof val var when while"
        }
        "scala" => {
            "abstract case catch class def do else enum export extends false final finally for forSome given if \
            implicit import lazy macro match new null object override package private protected return sealed \
            super then this throw trait true try type val var while with yield"
        }
        "groovy" => {
            "abstract as assert boolean break byte case catch char class const continue def default do double \
            else enum extends false final finally float for goto if implements import in instanceof int \
            interface long native new null package private protected public return short static strictfp super \
            switch synchronized this threadsafe throw throws trait transient true try void volatile while"
        }
        "csharp" => {
            "abstract as await base bool break byte case catch char checked class const continue decimal default \
            delegate do double else enum event explicit extern false finally fixed float for foreach goto if \
            implicit in int interface internal is lock long namespace new null object operator out override \
            params private protected public readonly ref return sbyte sealed short sizeof stackalloc static \
            string struct switch this throw true try typeof uint ulong unchecked unsafe ushort using virtual \
            void volatile while"
        }
        "go" => {
            "break case chan const continue default defer delete else fallthrough false for func go goto if \
            import interface map new nil package range return select struct switch true type var"
        }
        "rust" => {
            "Self abstract as async await become box break const continue crate do dyn else enum extern false \
            final fn for gen if impl in let loop macro match mod move mut override priv pub ref return self \
            static struct super trait true try type typeof unsafe unsized use virtual where while yield"
        }
        "python" => {
            "False None True and as assert async await break class continue def del elif else except finally for \
            from global if import in is lambda nonlocal not or pass raise return try while with yield"
        }
        "ruby" => {
            "BEGIN END __ENCODING__ __FILE__ __LINE__ alias and begin break case class def do else elsif end \
            ensure false for if in module next nil not or redo rescue retry return self super then true undef \
            unless until when while yield"
        }
        "swift" => {
            "Any Self as associatedtype await break case catch class continue default defer deinit do else enum \
            extension fallthrough false fileprivate for func guard if import in init inout internal is let nil \
            operator precedencegroup private protocol public repeat rethrows return self static struct subscript \
            super switch throw throws true try typealias var where while"
        }
        "lua" => {
            "and break do else elseif end false for function goto if in local nil not or repeat return then true \
            until while"
        }
        "elixir" => {
            "after and catch do else end false fn in nil not or rescue true when"
        }
        "dart" => {
            "assert await break case catch class const continue default do else enum extends false final finally \
            for if in is new null rethrow return super switch this throw true try var void while with yield"
        }
        "zig" => {
            "addrspace align allowzero and anyerror anyframe anyopaque anytype asm async await bool break \
            callconv catch comptime comptime_float comptime_int const continue defer else enum errdefer error \
            export extern false fn for if inline isize linksection noalias noinline noreturn nosuspend null \
            opaque or orelse packed pub resume return struct suspend switch test threadlocal true try type \
            undefined union unreachable usingnamespace usize var void volatile while"
        }
        "c" | "cpp" => {
            "NULL alignas alignof and and_eq asm auto bitand bitor bool break case catch char char8_t char16_t \
            char32_t class co_await co_return co_yield compl concept const const_cast consteval constexpr \
            constinit continue decltype default delete do double dynamic_cast else enum explicit export extern \
            false float for friend goto if inline int long mutable namespace new noexcept not not_eq nullptr \
            operator or or_eq private protected public register reinterpret_cast requires restrict return short \
            signed sizeof static static_assert static_cast struct switch template this thread_local throw true \
            try typedef typeid typename typeof typeof_unqual union unsigned using virtual void volatile wchar_t \
            while xor xor_eq"
        }
        _ => return None,
    })
}

/// Whether `name` is reserved in `language`; in one without a list, whether any common language reserves it.
fn keyword(name: &str, language: &str) -> bool {
    match reserved(language) {
        Some(words) => words.split_whitespace().any(|k| k == name),
        None => {
            let lower = name.to_lowercase();
            KEYWORDS.split_whitespace().any(|k| k == lower)
        }
    }
}

struct Token<'a> {
    text: &'a str,
    from: usize,
}

fn tokens(text: &str, offset: usize) -> Vec<Token<'_>> {
    TOKEN.find_iter(text).map(|m| Token { text: m.as_str(), from: offset + m.start() }).collect()
}

/// Tokens of `after` outside the longest common token subsequence with `before`.
fn inserted<'a>(before: &[Token<'_>], after: &'a [Token<'a>]) -> Vec<&'a Token<'a>> {
    let (n, m) = (before.len(), after.len());
    if n * m > 4_000_000 {
        return after.iter().collect();
    }
    let at = |i: usize, j: usize| i * (m + 1) + j;
    let mut lcs = vec![0u32; (n + 1) * (m + 1)];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[at(i, j)] = if before[i].text == after[j].text {
                lcs[at(i + 1, j + 1)] + 1
            } else {
                lcs[at(i + 1, j)].max(lcs[at(i, j + 1)])
            };
        }
    }
    let (mut i, mut j, mut out) = (0, 0, Vec::new());
    while j < m {
        if i < n && before[i].text == after[j].text {
            (i, j) = (i + 1, j + 1);
        } else if i < n && lcs[at(i + 1, j)] >= lcs[at(i, j + 1)] {
            i += 1;
        } else {
            out.push(&after[j]);
            j += 1;
        }
    }
    out
}

/// The name the edit from `before` to `after` introduced and every span of `after` that spells it: the new
/// identifier written at least twice (declaration and use), a server's default name first.
pub fn introduced_name(language: &str, before: &str, after: &str) -> Option<(String, Vec<Range<usize>>)> {
    // The equal prefix has the same bytes in both texts.
    let mut start = before
        .char_indices()
        .zip(after.chars())
        .find(|((_, a), b)| a != b)
        .map_or(before.len().min(after.len()), |((i, _), _)| i);
    let mut end = 0;
    for (a, b) in before[start..].chars().rev().zip(after[start..].chars().rev()) {
        if a != b {
            break;
        }
        end += a.len_utf8();
    }
    while let Some(c) = after[..start].chars().next_back().filter(|c| word(*c)) {
        start -= c.len_utf8();
    }
    let (mut after_to, mut before_to) = (after.len() - end, before.len() - end);
    while let Some(c) = after[after_to..].chars().next().filter(|c| word(*c)) {
        after_to += c.len_utf8();
        before_to += c.len_utf8();
    }
    let old = tokens(before.get(start..before_to)?, start);
    let new = tokens(&after[start..after_to], start);
    let mut by_name: Vec<(&str, Vec<usize>)> = Vec::new();
    for t in inserted(&old, &new) {
        if !identifier(t.text) || keyword(t.text, language) {
            continue;
        }
        match by_name.iter_mut().find(|(n, _)| *n == t.text) {
            Some((_, at)) => at.push(t.from),
            None => by_name.push((t.text, vec![t.from])),
        }
    }
    let score = |(name, at): &(&str, Vec<usize>)| (SERVER_DEFAULT.is_match(name) as usize) * 1000 + at.len();
    let (name, found) = by_name.iter().filter(|(_, at)| at.len() >= 2).max_by_key(|e| score(e))?.clone();
    // The server picked a name free in scope: every plain (non-member) use in the changed region is the new one.
    let spans = new
        .iter()
        .filter(|t| t.text == name)
        .filter(|t| {
            let lead = after[..t.from].trim_end();
            !(lead.ends_with('.') || lead.ends_with("->") || lead.ends_with("::")) || found.contains(&t.from)
        })
        .map(|t| t.from..t.from + name.len())
        .collect();
    Some((name.to_owned(), spans))
}

/// Starts the in-place rename of the name the edit from `before` introduced, at the occurrence around the caret or
/// the first one; false when no such name is found.
pub fn rename_introduced(view: &mut DocView, before: &str, cx: &mut Context<DocView>) -> bool {
    let after = view.state.read(cx).text().to_string();
    let Some((_, spans)) = introduced_name(&view.language, before, &after) else { return false };
    let caret = view.state.read(cx).cursor();
    let at = spans.iter().position(|s| s.start <= caret && caret <= s.end).unwrap_or(0);
    let mut others = spans;
    let primary = others.remove(at);
    crate::rename::begin_spans(view, primary, others, cx);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn name(before: &str, after: &str) -> (String, Vec<&'static str>) {
        let (name, spans) = introduced_name("rust", before, after).unwrap();
        let shown = spans.iter().map(|s| &*after[s.clone()].to_owned().leak()).collect();
        (name, shown)
    }

    #[test]
    fn finds_the_server_name_and_its_uses() {
        let before = "fn main() {\n    let total = 2 * 21 + 1;\n}\n";
        let after = "fn main() {\n    let var_name = 2 * 21;\n    let total = var_name + 1;\n}\n";
        let (n, spans) = name(before, after);
        assert_eq!((n.as_str(), spans.len()), ("var_name", 2));
        let (_, found) = introduced_name("rust", before, after).unwrap();
        assert_eq!(found[0].start, after.find("var_name").unwrap());

        let go_before = "func f() int {\n\treturn len(\"ab\") * 2\n}\n";
        let go_after = "func f() int {\n\tx := len(\"ab\")\n\treturn x * 2\n}\n";
        assert_eq!(name(go_before, go_after).0, "x");

        // A member with the same spelling is not the new local.
        let kt_before = "fun f(p: P) = p.size * 2\n";
        let kt_after = "fun f(p: P): Int {\n    val size = p.size\n    return size * 2\n}\n";
        let (_, found) = introduced_name("kotlin", kt_before, kt_after).unwrap();
        assert!(found.iter().all(|s| !kt_after[..s.start].ends_with('.')));

        assert!(introduced_name("go", "a + b", "a - b").is_none());
    }

    #[test]
    fn a_name_is_checked_against_the_words_of_its_language() {
        for name in ["end", "from", "of", "match", "begin", "fn"] {
            assert!(!keyword(name, "typescript") && !keyword(name, "go"), "{name}");
        }
        for (name, language, reserved) in [
            ("end", "ruby", true),
            ("match", "rust", true),
            ("range", "go", true),
            ("range", "python", false),
            ("lock", "csharp", true),
            ("lock", "java", false),
            ("boolean", "typescript", true),
            ("None", "python", true),
            ("none", "python", false),
            ("Type", "go", false),
            ("CLASS", "php", true),
        ] {
            assert_eq!(keyword(name, language), reserved, "{name} in {language}");
        }
        let (before, after) = ("f(a.module());\n", "let module = a.module();\nf(module);\n");
        assert_eq!(introduced_name("rust", before, after).unwrap().0, "module");
    }
}
