//! Context actions (Alt+Enter) that need only the text and its syntax tree, no language server.
//!
//! One file per language (or per family that shares its literals); [`finders`] lists which files a language asks.
//! A finder reads an [`Ask`] and pushes what it offers. `ide-gpui` shows and applies whatever is found, so adding
//! an action takes a finder, a line here and its title in `data/ru.json`.

use super::{LanguageId, PythonIntention, Syntax, parse};
use std::borrow::Cow;
use std::ops::Range;
use tree_sitter::{Node, Tree};

mod elements;
mod javascript;
mod json;
mod jsx;
mod markdown;
mod numbers;
mod properties;
mod python;
pub mod tables;
mod tags;

/// Longer texts get no context actions: they are looked for after each move of the caret.
const MAX_TEXT: usize = 1_000_000;

/// One context action: what it is called and the edits it makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Intention {
    /// In English, with `{name}` for each of `values`. One with text of the code in it instead quotes that text
    /// (`Flip '<' to '>'`), and the translations have `'{0}'`, `'{1}'` in its place.
    pub title: Cow<'static, str>,
    pub values: Vec<(&'static str, String)>,
    /// In order, not overlapping, as byte ranges of the text asked about.
    pub edits: Vec<(Range<usize>, String)>,
    /// The selection afterwards, in the edited text.
    pub select: Range<usize>,
    /// A second selection, typed over together with the first.
    pub also: Option<Range<usize>>,
    /// Text for the clipboard, from an action that edits nothing.
    pub copy: Option<String>,
}

impl From<PythonIntention> for Intention {
    fn from(found: PythonIntention) -> Self {
        let PythonIntention { title, edits, select, also } = found;
        Self { title: title.into(), values: Vec::new(), edits, select, also, copy: None }
    }
}

/// How the project writes its code.
#[derive(Clone, Debug, Default)]
pub struct IntentionStyle {
    /// The text of one indent level.
    pub unit: String,
    /// The project's PHP version (`8.1`), when it is set.
    pub php_level: Option<String>,
}

/// What an action or a smart key does to a text: the edits and where the caret is afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Replacements in the old text, in order and disjoint.
    pub edits: Vec<(Range<usize>, String)>,
    /// The caret in the new text.
    pub caret: usize,
}

impl Change {
    /// The same edits with the caret kept on its text: before an insertion at `caret`, at the start of a replaced
    /// range it was in.
    pub fn around(self, caret: usize) -> Self {
        let mut at = caret;
        for (range, insert) in self.edits.iter().take_while(|(r, _)| r.start < caret) {
            at = if range.end <= caret { at + insert.len() - range.len() } else { at - (caret - range.start) };
        }
        Self { caret: at, ..self }
    }

    pub fn applied(&self, text: &str) -> String {
        let mut out = text.to_owned();
        for (range, insert) in self.edits.iter().rev() {
            out.replace_range(range.clone(), insert);
        }
        out
    }

    /// The new text with `|` at the caret.
    pub fn marked(&self, text: &str) -> String {
        let mut out = self.applied(text);
        out.insert(self.caret, '|');
        out
    }
}

impl From<(&'static str, Change)> for Intention {
    fn from((title, change): (&'static str, Change)) -> Self {
        let select = change.caret..change.caret;
        Self { title: title.into(), values: Vec::new(), edits: change.edits, select, also: None, copy: None }
    }
}

/// The text and selection context actions are asked for.
pub(crate) struct Ask<'a> {
    pub lang: &'a str,
    pub text: &'a str,
    pub selection: Range<usize>,
    pub style: &'a IntentionStyle,
    /// For a finder that parses a part of the text on its own, like the script of a component.
    pub syntax: &'a Syntax,
    /// `None` for a language without a bundled grammar.
    pub tree: Option<&'a Tree>,
}

impl<'a> Ask<'a> {
    /// The caret; `None` with a selection.
    pub fn caret(&self) -> Option<usize> {
        self.selection.is_empty().then_some(self.selection.start)
    }

    /// The innermost node of `accept` that contains or touches `at`, the one on its right first.
    pub fn node_at(&self, at: usize, accept: impl Fn(&Node<'a>) -> bool) -> Option<Node<'a>> {
        let root = self.tree?.root_node();
        let right = (at < self.text.len()).then_some((at, at + 1));
        let left = at.checked_sub(1).map(|before| (before, at));
        right.into_iter().chain(left).find_map(|(from, to)| {
            let mut node = root.descendant_for_byte_range(from, to);
            while let Some(n) = node {
                if accept(&n) {
                    return Some(n);
                }
                node = n.parent();
            }
            None
        })
    }

    /// An action whose selection stays where it is, moved by the edits in front of it.
    pub fn offer(&self, title: &'static str, edits: Vec<(Range<usize>, String)>) -> Intention {
        let select = moved(self.selection.start, &edits)..moved(self.selection.end, &edits);
        Intention { title: title.into(), values: Vec::new(), edits, select, also: None, copy: None }
    }
}

/// Where `at` is once `edits` are made; inside a replaced range, as far into its new text as there is room.
pub fn moved(at: usize, edits: &[(Range<usize>, String)]) -> usize {
    let (mut added, mut removed) = (0, 0);
    for (range, insert) in edits {
        if range.end <= at && range.start < at {
            added += insert.len();
            removed += range.len();
        } else if range.start < at {
            let mut into = (at - range.start).min(insert.len());
            while !insert.is_char_boundary(into) {
                into -= 1;
            }
            return range.start + added + into - removed;
        }
    }
    at + added - removed
}

type Finder = fn(&Ask, &mut Vec<Intention>);

/// The finders of a language id, in the order their actions are listed.
fn finders(lang: &str) -> &'static [Finder] {
    match lang {
        "java" => &[numbers::find],
        "javascript" | "javascriptreact" | "typescript" | "typescriptreact" => {
            &[numbers::find, javascript::find, tags::find, jsx::find]
        }
        "json" | "jsonc" => &[json::find],
        "markdown" => &[markdown::find, tables::find],
        "mdx" => &[tables::find],
        "properties" => &[properties::find],
        "python" => &[python::find],
        "php" | "go" | "ruby" => &[super::rewrites::find],
        "html" | "vue" | "svelte" => &[javascript::find, tags::find, elements::find],
        "xml" | "axaml" | "uxml" | "astro" => &[tags::find, elements::find],
        _ => &[],
    }
}

impl Syntax {
    /// Whether [`Self::intentions`] ever finds anything in `lang`.
    pub fn has_intentions(&self, lang: &LanguageId) -> bool {
        !finders(lang.as_str()).is_empty()
    }

    /// The context actions at `selection` (byte offsets) of `text`.
    pub fn intentions(
        &self,
        lang: &LanguageId,
        text: &str,
        selection: Range<usize>,
        style: &IntentionStyle,
    ) -> Vec<Intention> {
        let finders = finders(lang.as_str());
        let mut found = Vec::new();
        if finders.is_empty() || text.len() > MAX_TEXT || text.get(selection.clone()).is_none() {
            return found;
        }
        // Astro has no grammar of its own; its tags read as HTML's.
        let html = LanguageId::new("html");
        let grammar_of = if lang.as_str() == "astro" { &html } else { lang };
        let grammar = self.grammar(grammar_of).or_else(|| self.web_grammar(grammar_of));
        let tree = grammar.and_then(|g| parse(&g.language, text, None));
        let ask = Ask { lang: lang.as_str(), text, selection, style, syntax: self, tree: tree.as_ref() };
        for find in finders {
            find(&ask, &mut found);
        }
        found
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// `marked` with the caret at `|`, or the text between two of them selected.
    pub fn marked(marked: &str) -> (String, Range<usize>) {
        let from = marked.find('|').expect("a caret");
        let text = marked.replacen('|', "", 1);
        match text.find('|') {
            Some(to) => (text.replacen('|', "", 1), from..to),
            None => (text, from..from),
        }
    }

    pub fn found(lang: &str, text: &str) -> (String, Vec<Intention>) {
        thread_local!(static SYNTAX: Syntax = Syntax::new());
        let (text, selection) = marked(text);
        let found = {
            let style = IntentionStyle { unit: "  ".into(), php_level: None };
            SYNTAX.with(|s| s.intentions(&LanguageId::new(lang), &text, selection, &style))
        };
        (text, found)
    }

    /// The titles offered at the mark, their values filled in.
    pub fn titles(lang: &str, text: &str) -> Vec<String> {
        let fill = |i: &Intention| {
            i.values
                .iter()
                .fold(i.title.to_string(), |title, (name, value)| title.replace(&format!("{{{name}}}"), value))
        };
        found(lang, text).1.iter().map(fill).collect()
    }

    /// The text after the action whose title starts with `title`, marked the same way; `None` when it is not offered.
    pub fn run(lang: &str, text: &str, title: &str) -> Option<String> {
        let (text, found) = found(lang, text);
        let intention = found.into_iter().find(|i| i.title.starts_with(title))?;
        let mut out = text;
        for (range, insert) in intention.edits.iter().rev() {
            out.replace_range(range.clone(), insert);
        }
        if !intention.select.is_empty() {
            out.insert(intention.select.end, '|');
        }
        out.insert(intention.select.start, '|');
        Some(out)
    }

    /// [`run`] without the marks.
    pub fn text(lang: &str, text: &str, title: &str) -> Option<String> {
        run(lang, text, title).map(|t| t.replace('|', ""))
    }
}
