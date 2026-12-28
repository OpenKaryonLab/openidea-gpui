//! Code › Unwrap/Remove: puts the body the caret is in in place of the `if`, loop, `try` or `with` around it; in an
//! `else` or a `catch` that branch stays. Works on the nodes around the caret, so in every language with a grammar.

use crate::actions::{Out, Sel, apply, line_end, line_start};
use crate::chooser::{Item, Picked};
use crate::editor::DocView;
use crate::literals::{Kind, literal_at};
use crate::prompt::Level;
use gpui_kit::component::input::{RangeDecoration, RangeDecorationStyle};
use gpui_kit::*;
use std::ops::Range;
use tree_sitter::Node;

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// The keyword of the statement that goes: `if`, `else`, `for`.
    pub label: String,
    /// The statement, and the part of it that stays.
    pub target: Range<usize>,
    pub retained: Option<Range<usize>>,
    pub range: Range<usize>,
    pub insert: String,
}

impl Choice {
    /// The edit; the caret keeps its place in the body.
    pub fn out(self, text: &str, caret: usize) -> Out {
        let kept = self.retained.filter(|r| r.contains(&caret) || r.end == caret);
        let at = kept.map_or(0, |r| {
            // The same character of the same line: only indentation differs.
            let solid = text[r.start..caret].chars().filter(|c| !c.is_whitespace()).count();
            let mut left = solid;
            let ends = self.insert.char_indices().filter(|(_, c)| !c.is_whitespace());
            let start = self.insert.len() - self.insert.trim_start().len();
            ends.map(|(i, c)| i + c.len_utf8())
                .find(|_| {
                    left = left.saturating_sub(1);
                    left == 0
                })
                .filter(|_| solid > 0)
                .unwrap_or(start)
        });
        Out { sels: vec![Sel::caret(self.range.start + at)], edits: vec![(self.range, self.insert)] }
    }
}

fn is_statement(kind: &str) -> bool {
    matches!(
        kind,
        "if_statement"
            | "if_expression"
            | "if_let_expression"
            | "for_statement"
            | "for_in_statement"
            | "for_of_statement"
            | "enhanced_for_statement"
            | "foreach_statement"
            | "for_range_loop"
            | "range_based_for_statement"
            | "for_expression"
            | "while_statement"
            | "while_expression"
            | "while_let_expression"
            | "do_statement"
            | "loop_expression"
            | "try_statement"
            | "try_with_resources_statement"
            | "with_statement"
            | "synchronized_statement"
            | "unsafe_block"
            | "lock_statement"
            | "using_statement"
    )
}

fn clause(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "else_clause" => "else",
        "elif_clause" => "elif",
        "else_if_clause" => "else if",
        "catch_clause" => "catch",
        "except_clause" => "except",
        "finally_clause" => "finally",
        _ => return None,
    })
}

fn field(node: Node) -> Option<&'static str> {
    let parent = node.parent()?;
    let mut cursor = parent.walk();
    let mut more = cursor.goto_first_child();
    while more {
        if cursor.node() == node {
            return cursor.field_name();
        }
        more = cursor.goto_next_sibling();
    }
    None
}

/// Whether `node` is a body of its parent, not its condition or header.
fn is_body(node: Node) -> bool {
    match field(node) {
        Some(
            "condition" | "left" | "right" | "value" | "pattern" | "initializer" | "update" | "resources"
            | "parameters" | "type" | "name",
        ) => false,
        Some("consequence" | "alternative" | "body") => true,
        _ => ["block", "body", "statement", "compound", "suite"].iter().any(|k| node.kind().contains(k)),
    }
}

struct Line<'t> {
    text: &'t str,
    /// The line starts in a multi-line string: its indentation is part of the value.
    in_string: bool,
    /// Text after the opening brace (`{ // why`) has no indentation of its own.
    inline: bool,
}

/// The text of `body` without its braces, indented by `base`, and the range that stays.
fn unwrap_body(text: &str, root: Node, body: Node, base: &str) -> (String, Option<Range<usize>>) {
    let (mut from, mut to) = (body.start_byte(), body.end_byte());
    if text[from..to].starts_with('{') && text[from..to].ends_with('}') && to - from > 1 {
        (from, to) = (from + 1, to - 1);
    }
    let first = line_start(text, from);
    let inline = !text[first..from].trim().is_empty();
    if !inline {
        from = first;
    }
    let in_string = |break_at: usize| literal_at(root, break_at).is_some_and(|(_, kind)| kind == Kind::String);
    let raw = &text[from..to];
    let mut lines = Vec::new();
    let mut at = from;
    for (i, line) in raw.split('\n').enumerate() {
        let end = at + line.len();
        let goes_on = end < to && in_string(end);
        lines.push(Line {
            text: if goes_on { line } else { line.trim_end() },
            in_string: i > 0 && in_string(at - 1),
            inline: inline && i == 0,
        });
        at = end + 1;
    }
    let blank = |l: &Line| l.text.trim().is_empty();
    let Some(first) = lines.iter().position(|l| !blank(l)) else { return (String::new(), None) };
    let last = lines.iter().rposition(|l| !blank(l)).unwrap_or(first);
    let lines = &lines[first..=last];
    let indented = lines.iter().filter(|l| !blank(l) && !l.in_string && !l.inline);
    let strip = indented.map(|l| l.text.len() - l.text.trim_start_matches([' ', '\t']).len()).min().unwrap_or(0);
    let out: Vec<String> = lines
        .iter()
        .map(|l| match l {
            l if l.in_string => l.text.to_owned(),
            l if blank(l) => String::new(),
            l if l.inline => format!("{base}{}", l.text.trim_start()),
            l => format!("{base}{}", &l.text[strip..]),
        })
        .collect();
    let retained = from + raw.len() - raw.trim_start().len()..from + raw.trim_end().len();
    (out.join("\n"), Some(retained))
}

fn choice(text: &str, root: Node, label: String, target: Range<usize>, body: Node) -> Choice {
    let (first, last) = (line_start(text, target.start), line_end(text, target.end));
    let base = &text[first..target.start];
    if !base.trim().is_empty() || !text[target.end..last].trim().is_empty() {
        // In the middle of a line (`} else if (…) {…}`) the branch stays a block with braces.
        let range = body.byte_range();
        return Choice {
            label,
            insert: text[range.clone()].to_owned(),
            retained: Some(range),
            range: target.clone(),
            target,
        };
    }
    let (insert, retained) = unwrap_body(text, root, body, base);
    // With an empty body the lines of the statement go.
    let range = match retained {
        None if last < text.len() => first..last + 1,
        None => first.saturating_sub(1)..last,
        Some(_) => first..last,
    };
    Choice { label, target, retained, range, insert }
}

/// The statements around `at` that can go, the innermost first.
pub fn choices(text: &str, root: Node, at: usize) -> Vec<Choice> {
    let mut out: Vec<Choice> = Vec::new();
    let Some(mut child) = root.named_descendant_for_byte_range(at, at) else { return out };
    while let Some(node) = child.parent() {
        let body = std::mem::replace(&mut child, node);
        let clause = clause(node.kind());
        let branch = self::clause(body.kind()).is_some();
        if clause.is_none() && !is_statement(node.kind()) || branch || !is_body(body) {
            continue;
        }
        let statement = |n: &Node| is_statement(n.kind());
        let target = match clause {
            // The whole statement goes, not only this branch.
            Some(_) => std::iter::successors(node.parent(), |n| n.parent()).find(statement),
            None => Some(node),
        };
        let Some(target) = target.map(|t| t.byte_range()) else { continue };
        let label = match clause {
            Some(word) => word.to_owned(),
            None if field(body) == Some("alternative") => "else".to_owned(),
            None => {
                let word: String =
                    text[target.clone()].chars().take_while(|c| c.is_ascii_alphabetic() || *c == '_').collect();
                if word.is_empty() { node.kind().split('_').next().unwrap_or_default().to_owned() } else { word }
            }
        };
        if !out.iter().any(|c| c.target == target && c.label == label) {
            out.push(choice(text, root, label, target, body));
        }
    }
    out
}

/// Unwrap/Remove: the only statement goes at once, of several the user picks one while the editor marks what goes.
pub fn run(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    if view.read_only {
        return;
    }
    let (text, caret) = {
        let s = view.state.read(cx);
        (s.text().to_string(), s.cursor())
    };
    let found = crate::smartkeys::parsed(&view.language, &text, |root| Some(choices(&text, root, caret)));
    let Some(mut found) = found else {
        return view.say(Level::Info, "Unwrap/Remove is not available for this language".into(), cx);
    };
    match found.len() {
        0 => return view.say(Level::Info, "Nothing to unwrap here".into(), cx),
        1 => {
            let out = found.remove(0).out(&text, caret);
            return view.state.update(cx, |s, cx| apply(s, out, window, cx));
        }
        _ => {}
    }
    let label = |c: &Choice| Item::new(crate::locale::message("Unwrap '{label}'", "label", &c.label));
    let items = found.iter().map(label).collect();
    let bounds = view.state.read(cx).range_to_bounds(&(caret..caret));
    let anchor = bounds.map(|b| point(b.origin.x, b.origin.y + b.size.height));
    let (me, edits) = (cx.entity(), view.edits);
    window.defer(cx, move |window, cx| {
        let Some(ws) = crate::workspace::Workspace::of_window(window, cx) else { return };
        let chooser = ws.read(cx).chooser().clone();
        chooser.update(cx, |c, cx| {
            let (view, options) = (me.clone(), found.clone());
            let pick = move |picked: Picked, window: &mut Window, cx: &mut App| {
                let Picked::Item(i) = picked else { return };
                view.update(cx, |v, cx| {
                    if v.edits == edits {
                        let out = options[i].clone().out(&text, caret);
                        v.state.update(cx, |s, cx| apply(s, out, window, cx));
                    }
                });
            };
            let title = "Choose the Statement to Unwrap/Remove";
            c.show(title, "", items, false, pick, window, cx);
            c.set_anchor(anchor, cx);
            let show = move |row: Option<usize>, cx: &mut App| {
                me.update(cx, |v, cx| mark(v, row.and_then(|i| found.get(i)), cx));
            };
            c.set_on_active(show, cx);
        });
    });
}

/// Marks in the editor what `choice` removes and what stays.
fn mark(view: &mut DocView, choice: Option<&Choice>, cx: &mut Context<DocView>) {
    let p = crate::theme::palette(cx);
    let (gone, kept) = (p.diff_deleted_stripe.opacity(0.35), p.diff_inserted_stripe.opacity(0.35));
    let mark = |range, color| RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(color);
    let marks = choice.map_or_else(Vec::new, |c| {
        let stays = c.retained.clone().unwrap_or(c.target.end..c.target.end);
        [(c.target.start..stays.start, gone), (stays.clone(), kept), (stays.end..c.target.end, gone)]
            .into_iter()
            .filter(|(range, _)| !range.is_empty())
            .map(|(range, color)| mark(range, color))
            .collect()
    });
    view.decor.unwrap.set(marks, cx);
    cx.notify();
}

#[cfg(test)]
mod tests {
    use super::{Choice, choices};

    /// The choices at `|`, each with the text it leaves.
    fn at(language: &str, marked: &str) -> Vec<(String, String)> {
        let at = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let found: Vec<Choice> =
            crate::smartkeys::parsed(language, &text, |root| Some(choices(&text, root, at))).unwrap();
        found
            .into_iter()
            .map(|c| {
                let mut new = text.clone();
                let label = c.label.clone();
                let out = c.out(&text, at);
                new.replace_range(out.edits[0].0.clone(), &out.edits[0].1);
                new.insert(out.sels[0].head, '|');
                (label, new)
            })
            .collect()
    }

    fn found(choices: &[(&str, &str)]) -> Vec<(String, String)> {
        choices.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
    }

    #[test]
    fn the_body_takes_the_place_of_the_statement() {
        assert_eq!(
            at("java", "class A { void f() {\n    if (a) {\n        foo();\n        b|ar();\n    }\n} }\n"),
            found(&[("if", "class A { void f() {\n    foo();\n    b|ar();\n} }\n")])
        );
        assert_eq!(at("javascript", "if (a) {\n  x();\n} else {\n  y|();\n}"), found(&[("else", "y|();")]));
        assert_eq!(
            at("python", "for x in xs:\n    try:\n        g|o(x)\n    except E:\n        pass\n"),
            found(&[("try", "for x in xs:\n    g|o(x)\n"), ("for", "try:\n    g|o(x)\nexcept E:\n    pass\n"),])
        );
        assert_eq!(at("python", "if a:\n    p()\nelif b:\n    |q()\n"), found(&[("elif", "|q()\n")]));
        assert_eq!(
            at("rust", "fn f() {\n    loop {\n        a|();\n    }\n}\n"),
            found(&[("loop", "fn f() {\n    a|();\n}\n")])
        );
    }

    #[test]
    fn a_branch_in_the_middle_of_a_line_keeps_its_braces_and_a_condition_has_none() {
        let found_java = at("java", "class A {{\nif (a) {\n    p();\n} else if (b) {\n    q|();\n}\n}}");
        assert_eq!(
            found_java,
            found(&[
                ("if", "class A {{\nif (a) {\n    p();\n} else {\n    q|();\n}\n}}"),
                ("else", "class A {{\nif (b) {\n    q|();\n}\n}}"),
            ])
        );
        assert_eq!(at("java", "class A {{\nif (a|b) {\n    p();\n}\n}}"), []);
    }

    #[test]
    fn an_empty_body_takes_the_lines_of_the_statement_along() {
        assert_eq!(at("javascript", "a();\nif (x) {|\n}\nb();\n"), found(&[("if", "a();\n|b();\n")]));
        assert_eq!(at("javascript", "a();\nif (x) {|\n}"), found(&[("if", "a();|")]));
    }

    #[test]
    fn text_after_the_opening_brace_does_not_set_the_indent() {
        for kept in ["// why", "foo();"] {
            assert_eq!(
                at("javascript", &format!("{{\n    if (x) {{ {kept}\n        a|();\n          b();\n    }}\n}}")),
                found(&[("if", &format!("{{\n    {kept}\n    a|();\n      b();\n}}"))])
            );
        }
        assert_eq!(at("javascript", "    if (x) { // wh|y\n    }"), found(&[("if", "    // wh|y")]));
    }

    #[test]
    fn the_lines_of_a_multi_line_string_stay() {
        let value = "\n        two  \n\n   \nzero\n        ";
        for (language, open, close, before, after) in [
            ("javascript", "const s = `", "`;", "", ""),
            ("java", "String s = \"\"\"", "\"\"\";", "class A { void f() {\n", "\n} }"),
            ("kotlin", "val s = \"\"\"", "\"\"\"", "fun f() {\n", "\n}"),
            ("php", "$s = \"", "\";", "<?php\n", "\n"),
        ] {
            let x = if language == "php" { "$x" } else { "x" };
            let from = format!(
                "{before}    if ({x}) {{\n        a|();\n        {open}{value}{close}\n        b();  \n    }}{after}"
            );
            let to = format!("{before}    a|();\n    {open}{value}{close}\n    b();{after}");
            assert_eq!(at(language, &from), found(&[("if", &to)]), "{language}");
        }
        assert_eq!(
            at("python", "if x:\n    s = f\"\"\"\n{y}\n\\n  a\\\n  end  \n{y}\"\"\"\n    b|()\n"),
            found(&[("if", "s = f\"\"\"\n{y}\n\\n  a\\\n  end  \n{y}\"\"\"\nb|()\n")])
        );
        assert_eq!(
            at("javascript", "if (x) {\n    s(`${\n      a\n    }\n  text`);\n    b|();\n}"),
            found(&[("if", "s(`${\n  a\n}\n  text`);\nb|();")])
        );
    }
}
