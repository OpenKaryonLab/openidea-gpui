//! Highlighting for Helm templates (`helm-template`): YAML with Go template actions (`{{ }}`).
//!
//! The YAML grammar cannot parse a template whose actions stand where YAML expects a key or a
//! line (`{{- if .Values.enabled }}`), so the actions are blanked out with spaces before the YAML
//! is parsed, and coloured on their own.

use gpui_kit::component::highlighter::SyntaxHighlighter;
use gpui_kit::component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, InputHighlighterFactory, Rope,
};
use gpui_kit::{Context, HighlightStyle, SharedString, Window};
use std::ops::Range;
use std::rc::Rc;

pub const LANGUAGE: &str = "helm-template";

/// Templates larger than this are coloured by the grammar around the constructs only.
const MAX_BYTES: usize = 256 * 1024;

/// A piece of an action and its highlight name (`""` for none).
pub(crate) type Token = (Range<usize>, &'static str);

const KEYWORDS: &[&str] = &["if", "else", "end", "range", "with", "define", "template", "block", "break", "continue"];

/// Splits a template: the text with its own constructs blanked out (newlines and byte offsets kept), the byte
/// ranges of those constructs, and the highlight names of their pieces.
pub(crate) type Split = fn(&str) -> (String, Vec<Range<usize>>, Vec<Token>);

/// The editor's highlighter for Helm templates.
pub fn highlighter_factory() -> InputHighlighterFactory {
    layered_factory(LANGUAGE, "yaml", split)
}

/// A highlighter that colours a template language's constructs over the grammar of the text around them.
pub(crate) fn layered_factory(language: &'static str, base: &'static str, split: Split) -> InputHighlighterFactory {
    Rc::new(move |_| {
        Some(Box::new(LayeredHighlighter {
            language,
            base,
            split,
            tree: SyntaxHighlighter::new(base),
            masked: String::new(),
            actions: Vec::new(),
            tokens: Vec::new(),
        }) as Box<dyn InputHighlighter>)
    })
}

struct LayeredHighlighter {
    language: &'static str,
    base: &'static str,
    split: Split,
    tree: SyntaxHighlighter,
    /// The text the tree was parsed from: the template with its actions blanked out.
    masked: String,
    /// The byte ranges of the actions and the highlight names of their pieces, in order.
    actions: Vec<Range<usize>>,
    tokens: Vec<Token>,
}

/// Whether the YAML tree of `old` can take `edit` to reach `new`: blanking out the actions
/// keeps every byte where it is, so this holds unless the edit opened or closed an action and
/// so changed what is blanked outside it.
/// The editor's edit as the YAML parser takes it.
fn tree_sitter_edit(edit: InputEdit) -> tree_sitter::InputEdit {
    let point = |p: gpui_kit::component::input::Point| tree_sitter::Point::new(p.row, p.column);
    tree_sitter::InputEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: point(edit.start_position),
        old_end_position: point(edit.old_end_position),
        new_end_position: point(edit.new_end_position),
    }
}

fn masked_by_edit(old: &str, new: &str, edit: &InputEdit) -> bool {
    let (start, old_end, new_end) = (edit.start_byte, edit.old_end_byte, edit.new_end_byte);
    old_end <= old.len()
        && new_end <= new.len()
        && start <= old_end.min(new_end)
        && old.len() - old_end == new.len() - new_end
        && old.as_bytes()[..start] == new.as_bytes()[..start]
        && old.as_bytes()[old_end..] == new.as_bytes()[new_end..]
}

impl InputHighlighter for LayeredHighlighter {
    fn language(&self) -> SharedString {
        self.language.into()
    }

    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        _folding: bool,
        _window: &mut Window,
        _cx: &mut Context<EditorState>,
    ) {
        let text = text.to_string();
        let (masked, actions, tokens) =
            if text.len() <= MAX_BYTES { (self.split)(&text) } else { (text, Vec::new(), Vec::new()) };
        self.actions = actions;
        self.tokens = tokens;
        // Typing outside the actions' delimiters reparses incrementally; otherwise the
        // blanked-out text changed elsewhere too and the tree is not reused.
        let edit = edit.filter(|e| masked_by_edit(&self.masked, &masked, e));
        if edit.is_none() {
            self.tree = SyntaxHighlighter::new(self.base);
        }
        self.tree.update(edit.map(tree_sitter_edit), &Rope::from_str(&masked), None);
        self.masked = masked;
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        // The tokens are in order and do not overlap: only those in `range` are styled.
        let first = self.tokens.partition_point(|(r, _)| r.end <= range.start);
        let tokens: Vec<_> = self.tokens[first..]
            .iter()
            .take_while(|(r, _)| r.start < range.end)
            .map(|(r, name)| {
                (
                    r.clone(),
                    if name.is_empty() { HighlightStyle::default() } else { resolver.style(name).unwrap_or_default() },
                )
            })
            .collect();
        overlay(self.tree.styles(range, resolver), &self.actions, &tokens, range)
    }

    fn fold_ranges(&self, text: &Rope) -> Vec<FoldRange> {
        match self.language {
            "textproto" => crate::linehl::textproto_folds(&text.to_string(), &self.tokens),
            "gherkin" => crate::linehl::gherkin_folds(&text.to_string()),
            _ => Vec::new(),
        }
    }
}

/// Replaces `base` (ordered runs covering `range`) inside `actions` with the runs of `tokens`,
/// which cover the actions.
fn overlay<S: Clone>(
    base: Vec<(Range<usize>, S)>,
    actions: &[Range<usize>],
    tokens: &[(Range<usize>, S)],
    range: &Range<usize>,
) -> Vec<(Range<usize>, S)> {
    let actions: Vec<_> = actions.iter().filter(|a| a.start < range.end && a.end > range.start).collect();
    if actions.is_empty() {
        return base;
    }
    let mut out = Vec::with_capacity(base.len() + tokens.len());
    for (r, s) in base {
        let mut start = r.start;
        for a in actions.iter().filter(|a| a.start < r.end && a.end > r.start) {
            if a.start > start {
                out.push((start..a.start, s.clone()));
            }
            start = start.max(a.end);
        }
        if start < r.end {
            out.push((start..r.end, s));
        }
    }
    for (r, s) in tokens {
        let clipped = r.start.max(range.start)..r.end.min(range.end);
        if clipped.start < clipped.end {
            out.push((clipped, s.clone()));
        }
    }
    out.sort_by_key(|(r, _)| r.start);
    out
}

/// `text` with every action blanked out (newlines kept), the actions' byte ranges, and
/// the highlight names of their pieces (`""` for the spaces between them).
pub(crate) fn split(text: &str) -> (String, Vec<Range<usize>>, Vec<Token>) {
    let mut masked = text.as_bytes().to_vec();
    let (mut actions, mut tokens) = (Vec::new(), Vec::new());
    let mut from = 0;
    while let Some(found) = text[from..].find("{{") {
        let start = from + found;
        let end = action_end(text, start);
        for b in &mut masked[start..end] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
        tokenize(text, start..end, &mut tokens);
        actions.push(start..end);
        from = end;
    }
    // Whole UTF-8 sequences were replaced byte by byte with spaces, so this cannot fail.
    (String::from_utf8(masked).unwrap_or_default(), actions, tokens)
}

/// The end of the action opened at `start`: after its `}}`, or the end of the text.
pub(crate) fn action_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let body = start + 2 + usize::from(bytes.get(start + 2) == Some(&b'-'));
    let rest = text[body..].trim_start();
    if rest.starts_with("/*") {
        let open = text.len() - rest.len();
        return text[open..].find("*/").map_or(text.len(), |c| {
            let after = open + c + 2;
            text[after..].find("}}").map_or(text.len(), |e| after + e + 2)
        });
    }
    let mut i = body;
    while i < bytes.len() {
        match bytes[i] {
            b'"' | b'\'' | b'`' => i = string_end(bytes, i),
            b'}' if bytes.get(i + 1) == Some(&b'}') => return i + 2,
            _ => i += 1,
        }
    }
    text.len()
}

/// The end of the quoted string starting at `start`.
pub(crate) fn string_end(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if quote != b'`' => i += 2,
            b'\n' if quote != b'`' => return i,
            q if q == quote => return i + 1,
            _ => i += 1,
        }
    }
    bytes.len()
}

fn tokenize(text: &str, action: Range<usize>, out: &mut Vec<Token>) {
    let bytes = text.as_bytes();
    let open = 2 + usize::from(bytes.get(action.start + 2) == Some(&b'-'));
    let body_start = action.start + open;
    let closed = text[action.clone()].ends_with("}}") && action.end - action.start >= open + 2;
    let mut close = if closed { action.end - 2 } else { action.end };
    if closed && close > body_start && bytes[close - 1] == b'-' && bytes.get(close - 2) == Some(&b' ') {
        close -= 1;
    }
    let body = &text[body_start..close];
    if body.trim_start().starts_with("/*") {
        out.push((action, "comment"));
        return;
    }
    out.push((action.start..body_start, "punctuation.special"));
    let mut i = body_start;
    while i < close {
        let c = bytes[i];
        let (end, name) = match c {
            b' ' | b'\t' | b'\r' | b'\n' => (i + 1, ""),
            b'"' | b'\'' | b'`' => (string_end(bytes, i).min(close), "string"),
            b'.' | b'$' => {
                let end = i + 1 + ident_len(&bytes[i + 1..close]);
                let mut end = end;
                while end < close && bytes[end] == b'.' && ident_len(&bytes[end + 1..close]) > 0 {
                    end += 1 + ident_len(&bytes[end + 1..close]);
                }
                (end, if c == b'$' { "variable.special" } else { "variable" })
            }
            b'0'..=b'9' => {
                (i + bytes[i..close].iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'.').count(), "number")
            }
            b'|' | b'=' | b':' | b',' => {
                (i + 1 + usize::from(c == b':' && bytes.get(i + 1) == Some(&b'=')), "operator")
            }
            b'(' | b')' => (i + 1, "punctuation.bracket"),
            _ if c.is_ascii_alphabetic() || c == b'_' => {
                let end = i + ident_len(&bytes[i..close]);
                let word = &text[i..end];
                let name = if KEYWORDS.contains(&word) {
                    "keyword"
                } else if matches!(word, "true" | "false" | "nil") {
                    "constant.builtin"
                } else {
                    "function.call"
                };
                (end, name)
            }
            _ => (i + text[i..].chars().next().map_or(1, char::len_utf8), ""),
        };
        let end = end.max(i + 1).min(close);
        match out.last_mut() {
            Some((r, last)) if r.end == i && *last == name => r.end = end,
            _ => out.push((i..end, name)),
        }
        i = end;
    }
    if close < action.end {
        out.push((close..action.end, "punctuation.special"));
    }
}

pub(crate) fn ident_len(bytes: &[u8]) -> usize {
    bytes.iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named<'a>(text: &'a str, tokens: &[Token]) -> Vec<(&'a str, &'static str)> {
        tokens.iter().filter(|(_, n)| !n.is_empty()).map(|(r, n)| (&text[r.clone()], *n)).collect()
    }

    fn edit(start: usize, old_end: usize, new_end: usize) -> InputEdit {
        let at = gpui_kit::component::input::Point::new(0, 0);
        InputEdit {
            start_byte: start,
            old_end_byte: old_end,
            new_end_byte: new_end,
            start_position: at,
            old_end_position: at,
            new_end_position: at,
        }
    }

    #[test]
    fn the_runs_of_line_formats_cover_the_text() {
        let formats: [(Split, &str); 4] = [
            (crate::linehl::go_mod, "module a.b/c\n\nrequire (\n\ta.b/d v1.2.3 // indirect\n)\n"),
            (crate::linehl::textproto, "# c\npet {\n  name: \"é\" kind: DOG\n}\n"),
            (crate::linehl::asciidoc, "= Title\n\n* a *b* `c` é\n\n----\nx\n----\n"),
            (crate::linehl::gherkin, "@a\nFeature: b\n  Scenario: c\n    Given \"d\" is <e>\n      | f | g |\n"),
        ];
        for (split, text) in formats {
            let (masked, actions, tokens) = split(text);
            assert_eq!(masked.len(), text.len());
            assert!(tokens.iter().any(|(_, name)| !name.is_empty()));
            let runs = overlay(vec![(0..text.len(), "")], &actions, &tokens, &(0..text.len()));
            assert_eq!((runs[0].0.start, runs.last().unwrap().0.end), (0, text.len()));
            assert!(runs.windows(2).all(|w| w[0].0.end == w[1].0.start), "{text:?}: {runs:?}");
        }
    }

    #[test]
    fn typing_outside_the_delimiters_keeps_the_yaml_tree() {
        let before = "a: {{ .Values.x }}\nb: 1\n";
        let typed = "a: {{ .Values.x }}\nb: 12\n";
        let (old, _, _) = split(before);
        let (new, _, _) = split(typed);
        assert!(masked_by_edit(&old, &new, &edit(23, 23, 24)));
        let inside = "a: {{ .Values.xy }}\nb: 1\n";
        assert!(masked_by_edit(&old, &split(inside).0, &edit(16, 16, 17)), "inside an action: still blank");
        // Opening an action blanks text after the edit too: the tree starts over.
        let opened = "a: {{ .Values.x }}\nb: {{ 1\n";
        assert!(!masked_by_edit(&old, &split(opened).0, &edit(22, 22, 25)));
        assert!(!masked_by_edit("", &new, &edit(0, 0, 1)), "no earlier text");
    }

    #[test]
    fn actions_are_blanked_and_tokenized() {
        let text =
            "metadata:\n  name: {{ include \"hello.name\" . }}\n{{- if .Values.enabled -}}\nkind: x\n{{- end }}\n";
        let (masked, actions, tokens) = split(text);
        assert_eq!(masked.len(), text.len());
        let mut expected = text.to_owned();
        for action in ["{{ include \"hello.name\" . }}", "{{- if .Values.enabled -}}", "{{- end }}"] {
            expected = expected.replace(action, &" ".repeat(action.len()));
        }
        assert_eq!(masked, expected);
        assert_eq!(actions.len(), 3);
        assert_eq!(
            named(text, &tokens),
            [
                ("{{", "punctuation.special"),
                ("include", "function.call"),
                ("\"hello.name\"", "string"),
                (".", "variable"),
                ("}}", "punctuation.special"),
                ("{{-", "punctuation.special"),
                ("if", "keyword"),
                (".Values.enabled", "variable"),
                ("-}}", "punctuation.special"),
                ("{{-", "punctuation.special"),
                ("end", "keyword"),
                ("}}", "punctuation.special"),
            ]
        );
        // The pieces cover each action without gaps.
        for a in &actions {
            let mut at = a.start;
            for (r, _) in tokens.iter().filter(|(r, _)| r.start >= a.start && r.end <= a.end) {
                assert_eq!(r.start, at, "{text:?} {a:?}");
                at = r.end;
            }
            assert_eq!(at, a.end);
        }
    }

    #[test]
    fn strings_comments_variables_and_pipes() {
        let text = "{{/* a }} comment */}}\nx: {{ $v := \"}}\" | quote }}\ny: \"{{ .Values.image }}:{{ .Chart.AppVersion }}\"\n";
        let (masked, actions, tokens) = split(text);
        assert_eq!(&text[actions[0].clone()], "{{/* a }} comment */}}");
        assert_eq!(&text[actions[1].clone()], "{{ $v := \"}}\" | quote }}");
        let blank = |s: &str| " ".repeat(s.len());
        let expected = format!("y: \"{}:{}\"\n", blank("{{ .Values.image }}"), blank("{{ .Chart.AppVersion }}"));
        assert!(masked.ends_with(&expected), "{masked:?}");
        assert_eq!(
            named(text, &tokens),
            [
                ("{{/* a }} comment */}}", "comment"),
                ("{{", "punctuation.special"),
                ("$v", "variable.special"),
                (":=", "operator"),
                ("\"}}\"", "string"),
                ("|", "operator"),
                ("quote", "function.call"),
                ("}}", "punctuation.special"),
                ("{{", "punctuation.special"),
                (".Values.image", "variable"),
                ("}}", "punctuation.special"),
                ("{{", "punctuation.special"),
                (".Chart.AppVersion", "variable"),
                ("}}", "punctuation.special"),
            ]
        );
    }

    #[test]
    fn an_unclosed_action_runs_to_the_end() {
        let text = "a: 1\nb: {{ .Values.x\nc: ü\n";
        let (masked, actions, _) = split(text);
        assert_eq!(actions, std::slice::from_ref(&(8..text.len())));
        assert_eq!(masked, format!("a: 1\nb: {}\n{}\n", " ".repeat(12), " ".repeat(5)));
    }

    #[test]
    fn overlay_replaces_the_base_inside_actions() {
        let base = vec![(0..4, "key"), (4..10, ""), (10..12, "str")];
        let tokens = [(5..7, "punct"), (7..8, "var")];
        assert_eq!(
            overlay(base, std::slice::from_ref(&(5..8)), &tokens, &(0..12)),
            [(0..4, "key"), (4..5, ""), (5..7, "punct"), (7..8, "var"), (8..10, ""), (10..12, "str")]
        );
        assert_eq!(
            overlay(vec![(6..9, "x")], std::slice::from_ref(&(5..8)), &tokens, &(6..9)),
            [(6..7, "punct"), (7..8, "var"), (8..9, "x")]
        );
    }

    #[test]
    fn the_yaml_around_actions_keeps_its_colours() {
        let text = "{{- if .Values.enabled }}\nkind: Service\nspec:\n  replicas: {{ .Values.replicas }}\n{{- end }}\n";
        let (masked, _, _) = split(text);
        let names = SyntaxHighlighter::new("yaml").capture_names(&Rope::from_str(&masked));
        let at = |word: &str| {
            let i = text.find(word).unwrap();
            names.iter().rev().find(|(r, _)| r.start <= i && i < r.end).map(|(_, n)| n.to_string()).unwrap_or_default()
        };
        assert_eq!(at("kind"), at("replicas"));
        assert!(!at("kind").is_empty(), "{names:?}");
        assert_ne!(at("kind"), at("Service"));
    }
}
