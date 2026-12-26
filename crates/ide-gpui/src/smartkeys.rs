//! Smart Keys that only read the text (IDEA's Editor › General › Smart Keys): what Enter,
//! Backspace, Tab, Paste, Start New Line and some typed characters do in YAML, JSON, Python, JavaScript, markup and
//! Markdown.
//! One module per language has the edits as pure functions; this applies them to the editor.

pub mod attrs;
pub mod json;
pub mod python;
pub mod statement;
pub mod template;
pub mod yaml;

use crate::actions::{Out, Sel, selections, smart};
use crate::editor::DocView;
use gpui_kit::{Context, Window};
use ide_language::markdown_table;
pub use ide_language::{Change, markup};

fn is_markdown(language: &str) -> bool {
    matches!(language, "markdown" | "mdx")
}

pub(crate) fn syntax() -> &'static ide_language::Syntax {
    static SYNTAX: std::sync::LazyLock<ide_language::Syntax> = std::sync::LazyLock::new(ide_language::Syntax::new);
    &SYNTAX
}

/// `f` on the syntax tree of `text`; `None` for a language without a grammar and for a big text, which would be
/// parsed again on every key.
pub(crate) fn parsed<R>(language: &str, text: &str, f: impl FnOnce(tree_sitter::Node<'_>) -> Option<R>) -> Option<R> {
    if text.len() > 1 << 20 {
        return None;
    }
    let language = ide_core::LanguageId::new(language);
    syntax().with_parsed(&language, text, &|| false, |p| f(p.tree.root_node())).ok().flatten()
}

/// What typing just added and the next key may take back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Added {
    /// The caret after it, and `DocView::edits` then.
    caret: usize,
    edits: u64,
    what: What,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum What {
    /// The quotes of an attribute's value, around the caret.
    Quotes,
    /// A parameter of that length before the caret.
    Parameter(usize),
}

fn one_caret(view: &DocView, cx: &Context<DocView>) -> Option<(String, usize)> {
    let state = view.state.read(cx);
    match selections(state).as_slice() {
        [one] if one.anchor == one.head => Some((state.text().to_string(), one.head)),
        _ => None,
    }
}

fn make(view: &mut DocView, change: Change, window: &mut Window, cx: &mut Context<DocView>) {
    let out = Out { edits: change.edits, sels: vec![Sel::caret(change.caret)] };
    view.state.update(cx, |s, cx| crate::actions::apply(s, out, window, cx));
}

/// Enter in the editor; false when nothing applies and it breaks the line as usual.
pub(crate) fn enter(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    let language = view.language.as_str();
    if view.read_only || !matches!(language, "yaml" | "json" | "jsonc" | "python") {
        return false;
    }
    if view.state.read(cx).completion_menu_state().open {
        return false;
    }
    let Some((text, caret)) = one_caret(view, cx) else { return false };
    let (smart_indent, comma, parentheses) = smart(view, |s| {
        let k = &s.editor.smart_keys;
        (k.smart_indent, k.json_comma_on_enter, k.parenthesize_python_on_enter)
    });
    let change = match language {
        "yaml" => smart_indent.then(|| yaml::enter(&text, caret)).flatten(),
        "python" => {
            let unit = python::Unit {
                tabs: !view.indent.insert_spaces,
                tab: view.indent.tab_size.max(1),
                width: view.indent.width(),
            };
            python::enter(&text, caret, parentheses, smart_indent, unit)
        }
        _ => comma.then(|| json::enter(&text, caret, &view.indent.unit())).flatten(),
    };
    let Some(change) = change else { return false };
    make(view, change, window, cx);
    true
}

/// Backspace in the editor; false when nothing applies.
pub(crate) fn backspace(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    if view.read_only || view.language != "yaml" {
        return false;
    }
    let Some(change) = one_caret(view, cx).and_then(|(text, caret)| yaml::backspace(&text, caret)) else {
        return false;
    };
    make(view, change, window, cx);
    true
}

/// `text` was typed at the caret, with the closer the editor may have paired it with.
pub(crate) fn typed(view: &mut DocView, text: &str, window: &mut Window, cx: &mut Context<DocView>) {
    let added = view.added.take();
    if view.read_only || view.snippet.is_some() || view.rename_active() {
        return;
    }
    let language = view.language.clone();
    let applies = match text {
        "=" => attrs::quotes_apply(&language),
        "\"" | "'" => added.is_some(),
        ":" => matches!(language.as_str(), "json" | "jsonc"),
        "{" => template::applies(&language) && !crate::vim::is_on(cx),
        "(" => language == "python",
        ">" => language == "java",
        _ => language == "python" && added.is_some(),
    };
    if !applies {
        return;
    }
    let Some((doc, caret)) = one_caret(view, cx) else { return };
    if !doc[..caret].ends_with(text) {
        return;
    }
    let after = |c: char| caret + usize::from(doc[caret..].starts_with(c));
    let keys = smart(view, |s| s.editor.smart_keys.clone());
    match text {
        "=" if keys.pair_quotes && attrs::opens_value(&language, &doc, caret) => {
            make(view, Change { edits: vec![(caret..caret, "\"\"".into())], caret: caret + 1 }, window, cx);
            view.added = Some(Added { caret: caret + 1, edits: view.edits + 1, what: What::Quotes });
        }
        "\"" | "'" => {
            // The opening quote typed out of habit: a `"` stepped over the closing one, a `'` changes the pair.
            let Some(Added { caret: at, edits, what: What::Quotes }) = added else { return };
            if caret != at + 1 || view.edits > edits + 1 {
                return;
            }
            if view.edits == edits {
                view.state.update(cx, |s, cx| crate::actions::set_selections(s, &[Sel::caret(at)], cx));
            } else if let Some(end) = doc[at..].find('"').map(|i| at + i + 1) {
                make(view, Change { edits: vec![(at - 1..end, text.repeat(2))], caret: at }, window, cx);
            }
        }
        ":" if keys.json_quote_names => {
            let Some(edits) = json::quote_name(&doc, caret) else { return };
            make(view, Change { edits, caret: 0 }.around(caret), window, cx);
        }
        "{" if keys.template_string_on_brace => {
            // A step of its own, so one undo brings the quotes back.
            let Some(mut edits) = template::to_template(&language, &doc, caret, after('}')) else { return };
            // The editor pairs no bracket inside a string.
            let next = doc[caret..].chars().next();
            if keys.pair_brackets && !next.is_some_and(|c| c.is_alphanumeric() || matches!(c, '}' | '_' | '$')) {
                match edits.iter_mut().find(|(range, _)| range.start >= caret) {
                    Some((range, new)) if range.start == caret => new.insert(0, '}'),
                    _ => {
                        let at = edits.iter().take_while(|(range, _)| range.start < caret).count();
                        edits.insert(at, (caret..caret, "}".into()));
                    }
                }
            }
            make(view, Change { edits, caret: 0 }.around(caret), window, cx);
        }
        "(" if keys.insert_python_self => {
            let Some(name) = python::first_parameter(&doc, caret, after(')')) else { return };
            make(view, Change { edits: vec![(caret..caret, name.into())], caret: caret + name.len() }, window, cx);
            // The parameter is complete: no suggestions for it, which Enter would accept.
            view.state.update(cx, |s, cx| s.dismiss_completion_overlay(cx));
            let what = What::Parameter(name.len());
            view.added = Some(Added { caret: caret + name.len(), edits: view.edits + 1, what });
        }
        ">" if keys.close_javadoc_tags => {
            let Some(tag) = attrs::javadoc_closing_tag(&doc, caret) else { return };
            make(view, Change { edits: vec![(caret..caret, tag)], caret }, window, cx);
        }
        _ => {
            // A parameter typed right after the one just added replaces it.
            let Some(Added { caret: at, edits, what: What::Parameter(len) }) = added else { return };
            let name = text.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '*'));
            if name && caret == at + text.len() && view.edits == edits + 1 {
                make(view, Change { edits: vec![(at - len..at, String::new())], caret: caret - len }, window, cx);
            }
        }
    }
}

/// Tab and Shift+Tab in a Markdown table; false outside of one.
pub(crate) fn table_tab(view: &mut DocView, forward: bool, cx: &mut Context<DocView>) -> bool {
    if view.read_only || !is_markdown(&view.language) {
        return false;
    }
    if view.state.read(cx).completion_menu_state().open
        || !smart(view, |s| s.editor.smart_keys.markdown_table_navigation)
    {
        return false;
    }
    let Some((text, caret)) = one_caret(view, cx) else { return false };
    let around = (text[..caret].chars().next_back(), text[caret..].chars().next());
    if forward && crate::actions::tab_out(around.0, around.1).is_some() {
        return false;
    }
    let Some(to) = markdown_table::next_cell(&text, caret, forward) else { return false };
    view.state.update(cx, |s, cx| crate::actions::set_selections(s, &[Sel::caret(to)], cx));
    true
}

/// Start New Line where a language does more than break the line.
pub(crate) fn start_new_line(view: &DocView, text: &str, sels: &[Sel]) -> Option<Out> {
    let [one] = sels else { return None };
    let change = is_markdown(&view.language).then(|| markdown_table::new_row(text, one.head)).flatten()?;
    Some(Out { edits: change.edits, sels: vec![Sel::caret(change.caret)] })
}

/// Move Statement in languages whose statements are no lines and brackets; `None` for the others.
pub(crate) fn move_statement(language: &str, text: &str, sels: &[Sel], up: bool) -> Option<Option<Out>> {
    let one = sels.first()?;
    let change = match language {
        "yaml" => yaml::move_entry(text, one.head, up),
        "ruby" | "elixir" => statement::move_in(language, text, one.head, up)?,
        _ => return None,
    };
    Some(change.map(|c| Out { edits: c.edits, sels: vec![Sel::caret(c.caret)] }))
}

/// Pasting `pasted` over `sels` where a language does more than insert it.
pub(crate) fn paste(view: &DocView, text: &str, sels: &[Sel], pasted: &str) -> Option<Out> {
    let [one] = sels else { return None };
    if view.language != "yaml"
        || !one.range().is_empty()
        || !smart(view, |s| s.editor.smart_keys.yaml_expand_keys_on_paste)
    {
        return None;
    }
    let change = yaml::paste_keys(text, one.head, pasted, view.indent.width())?;
    Some(Out { edits: change.edits, sels: vec![Sel::caret(change.caret)] })
}

/// `pasted` with the indentation its first line lost, for the languages where that can be told.
pub(crate) fn whole_block(language: &str, text: &str, sels: &[Sel], pasted: &str, unit: usize) -> Option<String> {
    let [one] = sels else { return None };
    (language == "yaml").then(|| yaml::whole_block(text, one.range().start, pasted, unit)).flatten()
}
