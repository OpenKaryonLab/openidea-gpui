//! Smart Keys › Enter in `/* */` comments (web `editor/core/cm/docComment.ts`): Enter right after a `/**`
//! that opens a new comment closes it with the tags of the declaration below, the caret on the summary
//! line; Enter inside a block comment continues its leading asterisks. The comment handling takes the
//! declaration's tags from the caller, so each language brings its own reader (`c_doc_tags` for C / C++).

use crate::actions::{Out, Sel};
use crate::editor::DocView;
use gpui_kit::{Context, Window};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

/// How far back the opening `/*` of the comment around the caret is looked for.
const OPENER_SCAN: usize = 20_000;
/// How much of the code below a `/**` the declaration readers see.
const DECLARATION: usize = 4_000;

/// What Enter does instead of breaking the line.
#[derive(Debug, PartialEq, Eq)]
pub struct Enter {
    pub range: Range<usize>,
    pub insert: String,
    pub caret: usize,
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |i| at + i)
}

fn floor(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// Enter at `caret` right after a `/**` alone on its line: the comment closed below, with a line per tag
/// `tags` finds in the code under it. `None` after other text, or when the next line already continues a
/// doc block.
pub fn after_opener(text: &str, caret: usize, tags: impl FnOnce(&str) -> Vec<String>) -> Option<Enter> {
    let (start, end) = (line_start(text, caret), line_end(text, caret));
    let before = &text[start..caret];
    if before.trim() != "/**" || !text[caret..end].trim().is_empty() {
        return None;
    }
    let below = if end < text.len() { &text[end + 1..] } else { "" };
    if below[..line_end(below, 0)].trim_start().starts_with('*') {
        return None;
    }
    let indent = &before[..before.len() - before.trim_start_matches([' ', '\t']).len()];
    let summary = format!("\n{indent} * ");
    let mut insert = summary.clone();
    for tag in tags(&below[..floor(below, DECLARATION)]) {
        insert.push_str(&format!("\n{indent} * {tag}"));
    }
    insert.push_str(&format!("\n{indent} */"));
    Some(Enter { range: caret..caret, insert, caret: caret + summary.len() })
}

/// The `/*` that opens the comment around `caret`, when `is_code` says that `/*` is in code (not in a
/// string or a line comment).
pub fn opener(text: &str, caret: usize, is_code: impl FnOnce(usize) -> bool) -> Option<usize> {
    let from = floor(text, caret.saturating_sub(OPENER_SCAN));
    let open = from + text[from..caret].rfind("/*")?;
    (!text[open + 2..caret].contains("*/") && is_code(open)).then_some(open)
}

/// Enter inside the `/* */` comment opened at `open`, on its first line or on a line that starts with `*`:
/// the new line starts with `* ` under the comment's asterisks, as IDEA's leading asterisks do.
pub fn in_block_comment(text: &str, caret: usize, open: usize) -> Option<Enter> {
    let (start, end) = (line_start(text, caret), line_end(text, caret));
    let (before, after) = (&text[start..caret], &text[caret..end]);
    let prefix = if open >= start {
        // The opening line: the asterisks go one column right of the `/`.
        let lead: String = text[start..open].chars().map(|c| if c == '\t' { '\t' } else { ' ' }).collect();
        lead + " "
    } else {
        let line = &text[start..end];
        let blank = line.len() - line.trim_start_matches([' ', '\t']).len();
        if !line[blank..].starts_with('*') || line[blank..].starts_with("*/") || blank + 1 > before.len() {
            return None;
        }
        line[..blank].to_string()
    };
    let rest = after.trim_start();
    let insert = if rest.starts_with("*/") { format!("\n{prefix}* \n{prefix}") } else { format!("\n{prefix}* ") };
    // Spaces around the break go, as a plain Enter drops them.
    let from = caret - (before.len() - before.trim_end().len());
    let to = caret + (after.len() - rest.len());
    Some(Enter { range: from..to, caret: from + 1 + prefix.len() + 2, insert })
}

macro_rules! regex {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).unwrap());
    };
}

regex!(
    C_SPECIFIERS,
    r"^(static|inline|extern|virtual|explicit|constexpr|consteval|friend|const|volatile|unsigned|signed|long|short|struct|enum|union|\[\[[^\]]*\]\])\s+"
);
// `Type name`, `Type *name`, `Type Class::name`, or a lone `Name` / `~Name` for constructors.
regex!(C_HEAD, r"^(?:([\w:<>,\s*&]+?)\s*([*&]+\s*|\s+))?((?:[\w:]*(?:<[^()]*>)?::)?~?\w+)$");
regex!(C_STATEMENT, r"^(return|if|while|for|switch|sizeof|case|else|do|new|delete|throw|goto)$");
regex!(C_TAIL, r"^\s*(const\s*)?(noexcept\s*)?(override\s*)?(->\s*[^{;]+)?(:[^{;]*)?\s*(\{|;|$)");
regex!(PARAM_NAME, r"(\w+)\s*(\[[^\]]*\]\s*)*$");

/// Index just past the bracket matching the one at `open` (`(`, `<` or `[`).
fn closing(text: &str, open: usize) -> Option<usize> {
    let mut stack = Vec::new();
    for (i, c) in text[open..].char_indices() {
        match c {
            '(' => stack.push(')'),
            '<' => stack.push('>'),
            '[' => stack.push(']'),
            _ if stack.last() == Some(&c) => {
                stack.pop();
                if stack.is_empty() {
                    return Some(open + i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// `params` split at its top-level commas (`<>` counted as brackets too when `angles`), blanks dropped.
fn split_top_level(params: &str, angles: bool) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0i32, 0);
    for (i, c) in params.char_indices() {
        match c {
            '(' | '[' => depth += 1,
            '<' if angles => depth += 1,
            ')' | ']' => depth -= 1,
            '>' if angles => depth -= 1,
            ',' if depth == 0 => {
                out.push(&params[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&params[start..]);
    out.retain(|p| !p.trim().is_empty());
    out
}

/// Doxygen tags for the C / C++ function declared at the start of `text`: `@param` per named parameter
/// (default values and arrays dropped, `void` and `...` skipped) and `@return` unless it returns `void` or
/// is a constructor / destructor. A type, a call or a statement gets none.
pub fn c_doc_tags(text: &str) -> Vec<String> {
    let mut s = text.trim_start();
    if s.starts_with("template") && s["template".len()..].trim_start().starts_with('<') {
        let Some(end) = closing(s, s.find('<').unwrap_or(0)) else { return vec![] };
        s = s[end..].trim_start();
    }
    while let Some(m) = C_SPECIFIERS.find(s) {
        s = &s[m.end()..];
    }
    let Some(open) = s.find('(') else { return vec![] };
    let Some(m) = C_HEAD.captures(s[..open].trim()) else { return vec![] };
    let group = |i: usize| m.get(i).map_or("", |g| g.as_str());
    let first_word = group(1).split_whitespace().next().unwrap_or("");
    if C_STATEMENT.is_match(group(3)) || C_STATEMENT.is_match(first_word) {
        return vec![];
    }
    let Some(end) = closing(s, open) else { return vec![] };
    if !C_TAIL.is_match(&s[end..]) {
        return vec![];
    }
    let mut tags: Vec<String> = split_top_level(&s[open + 1..end - 1], true)
        .into_iter()
        .filter_map(|p| {
            let t = p.split('=').next().unwrap_or("").trim();
            if t.is_empty() || t == "void" || t == "..." {
                return None;
            }
            // A parameter without a name (`int`) has nothing to document.
            let name = PARAM_NAME.captures(t)?.get(1)?.as_str();
            t.contains([' ', '\t', '\n', '*', '&']).then(|| format!("@param {name}"))
        })
        .collect();
    let returns = group(1).trim();
    if !returns.is_empty() && !(returns == "void" && !group(2).contains('*')) {
        tags.push("@return".into());
    }
    tags
}

/// The doc tags of the declaration at the start of `code` in a file of `path`'s language.
fn tags_for(path: &std::path::Path, code: &str) -> Vec<String> {
    if crate::lsp::is_c_family(path) { c_doc_tags(code) } else { vec![] }
}

/// Whether `caret` is right after a `///` alone on its line.
pub fn opens_xml_doc(text: &str, caret: usize) -> bool {
    text[line_start(text, caret)..caret].trim_start_matches([' ', '\t']) == "///"
        && text[caret..line_end(text, caret)].trim().is_empty()
}

/// The stub a language server answered with: `$0` is where the caret goes.
pub fn stub_edit(text: &gpui_kit::component::input::Rope, edit: &ide_core::TextEdit) -> Out {
    let at = |p| crate::lsp::offset_of(text, p);
    let range = at(edit.range.start)..at(edit.range.end);
    let stub = edit.new_text.replace("\r\n", "\n");
    let caret = stub.find("$0").unwrap_or(stub.len());
    Out { sels: vec![Sel::caret(range.start + caret)], edits: vec![(range, stub.replacen("$0", "", 1))] }
}

/// Smart Keys › Insert documentation comment stub.
pub(crate) fn stubs_on(view: &DocView) -> bool {
    let read = |s: &ide_core::settings::Settings| s.editor.smart_keys.insert_doc_stub;
    match view.backend.host.project(&view.backend.window) {
        Ok(project) => project.settings.read_effective(read),
        Err(_) => view.backend.host.global_settings.read_effective(read),
    }
}

/// Enter in a C# `///` line: the next line stays documentation and takes what is after the caret, as a split
/// `<summary></summary>` needs.
pub fn in_xml_doc(text: &str, caret: usize) -> Option<Enter> {
    let (start, end) = (line_start(text, caret), line_end(text, caret));
    let line = &text[start..end];
    let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
    let body = line[indent.len()..].strip_prefix("///").filter(|b| !b.starts_with('/'))?;
    if caret < end - body.len() {
        return None;
    }
    let rest = &text[caret..end];
    let insert = format!("\n{indent}/// ");
    let at = caret + insert.len();
    Some(Enter { range: caret..end - rest.trim_start_matches([' ', '\t']).len(), insert, caret: at })
}

/// Enter in the editor: the stub after `/**` (Smart Keys › Insert documentation comment stub), else the
/// asterisks of a block comment. False when neither applies and Enter breaks the line as usual.
pub(crate) fn enter(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    let csharp = view.language == "csharp";
    if view.read_only || !(csharp || crate::lsp::is_c_family(&view.path)) {
        return false;
    }
    let (text, caret) = {
        let s = view.state.read(cx);
        let sels = crate::actions::selections(s);
        if s.completion_menu_state().open || sels.len() != 1 || sels[0].anchor != sels[0].head {
            return false;
        }
        (s.text().to_string(), sels[0].head)
    };
    let path = view.path.clone();
    let edit = if csharp {
        in_xml_doc(&text, caret)
    } else {
        stubs_on(view).then(|| after_opener(&text, caret, |code| tags_for(&path, code))).flatten().or_else(|| {
            let is_code = |open: usize| crate::cppgen::mask_code(&format!("{}x", &text[..open])).ends_with('x');
            in_block_comment(&text, caret, opener(&text, caret, is_code)?)
        })
    };
    let Some(edit) = edit else { return false };
    view.state.update(cx, |s, cx| {
        let out = Out { edits: vec![(edit.range, edit.insert)], sels: vec![Sel::caret(edit.caret)] };
        crate::actions::apply(s, out, window, cx);
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// `|` marks the caret; the text after Enter, with `|` at the new caret.
    fn enter(text: &str, tags: impl FnOnce(&str) -> Vec<String>) -> Option<String> {
        let at = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let e = after_opener(&text, at, tags)?;
        let mut out = text.clone();
        out.replace_range(e.range.clone(), &e.insert);
        out.insert(e.caret, '|');
        Some(out)
    }

    fn block(text: &str) -> Option<String> {
        let at = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let is_code = |open: usize| crate::cppgen::mask_code(&format!("{}x", &text[..open])).ends_with('x');
        let e = in_block_comment(&text, at, opener(&text, at, is_code)?)?;
        let mut out = text.clone();
        out.replace_range(e.range.clone(), &e.insert);
        out.insert(e.caret, '|');
        Some(out)
    }

    #[test]
    fn a_split_csharp_summary_stays_documentation() {
        let split = |text: &str| {
            let at = text.find('|').unwrap();
            let mut text = text.replacen('|', "", 1);
            let e = in_xml_doc(&text, at)?;
            text.replace_range(e.range, &e.insert);
            text.insert(e.caret, '|');
            Some(text)
        };
        assert_eq!(
            split("  /// <summary>| </summary>\n  int A;").as_deref(),
            Some("  /// <summary>\n  /// |</summary>\n  int A;")
        );
        assert_eq!(split("/// text|").as_deref(), Some("/// text\n/// |"));
        for no in ["// text|", "|/// text", "//// text|", "int a; /// b|"] {
            assert_eq!(split(no), None, "{no}");
        }
        assert!(opens_xml_doc("a\n\t///\nint A;", 6));
        for (text, at) in [("////", 4), ("x ///", 5), ("///a", 3), ("//", 2)] {
            assert!(!opens_xml_doc(text, at), "{text}");
        }
    }

    #[test]
    fn a_c_function_gets_its_parameters_and_return_value() {
        assert_eq!(
            enter("/**|\nint add(int a, int b) { return a + b; }", c_doc_tags).as_deref(),
            Some("/**\n * |\n * @param a\n * @param b\n * @return\n */\nint add(int a, int b) { return a + b; }")
        );
        assert_eq!(
            c_doc_tags("static const char *name(const struct S *s, size_t n[]);"),
            ["@param s", "@param n", "@return"]
        );
        assert!(c_doc_tags("void run(void) {}").is_empty());
        assert_eq!(
            c_doc_tags("void *alloc(size_t size, int flags = 0) {}"),
            ["@param size", "@param flags", "@return"]
        );
        assert_eq!(
            c_doc_tags("template <typename T> std::vector<T> Box<T>::take(const T &x, ...) const {"),
            ["@param x", "@return"]
        );
        assert_eq!(c_doc_tags("explicit Widget(int w) : w_(w) {}"), ["@param w"]);
        assert_eq!(c_doc_tags("Widget(int w) {}"), ["@param w"]);
        assert_eq!(c_doc_tags("~Widget();"), Vec::<String>::new());
        assert_eq!(c_doc_tags("int add(int a, int b = 2);"), ["@param a", "@param b", "@return"]);
        assert!(c_doc_tags("struct S { int a; };").is_empty());
        assert!(c_doc_tags("return add(a, b);").is_empty());
        assert!(c_doc_tags("printf(\"%d\", x);").is_empty());
    }

    #[test]
    fn the_stub_takes_the_indent_of_its_line_and_closes_above_anything_else() {
        assert_eq!(
            enter("class A {\n    /**|\n    virtual bool ok(int n) const override;\n};", c_doc_tags).as_deref(),
            Some(
                "class A {\n    /**\n     * |\n     * @param n\n     * @return\n     */\n    virtual bool ok(int n) const override;\n};"
            )
        );
        assert_eq!(enter("/**|\nstruct A {};", c_doc_tags).as_deref(), Some("/**\n * |\n */\nstruct A {};"));
        assert_eq!(enter("/**|", c_doc_tags).as_deref(), Some("/**\n * |\n */"));
    }

    #[test]
    fn only_a_lone_opener_of_a_new_comment_gets_a_stub() {
        assert_eq!(enter("/**|\n * old\n */\nint f();", c_doc_tags), None);
        assert_eq!(enter("int a = 1; /**|", c_doc_tags), None);
        assert_eq!(enter("/** x|", c_doc_tags), None);
    }

    #[test]
    fn enter_in_a_block_comment_continues_its_asterisks() {
        assert_eq!(block("/**|\n * old\n */").as_deref(), Some("/**\n * |\n * old\n */"));
        assert_eq!(block("  /* one|").as_deref(), Some("  /* one\n   * |"));
        assert_eq!(block("/*\n * one |two\n */").as_deref(), Some("/*\n * one\n * |two\n */"));
        assert_eq!(block("\t/*\n\t * one|*/").as_deref(), Some("\t/*\n\t * one\n\t * |\n\t */"));
        assert_eq!(block("/* done */ int x;|"), None);
        assert_eq!(block("/*\n  text|\n */"), None);
        assert_eq!(block("const char *s = \"/*\";|"), None);
        assert_eq!(block("// a /* b|"), None);
    }
}
