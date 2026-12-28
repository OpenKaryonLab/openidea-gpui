//! Smart Keys › Enter in `/* */` comments (web `editor/core/cm/docComment.ts`): Enter right after a `/**`
//! that opens a new comment closes it with the tags of the declaration below, the caret on the summary
//! line; Enter inside a block comment continues its leading asterisks. The comment handling takes the
//! declaration's tags from the caller, so each language brings its own reader (`c_doc_tags` for C / C++, `java_doc_tags`
//! for Java, which also has a stub for the `///` of a Markdown comment, JEP 467).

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
    r"^(static|inline|extern|virtual|explicit|constexpr|consteval|friend|const|volatile|struct|enum|union|\[\[[^\]]*\]\])\s+"
);
// `Type name`, `Type *name`, `Type Class::name`, or a lone `Name` / `~Name` for constructors.
regex!(C_HEAD, r"^(?:([\w:<>,\s*&]+?)\s*([*&]+\s*|\s+))?((?:[\w:]*(?:<[^()]*>)?::)?~?\w+)$");
regex!(C_STATEMENT, r"^(return|if|while|for|switch|sizeof|case|else|do|new|delete|throw|goto)$");
regex!(
    C_TAIL,
    r"^\s*(const\s*)?(noexcept\s*)?(override\s*)?(final\s*)?(->\s*[^{;]+)?(:[^{;]*)?(=\s*(0|default|delete)\s*)?\s*(\{|;|$)"
);
regex!(PARAM_NAME, r"(\w+)\s*(?:\[[^\]]*\]\s*)*$");
// Words of a parameter that alone are not its type, so what follows them may be: `const Foo`, `_In_ HWND`.
regex!(
    C_QUALIFIER,
    r"^(?:const|volatile|register|restrict|__restrict|__restrict__|_Nonnull|_Nullable|_Atomic|_[A-Z]\w*_|struct|enum|union|class|typename)$"
);
// Words that end an unnamed parameter's type: `unsigned int`.
regex!(
    C_BUILTIN_TYPE,
    r"^(?:void|bool|_Bool|char|wchar_t|char8_t|char16_t|char32_t|short|int|long|float|double|signed|unsigned|__int64|__int128|auto)$"
);
// `int (*cmp)(int, int)`, `int (&row)[3]`, `int (Foo::*method)(int)`, `void (^done)(int)`.
regex!(C_NESTED_NAME, r"^[^(]*\(\s*(?:[\w:]+\s*)?[*&^]([\w\s*&^]*)(?:\[[^\]]*\]\s*)*\)\s*[(\[]");
regex!(C_COMMENT_OR_ATTRIBUTE, r"(?s)/\*.*?\*/|//[^\n]*|\[\[.*?\]\]");
regex!(C_TEMPLATE_ARGUMENTS, r"<[^<>]*>");

/// The name of the C / C++ parameter `param`; none for `const Foo` or `int (*)(int)`.
fn c_param_name(param: &str) -> Option<String> {
    let mut s = param.to_owned();
    // Template arguments hold types and expressions of their own.
    while C_TEMPLATE_ARGUMENTS.is_match(&s) {
        s = C_TEMPLATE_ARGUMENTS.replace_all(&s, " ").into_owned();
    }
    let s = s.split('=').next().unwrap_or("").trim();
    if let Some(nested) = C_NESTED_NAME.captures(s) {
        let name = nested[1].trim_end().rsplit(|c: char| !c.is_alphanumeric() && c != '_').next()?.to_owned();
        return (!name.is_empty() && !C_QUALIFIER.is_match(&name)).then_some(name);
    }
    let found = PARAM_NAME.captures(s)?;
    let name = &found[1];
    if C_QUALIFIER.is_match(name) || C_BUILTIN_TYPE.is_match(name) {
        return None;
    }
    let kind = &s[..found.get(1)?.start()];
    let typed =
        kind.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| !w.is_empty() && !C_QUALIFIER.is_match(w));
    (typed && !kind.ends_with("::")).then(|| name.to_owned())
}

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
    // Brackets and commas in a default value's string or in a comment are no part of the signature.
    let masked = crate::cppgen::mask_code(text);
    let plain = C_COMMENT_OR_ATTRIBUTE.replace_all(&masked, " ");
    let mut s = plain.trim_start();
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
    let list = split_top_level(&s[open + 1..end - 1], true);
    // `unsigned count(0);` is a variable.
    if list.iter().any(|p| p.trim_start().starts_with(|c: char| c.is_ascii_digit() || "-\"'".contains(c))) {
        return vec![];
    }
    let mut tags: Vec<String> =
        list.into_iter().filter_map(c_param_name).map(|name| format!("@param {name}")).collect();
    let returns = group(1).trim();
    if !returns.is_empty() && !(returns == "void" && !group(2).contains('*')) {
        tags.push("@return".into());
    }
    tags
}

regex!(JAVA_LITERAL, r#"//[^\n]*|(?s:/\*.*?\*/)|(?s:"""(?:\\.|[^\\])*?""")|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'"#);
regex!(JAVA_ANNOTATION, r"^@[\w.]+\s*");
regex!(
    JAVA_MODIFIER,
    r"^(?:public|protected|private|static|final|abstract|synchronized|native|default|strictfp|sealed|non-sealed|transient|volatile)\s+"
);
regex!(JAVA_TYPE, r"^(class|interface|record|enum|@interface)\s+\w+\s*");
// `Type name` for a method, a lone `Name` for a constructor.
regex!(JAVA_HEAD, r"^(?:([\w$.]+(?:\s*<.*>)?(?:\s*\[\s*\])*)\s+)?([\w$]+)$");
regex!(JAVA_STATEMENT, r"^(?:return|throw|new|else|case|yield|assert)$");
regex!(JAVA_THROWS, r"^\s*throws\s+([\w$.,\s<>]+?)\s*(?:\{|;|$)");

/// Java code with its strings emptied and its comments blanked. A comment `code` starts with stays, as what follows it
/// already has its comment.
fn without_java_literals(code: &str) -> String {
    let start = code.len() - code.trim_start().len();
    let replaced = JAVA_LITERAL.replace_all(code, |m: &regex::Captures| match &m[0] {
        comment if comment.starts_with('/') && m.get(0).is_some_and(|g| g.start() == start) => comment.to_owned(),
        comment if comment.starts_with('/') => " ".to_owned(),
        _ => "\"\"".to_owned(),
    });
    replaced.into_owned()
}

/// Whether what stands at `at` in Java's `text` is code: not inside a string, a character or a comment.
fn is_java_code(text: &str, at: usize) -> bool {
    !JAVA_LITERAL.find_iter(text).take_while(|m| m.start() < at).any(|m| at < m.end())
}

/// `@param` / `@return` / `@throws` for the Java declaration at the start of `text`, in the order IDEA lists them.
pub fn java_doc_tags(text: &str) -> Vec<String> {
    read_java_tags(&without_java_literals(text)).unwrap_or_default()
}

fn read_java_tags(code: &str) -> Option<Vec<String>> {
    let mut s = code.trim_start();
    loop {
        if let Some(m) = JAVA_ANNOTATION.find(s).filter(|m| !m.as_str().starts_with("@interface")) {
            s = &s[m.end()..];
            if s.starts_with('(') {
                s = s[closing(s, 0)?..].trim_start();
            }
        } else if let Some(m) = JAVA_MODIFIER.find(s) {
            s = &s[m.end()..];
        } else {
            break;
        }
    }
    let inner = |list: &str| list[1..list.len() - 1].to_owned();
    // The names of `<T extends A, U>`.
    let generics = |rest: &mut &str| -> Option<Vec<String>> {
        if !rest.starts_with('<') {
            return Some(Vec::new());
        }
        let end = closing(rest, 0)?;
        let list = inner(&rest[..end]);
        *rest = rest[end..].trim_start();
        let name = |p: &str| p.trim_start().split(|c: char| !c.is_alphanumeric() && c != '_').next().map(str::to_owned);
        let names = split_top_level(&list, true).into_iter().filter_map(name).filter(|n| !n.is_empty());
        Some(names.map(|n| format!("@param <{n}>")).collect())
    };
    let params = |list: &str| -> Vec<String> {
        let list = inner(list);
        let names =
            split_top_level(&list, true).into_iter().filter_map(|p| Some(PARAM_NAME.captures(p.trim())?[1].to_owned()));
        names.map(|n| format!("@param {n}")).collect()
    };
    if let Some(kind) = JAVA_TYPE.captures(s) {
        let mut rest = &s[kind[0].len()..];
        let generics = generics(&mut rest)?;
        // A record's components come first.
        let list = (&kind[1] == "record" && rest.starts_with('(')).then(|| closing(rest, 0)).flatten();
        let mut tags = list.map_or_else(Vec::new, |end| params(&rest[..end]));
        tags.extend(generics);
        return Some(tags);
    }
    let mut rest = s;
    let generics = generics(&mut rest)?;
    let open = rest.find('(')?;
    let head = JAVA_HEAD.captures(rest[..open].trim())?;
    let returned = head.get(1).map(|m| m.as_str());
    if returned.is_some_and(|word| JAVA_STATEMENT.is_match(word)) {
        return None;
    }
    let end = closing(rest, open)?;
    let mut tags = params(&rest[open..end]);
    tags.extend(generics);
    if returned.is_some_and(|ty| ty != "void") {
        tags.push("@return".into());
    }
    if let Some(thrown) = JAVA_THROWS.captures(&rest[end..]) {
        let list = thrown.get(1).map_or("", |m| m.as_str());
        tags.extend(split_top_level(list, true).into_iter().map(|t| format!("@throws {}", t.trim())));
    }
    Some(tags)
}

/// Whether the line comment at `at` stands right above a Java declaration that can have tags.
fn above_java_declaration(text: &str, at: usize) -> bool {
    const KINDS: &[&str] = &[
        "method_declaration",
        "constructor_declaration",
        "class_declaration",
        "interface_declaration",
        "record_declaration",
    ];
    let above = |root: tree_sitter::Node<'_>| {
        let comment = root.descendant_for_byte_range(at, at + 3).filter(|n| n.kind() == "line_comment")?;
        comment.next_sibling().filter(|next| KINDS.contains(&next.kind())).map(|_| ())
    };
    crate::smartkeys::parsed("java", text, above).is_some()
}

/// Enter after a `///` alone above a Java declaration: its tags go on `///` lines below, the caret stays on the summary
/// line. `None` without tags to add.
fn after_markdown_opener(text: &str, caret: usize) -> Option<Enter> {
    let (start, end) = (line_start(text, caret), line_end(text, caret));
    let line = &text[start..end];
    let slashes = line.len() - line.trim_start_matches([' ', '\t']).len();
    let opener = start + slashes + 3;
    if line[slashes..].trim_end() != "///" || caret < opener {
        return None;
    }
    // A line of a comment that goes on above or below is not the start of one.
    let is_doc = |line: &str| line.trim_start().starts_with("///");
    let below = text.get(end + 1..).unwrap_or("");
    let above = text[..start].strip_suffix('\n').unwrap_or("");
    if is_doc(&above[line_start(above, above.len())..]) || is_doc(&below[..line_end(below, 0)]) {
        return None;
    }
    if !above_java_declaration(text, opener - 3) {
        return None;
    }
    let tags = java_doc_tags(&below[..floor(below, DECLARATION)]);
    if tags.is_empty() {
        return None;
    }
    let lines = tags.iter().map(|tag| format!("\n{}/// {tag}", &line[..slashes]));
    Some(Enter { range: opener..end, insert: format!(" {}", lines.collect::<String>()), caret: opener + 1 })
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

/// Whether the `///` line around `caret` is a comment of a Java file and not a line of a text block.
fn in_java_comment(text: &str, caret: usize) -> bool {
    let start = line_start(text, caret);
    let at = start + text[start..].len() - text[start..].trim_start_matches([' ', '\t']).len();
    let comment = |root: tree_sitter::Node<'_>| {
        root.descendant_for_byte_range(at, at + 3).filter(|n| n.kind() == "line_comment").map(|_| ())
    };
    crate::smartkeys::parsed("java", text, comment).is_some()
}

/// Enter in a C# or Java `///` line: the next line stays documentation and takes what is after the caret, as a split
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
/// asterisks of a block comment; in YAML and JavaScript, the indent the editor's rules do not know. False when neither
/// applies and Enter breaks the line as usual.
pub(crate) fn enter(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    let (csharp, java) = (view.language == "csharp", view.language == "java");
    let yaml = view.language == "yaml";
    let script = crate::jschain::has_scripts(&view.language);
    if view.read_only || !(csharp || java || yaml || script || crate::lsp::is_c_family(&view.path)) {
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
    let edit = if csharp {
        in_xml_doc(&text, caret)
    } else if java {
        let stub = || after_markdown_opener(&text, caret).or_else(|| after_opener(&text, caret, java_doc_tags));
        let stub = stubs_on(view).then(stub).flatten();
        stub.or_else(|| in_xml_doc(&text, caret).filter(|_| in_java_comment(&text, caret)))
            .or_else(|| in_block_comment(&text, caret, opener(&text, caret, |open| is_java_code(&text, open))?))
    } else if yaml {
        crate::yamlenter::enter(&text, caret, &view.indent.unit())
    } else if script {
        crate::jschain::enter(&view.language, &text, caret, &view.indent.unit())
    } else {
        stubs_on(view).then(|| after_opener(&text, caret, c_doc_tags)).flatten().or_else(|| {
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
        let java = "class A {\n  /// text\n  String s = \"\"\"\n    /// text\n    \"\"\";\n}";
        assert!(in_java_comment(java, java.find("text").unwrap()));
        assert!(!in_java_comment(java, java.rfind("text").unwrap()), "a line of a text block");
        for (text, at) in [("////", 4), ("x ///", 5), ("///a", 3), ("//", 2)] {
            assert!(!opens_xml_doc(text, at), "{text}");
        }
    }

    #[test]
    fn a_java_declaration_gets_its_tags() {
        for (code, tags) in [
            ("public String greet(String name, int times) {", "@param name|@param times|@return"),
            (
                "@Override\n@SuppressWarnings({\"a\", \")\"})\npublic static <K, V extends Comparable<V>> Map<K, List<V>> \
                 group(final Map<K, V> in, String... rest) throws IOException, java.sql.SQLException {",
                "@param in|@param rest|@param <K>|@param <V>|@return|@throws IOException|@throws java.sql.SQLException",
            ),
            ("void run() {", ""),
            ("public App(int port, String[] args) {", "@param port|@param args"),
            ("int f(int a /* the (first) */, int b);", "@param a|@param b|@return"),
            ("public final class Box<T extends Number> {", "@param <T>"),
            ("public record Point<T>(int x, T y) {", "@param x|@param y|@param <T>"),
            ("class Plain {", ""),
            ("private int count = 0;", ""),
            ("return foo(x);", ""),
            ("/** done */ int f(int a);", ""),
        ] {
            assert_eq!(java_doc_tags(code).join("|"), tags, "{code}");
        }
    }

    #[test]
    fn a_java_markdown_comment_gets_the_tags_of_the_declaration() {
        let enter = |text: &str| {
            let at = text.find('|').unwrap();
            let mut text = text.replacen('|', "", 1);
            let e = after_markdown_opener(&text, at)?;
            text.replace_range(e.range, &e.insert);
            text.insert(e.caret, '|');
            Some(text)
        };
        let method = "    int f(String a, int b) throws IOException;\n}";
        for typed in ["///|", "/// |", "///|  "] {
            let expected = format!(
                "interface A {{\n    /// |\n    /// @param a\n    /// @param b\n    /// @return\n    /// @throws \
                 IOException\n{method}"
            );
            assert_eq!(enter(&format!("interface A {{\n    {typed}\n{method}")), Some(expected), "{typed}");
        }
        assert_eq!(
            enter("///|\nrecord P<T>(int x) {}").as_deref(),
            Some("/// |\n/// @param x\n/// @param <T>\nrecord P<T>(int x) {}")
        );
        let class = |line: &str| format!("class A {{\n{line}\n@X public A(int a) {{}}\n}}");
        assert!(enter(&class("///|")).is_some());
        for text in [
            "///|\nclass A {}".to_owned(),
            "///|".to_owned(),
            class("/// Summary|"),
            class("//|/"),
            class("////|"),
            class("/// Summary\n///|"),
            class("///|\n/// @param a the a"),
            // Code that only looks like a declaration, and a text block.
            "enum Color {\n    ///|\n    RED(255, 0, 0);\n}".to_owned(),
            "class A { void f() {\n    ///|\n    if (ready) {}\n} }".to_owned(),
            "class A { void f() {\n    ///|\n    work(a, b);\n} }".to_owned(),
            "class A { String s = \"\"\"\n    ///|\n    int f(int a);\n    \"\"\"; }".to_owned(),
        ] {
            assert_eq!(enter(&text), None, "{text}");
        }
        assert!(is_java_code("String s = \"a\"; /*", 16));
        assert!(!is_java_code("String s = \"\"\"\n \" /* \"\"\";", 18));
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
        assert_eq!(
            c_doc_tags("int f(char open = '(', const char *sep = \"),(\", /* a (note, */ int n = 0) {"),
            ["@param open", "@param sep", "@param n", "@return"]
        );
        assert!(c_doc_tags("struct S { int a; };").is_empty());
        assert!(c_doc_tags("return add(a, b);").is_empty());
        assert!(c_doc_tags("printf(\"%d\", x);").is_empty());
    }

    #[test]
    fn a_c_stub_lists_only_the_named_parameters() {
        for (code, names) in [
            ("void f(unsigned int, const Foo, struct S, const ns::Foo &, long long, char *const, Args &&...);", ""),
            ("void f(std::map<int, Foo>, const std::vector<int>, [[maybe_unused]] Foo);", ""),
            (
                "void f(unsigned flags, const Foo foo, struct S s, ns::Foo &&ref, char *const p, Args &&...args);",
                "flags foo s ref p args",
            ),
            (
                "void f([[maybe_unused]] int n, std::enable_if_t<N == 1, int> m, const std::map<int, Foo>&byId);",
                "n m byId",
            ),
            ("void f(int (*cmp)(int, int), int n);", "cmp n"),
            ("void f(int (*const table[4])(void), int (&row)[3], int (Foo::*method)(int) const);", "table row method"),
            ("void f(void (^done)(int code), void (*)(int code), int (*)[3]);", "done"),
            ("void f(std::function<void (*(int))(int)> make, void (*cb)(int) = nullptr);", "make cb"),
            ("void f(decltype((*fn)()) result, int each(int (*inner)(int)), int n);", "result n"),
            ("void f(_In_ HINSTANCE /*app*/, _In_opt_ HINSTANCE, _In_ LPWSTR cmd /*line*/);", "cmd"),
            ("void f(int a /* in */, sqlite3 **db /* out, may be 0 */\n);", "a db"),
            ("void f(int a, // in\n  int b // out (may be 0)\n);", "a b"),
        ] {
            let expected: Vec<String> = names.split_whitespace().map(|n| format!("@param {n}")).collect();
            assert_eq!(c_doc_tags(code), expected, "{code}");
        }
        for code in [
            "unsigned f(int a);",
            "static long f(int a) {",
            "short f(int a);",
            "unsigned long long f(int a);",
            "virtual int f(int a) const = 0;",
            "int f(int a) const noexcept override final;",
        ] {
            assert_eq!(c_doc_tags(code), ["@param a", "@return"], "{code}");
        }
        assert_eq!(c_doc_tags("Widget(const Widget &other) = delete;"), ["@param other"]);
        for code in
            ["unsigned x = f(a);", "static unsigned count(0);", "std::string s(\"a\", n);", "unsigned (*f)(int a);"]
        {
            assert!(c_doc_tags(code).is_empty(), "{code}");
        }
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
