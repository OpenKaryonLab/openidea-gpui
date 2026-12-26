//! The `{{ end }}` of block actions in Go templates and Helm files: finishing a block's start adds it when the file
//! lacks one, typing it by hand replaces the added one, and Enter between the two opens a line.

use crate::actions::{Out, Sel};
use crate::editor::DocView;
use crate::helm::action_end;
use gpui_kit::{Context, Window};
use std::ops::Range;

struct Action<'t> {
    range: Range<usize>,
    /// The first word: `if`, `end`, `template`, or `else if` and `else with`; empty for a value.
    word: &'t str,
}

/// An added `end` as it was written, and where the start of its block is.
#[derive(Clone, Debug, PartialEq)]
pub struct AddedEnd {
    text: String,
    start: usize,
    range: Range<usize>,
}

fn is_block(word: &str) -> bool {
    matches!(word, "if" | "range" | "with" | "define" | "block")
}

/// The length of the word `text` starts with.
fn word_len(text: &str) -> usize {
    text.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(text.len())
}

/// The finished actions of `text`, comments left out.
fn template_actions(text: &str) -> Vec<Action<'_>> {
    let mut actions = Vec::new();
    let mut from = 0;
    while let Some(start) = text[from..].find("{{").map(|i| from + i) {
        let mut body = start + 2;
        // `{{-` trims only with a space after it.
        if text[body..].strip_prefix('-').is_some_and(|t| t.starts_with(char::is_whitespace)) {
            body += 1;
        }
        let rest = text[body..].trim_start();
        let end = action_end(text, start);
        let finished = end >= start + 4 && text[..end].ends_with("}}");
        if rest.starts_with("/*") {
            if !finished {
                break;
            }
            from = end;
            continue;
        }
        // An action can't hold a `{{` outside its strings: this one is unfinished, and the next starts there.
        if let Some(next) = nested_open(text, start + 2, end) {
            from = next;
            continue;
        }
        if !finished {
            break;
        }
        let mut len = if rest.starts_with(|c: char| c.is_ascii_digit()) { 0 } else { word_len(rest) };
        if &rest[..len] == "else" {
            let after = rest[len..].trim_start();
            if matches!(&after[..word_len(after)], "if" | "with") {
                len = rest.len() - after.len() + word_len(after);
            }
        }
        actions.push(Action { range: start..end, word: &rest[..len] });
        from = end;
    }
    actions
}

fn nested_open(text: &str, from: usize, to: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = from;
    while i < to {
        match bytes[i] {
            b'"' | b'\'' | b'`' => i = crate::helm::string_end(bytes, i),
            b'{' if bytes.get(i + 1) == Some(&b'{') => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// `else if` and `else with` whatever the blanks in them.
fn else_of(word: &str) -> Option<&str> {
    word.strip_prefix("else").filter(|w| !w.is_empty()).map(str::trim_start)
}

/// How many of the actions Go would reject: blocks with no `end`, and an `end` or `else` with no block.
fn count_errors<'t>(words: impl Iterator<Item = &'t str>) -> usize {
    let mut errors = 0;
    // The open blocks; one that had its `else` takes no other.
    let mut open: Vec<&str> = Vec::new();
    for word in words {
        if word == "define" {
            // Never inside another block.
            errors += open.len();
            open.clear();
        }
        if is_block(word) {
            open.push(word);
        } else if word == "end" {
            errors += usize::from(open.pop().is_none());
        } else if word == "else" {
            match open.last_mut() {
                Some(last) if matches!(*last, "if" | "range" | "with") => *last = word,
                _ => errors += 1,
            }
        } else if let Some(of) = else_of(word).filter(|w| matches!(*w, "if" | "with")) {
            errors += usize::from(open.last() != Some(&of));
        }
    }
    errors + open.len()
}

/// The start of the block that the `end` after `actions` closes.
fn start_of(actions: &[Action<'_>]) -> Option<usize> {
    let mut open = Vec::new();
    for action in actions {
        if action.word == "define" {
            open.clear();
        }
        if is_block(action.word) {
            open.push(action.range.start);
        } else if action.word == "end" {
            open.pop();
        }
    }
    open.pop()
}

/// The edit for a `}` typed at `caret`, which `steps` over the one there or is inserted; the `end` it adds.
fn close_block(text: &str, caret: usize, steps: bool, added: &[AddedEnd]) -> Option<(Out, Option<AddedEnd>)> {
    if !text[..caret].ends_with('}') {
        return None;
    }
    let typed = if steps { "" } else { "}" };
    let doc = format!("{}{typed}{}", &text[..caret], &text[caret..]);
    let after = caret + 1;
    // Where `after` is in the text before the edit.
    let at = if steps { after } else { caret };
    let actions = template_actions(&doc);
    let index = actions.iter().position(|a| a.range.end == after)?;
    let action = &actions[index];
    if action.word == "end" {
        let start = start_of(&actions[..index])?;
        let old = added
            .iter()
            .find(|e| e.start == start && e.range.start == at && text.get(e.range.clone()) == Some(e.text.as_str()))?;
        let edit = (at..old.range.end, typed.to_owned());
        return Some((Out { edits: vec![edit], sels: vec![Sel::caret(after)] }, None));
    }
    if !is_block(action.word) {
        return None;
    }
    // `end` has no name: the block lacks one when the file is closer to valid with it.
    let words = || actions.iter().map(|a| a.word);
    let closed = words().take(index + 1).chain(["end"]).chain(words().skip(index + 1));
    if count_errors(closed) >= count_errors(words()) {
        return None;
    }
    // Written as the block's start is: `{{if` or `{{ if`, and `{{-` that trims the text before it.
    let body = &doc[action.range.start + 2..];
    let trims = body.strip_prefix('-').is_some_and(|t| t.starts_with(char::is_whitespace));
    let open = if trims { "{{-" } else { "{{" };
    let spaced = trims || body.starts_with(char::is_whitespace);
    let end = if spaced { format!("{open} end }}}}") } else { format!("{open}end}}}}") };
    let out = Out { edits: vec![(at..at, format!("{typed}{end}"))], sels: vec![Sel::caret(after)] };
    Some((out, Some(AddedEnd { start: action.range.start, range: after..after + end.len(), text: end })))
}

/// Enter between a block's start and its `{{ end }}`: the caret gets a line of its own, indented as the block's.
fn open_line(text: &str, caret: usize) -> Option<Out> {
    if !text[..caret].ends_with("}}") {
        return None;
    }
    let next = template_actions(&text[caret..]).into_iter().next()?;
    if next.range.start != 0 || next.word != "end" {
        return None;
    }
    let action = template_actions(&text[..caret]).pop()?;
    if action.range.end != caret || !is_block(action.word) {
        return None;
    }
    let line = &text[text[..caret].rfind('\n').map_or(0, |i| i + 1)..caret];
    let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
    let caret_after = caret + 1 + indent.len();
    Some(Out { edits: vec![(caret..caret, format!("\n{indent}\n{indent}"))], sels: vec![Sel::caret(caret_after)] })
}

/// The added ends after an edit; one that was edited is the user's own.
pub fn edited(added: &mut Vec<AddedEnd>, start: usize, old_end: usize, new_end: usize) {
    let map = |at: usize| if at >= old_end { at + new_end - old_end } else { at };
    added.retain_mut(|e| {
        let touched = |r: Range<usize>| start < r.end && old_end > r.start;
        if touched(e.range.clone()) || start > e.range.start && start < e.range.end || touched(e.start..e.start + 2) {
            return false;
        }
        e.start = map(e.start);
        // Text typed at either side of the end is not a part of it.
        if start < e.range.end {
            e.range = map(e.range.start)..map(e.range.end);
        }
        true
    });
}

fn caret_of(view: &DocView, cx: &Context<DocView>) -> Option<(String, usize)> {
    if view.read_only || !matches!(view.language.as_str(), "gotmpl" | "helm-template") {
        return None;
    }
    let s = view.state.read(cx);
    let sels = crate::actions::selections(s);
    (!s.completion_menu_state().open && sels.len() == 1 && sels[0].anchor == sels[0].head)
        .then(|| (s.text().to_string(), sels[0].head))
}

/// `}` typed in the editor; false leaves it to the usual typing.
pub(crate) fn brace(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    let Some((text, caret)) = caret_of(view, cx) else { return false };
    let steps = view.state.read(cx).steps_over("}");
    let Some((out, end)) = close_block(&text, caret, steps, &view.added_ends) else { return false };
    view.state.update(cx, |s, cx| crate::actions::apply(s, out, window, cx));
    view.pending_end = end;
    true
}

pub(crate) fn enter(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    let Some(out) = caret_of(view, cx).and_then(|(text, caret)| open_line(&text, caret)) else { return false };
    view.state.update(cx, |s, cx| crate::actions::apply(s, out, window, cx));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// Types `keys` at the `|` of `marked`, `\n` as Enter.
    fn typed(marked: &str, keys: &str) -> String {
        let mut caret = marked.find('|').unwrap();
        let mut text = marked.replacen('|', "", 1);
        let mut added: Vec<AddedEnd> = Vec::new();
        for key in keys.chars() {
            let change = match key {
                '}' => close_block(&text, caret, false, &added),
                '\n' => open_line(&text, caret).map(|out| (out, None)),
                _ => None,
            };
            let plain = Out { edits: vec![(caret..caret, key.to_string())], sels: vec![Sel::caret(caret + 1)] };
            let (out, end) = change.unwrap_or((plain, None));
            for (r, insert) in &out.edits {
                edited(&mut added, r.start, r.end, r.start + insert.len());
            }
            added.extend(end);
            text = crate::actions::splice(&text, &out.edits);
            caret = out.sels[0].head;
        }
        format!("{}|{}", &text[..caret], &text[caret..])
    }

    #[test]
    fn a_finished_block_start_gets_its_end() {
        for (keys, end) in [
            ("{{ if .A }}", "{{ end }}"),
            ("{{ range $i, $x := .A }}", "{{ end }}"),
            ("{{ define \"a\" }}", "{{ end }}"),
            ("{{ if eq .A \"{\" }}", "{{ end }}"),
            ("{{if .A}}", "{{end}}"),
            ("{{- if .A }}", "{{- end }}"),
            ("{{- if .A -}}", "{{- end }}"),
            ("{{   if .A }}", "{{ end }}"),
        ] {
            assert_eq!(typed("|", keys), format!("{keys}|{end}"));
        }
        for keys in [
            "{{ .A }}",
            "{{ template \"a\" . }}",
            "{{ break }}",
            "{{ end }}",
            "{{ iff }}",
            "{{ $if }}",
            "{{ .if }}",
            "{{-if .A }}",
            "{{/* if .A }}",
        ] {
            assert_eq!(typed("|", keys), format!("{keys}|"));
        }
    }

    #[test]
    fn a_block_that_has_an_end_gets_no_other() {
        for (marked, keys, expected) in [
            ("{{ if .A }}|{{ end }}", "{{ else if .B }}", "{{ if .A }}{{ else if .B }}|{{ end }}"),
            ("{{ if .A }|\nx\n{{ end }}", "}", "{{ if .A }}|\nx\n{{ end }}"),
            ("{{ if .A }|x{{ else }}y", "}", "{{ if .A }}|x{{ else }}y"),
            ("{{ define `a` }}\n|\n{{ end }}", "{{ if .A }}", "{{ define `a` }}\n{{ if .A }}|{{ end }}\n{{ end }}"),
            ("{{ end }}|", "{{ if .A }}", "{{ end }}{{ if .A }}|{{ end }}"),
            ("{{ if .A }}{{ if .B }|{{ else }}y{{ end }}", "}", "{{ if .A }}{{ if .B }}|{{ end }}{{ else }}y{{ end }}"),
            (
                "{{ if .A }}a{{ else }}{{ if .B }|x{{ else }}y{{ end }}",
                "}",
                "{{ if .A }}a{{ else }}{{ if .B }}|x{{ else }}y{{ end }}",
            ),
            (
                "|\n{{ define `b` }}{{ end }}{{ end }}",
                "{{ if .A }}",
                "{{ if .A }}|{{ end }}\n{{ define `b` }}{{ end }}{{ end }}",
            ),
            ("|{{/* {{ end }} */}}", "{{ if .A }}", "{{ if .A }}|{{ end }}{{/* {{ end }} */}}"),
            ("|{{ \"{{ end }}\" }}", "{{ if .A }}", "{{ if .A }}|{{ end }}{{ \"{{ end }}\" }}"),
            ("{{ .Open\n|", "{{ if .A }}", "{{ .Open\n{{ if .A }}|{{ end }}"),
        ] {
            assert_eq!(typed(marked, keys), expected, "{marked}");
        }
    }

    #[test]
    fn an_end_typed_before_the_added_one_replaces_it() {
        assert_eq!(typed("|", "{{ if .A }}x{{ else }}y{{ end }}"), "{{ if .A }}x{{ else }}y{{ end }}|");
        assert_eq!(
            typed("{{ range .X }}\n|\nrest", "{{ if .A }}{{ with .B }}x{{ end }}{{ end }}"),
            "{{ range .X }}\n{{ if .A }}{{ with .B }}x{{ end }}{{ end }}|\nrest"
        );
        // Not one the user wrote.
        let own = "{{ define `a` }}{{ if .A }}x{{ end }|{{ end }}\n{{ end }}";
        assert_eq!(typed(own, "}"), own.replace('|', "}|"));
    }

    #[test]
    fn enter_between_a_start_and_its_end_opens_a_line() {
        assert_eq!(typed("\t|", "{{ range .A }}\nx"), "\t{{ range .A }}\n\tx|\n\t{{ end }}");
        assert_eq!(typed("spec:\n  |", "{{- if .A }}\nx"), "spec:\n  {{- if .A }}\n  x|\n  {{- end }}");
        for marked in ["{{ .A }}|{{ end }}", "{{ if .A }}x|{{ end }}", "{{ if .A }}|{{ else }}{{ end }}"] {
            assert_eq!(typed(marked, "\n"), marked.replace('|', "\n|"));
        }
    }
}
