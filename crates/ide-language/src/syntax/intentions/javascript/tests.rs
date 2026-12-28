use super::*;
use crate::syntax::Syntax;
use crate::syntax::intentions::IntentionStyle;

/// How the actions of this file start; the other finders of these languages offer theirs too.
const TITLES: &[&str] = &["Flip '", "Replace '", "Split into 2 'if'", "Join two 'if'"];

const FLIP_IF: &[&str] = &["Flip 'if-else'"];
const MORGAN: &[&str] = &["Replace '&&' with '||'", "Replace '||' with '&&'"];
const CONDITIONAL: &[&str] = &["Replace 'if else' with '?:'", "Replace '?:' with 'if else'"];
const SPLIT: &[&str] = &["Split into 2 'if' statements"];
const JOIN: &[&str] = &["Join two 'if' statements"];
const SWITCH: &[&str] = &["Replace 'switch' with 'if'", "Replace 'if' with 'switch'"];
/// A title of the comparison.
const FLIP: &[&str] = &["Flip"];
const TS: &str = "typescript";
const TSX: &str = "typescriptreact";
const SVELTE: &str = "svelte";

/// The titles to look for, the language, the code with the caret at `¦`, and what it becomes (with the caret
/// when it has one, and any code for `*`) or none when it isn't offered.
type Row = (&'static [&'static str], &'static str, &'static str, Option<&'static str>);

fn found(lang: &str, marked: &str) -> Vec<(String, String, usize)> {
    let caret = marked.find('¦').expect("a caret");
    let text = marked.replacen('¦', "", 1);
    let style = IntentionStyle { unit: "  ".into(), php_level: None };
    Syntax::new()
        .intentions(&LanguageId::new(lang), &text, caret..caret, &style)
        .into_iter()
        .filter(|i| TITLES.iter().any(|t| i.title.starts_with(t)))
        .map(|i| {
            assert!(i.edits.windows(2).all(|w| w[0].0.end < w[1].0.start), "{:?}", i.edits);
            (i.title.into_owned(), apply(&text, &i.edits), i.select.start)
        })
        .collect()
}

fn check(rows: &[Row]) {
    let mut wrong = Vec::new();
    for (titles, lang, marked, expected) in rows {
        // A second `¦` ends a selection, for which the editor doesn't ask.
        if marked.matches('¦').count() > 1 {
            continue;
        }
        let is_flip = *titles == FLIP;
        let got = found(lang, marked)
            .into_iter()
            .find(|(t, ..)| if is_flip { t.starts_with("Flip '") && t != FLIP_IF[0] } else { titles.contains(&&**t) });
        let got = got.map(|(_, mut text, caret)| {
            if expected.is_some_and(|e| e.contains('¦')) {
                text.insert(caret, '¦');
            }
            text
        });
        let same = match (&got, expected) {
            (Some(_), Some("*")) => true,
            (got, expected) => got.as_deref() == *expected,
        };
        if !same {
            wrong.push(format!("{lang}: {marked}\n  expected {expected:?}\n  got      {got:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} of {} wrong\n{}", wrong.len(), rows.len(), wrong.join("\n"));
}

#[test]
fn flips_if_else() {
    check(FLIP_IF_ROWS);
}

#[test]
fn applies_de_morgans_laws() {
    check(DE_MORGAN);
}

#[test]
fn turns_if_else_into_a_conditional_and_back() {
    check(CONDITIONAL_ROWS);
}

#[test]
fn splits_and_joins_ifs() {
    check(SPLIT_IF);
}

#[test]
fn flips_comparisons() {
    check(FLIP_COMPARISON);
}

#[test]
fn turns_switch_into_if_and_back() {
    check(SWITCH_IF);
}

#[test]
fn names_what_it_changes_and_keeps_the_caret() {
    let one = |marked: &str| {
        let (title, mut text, caret) = found(TS, marked).into_iter().next().expect("an intention");
        text.insert(caret, '¦');
        (title, text)
    };
    let row = |title: &str, text: &str| (title.to_owned(), text.to_owned());
    assert_eq!(one("if (!(a ¦&& b)) {}"), row("Replace '&&' with '||'", "if (!a |¦| !b) {}"));
    assert_eq!(one("if (a ¦|| b) {}").0, "Replace '||' with '&&'");
    assert_eq!(one("¦if (é) {} else {}"), row("Flip 'if-else'", "¦if (!é) {} else {}"));
    assert_eq!(one("if (!(a))¦ {} else {}"), row("Flip 'if-else'", "if (a)¦ {} else {}"));
    for (operator, flipped, title) in [
        ("==", "==", "Flip '=='"),
        ("!=", "!=", "Flip '!='"),
        ("===", "===", "Flip '==='"),
        ("!==", "!==", "Flip '!=='"),
        ("<", ">", "Flip '<' to '>'"),
        (">", "<", "Flip '>' to '<'"),
        ("<=", ">=", "Flip '<=' to '>='"),
        (">=", "<=", "Flip '>=' to '<='"),
    ] {
        let (got, text) = one(&format!("if (a.b ¦{operator} c()) {{}}"));
        assert_eq!((got.as_str(), text.replace('¦', "")), (title, format!("if (c() {flipped} a.b) {{}}")));
    }
}

#[test]
fn finds_the_script_of_a_component() {
    let code = "<template><p>é</p></template>\n<script setup lang=\"ts\">\nif (a ¦< b) {} // c\n</script>\n";
    let (title, text, _) = found("vue", code).into_iter().next().expect("an intention");
    assert_eq!(title, "Flip '<' to '>'");
    assert_eq!(text, code.replace("a ¦< b", "b > a"));
    assert!(found("vue", "<template><p>{{ a ¦< b }}</p></template>\n<script>\nx();\n</script>\n").is_empty());
}

const FLIP_IF_ROWS: &[Row] = &[
    // swaps the branches with the comments in them
    (
        FLIP_IF,
        TSX,
        "¦if (ok) { // yes\n  a();\n} else {\n  b();\n}\n// then\nc();",
        Some("if (!ok) {\n  b();\n} else { // yes\n  a();\n}\n// then\nc();"),
    ),
    // negates %s
    (FLIP_IF, TSX, "¦if (ok) { a(); } else { b(); }", Some("if (!ok) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (!ok) { a(); } else { b(); }", Some("if (ok) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (!!ok) { a(); } else { b(); }", Some("if (!ok) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (!(a < b)) { a(); } else { b(); }", Some("if (a < b) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (!(a, b)) { a(); } else { b(); }", Some("if (a, b) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (true) { a(); } else { b(); }", Some("if (false) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (a === b) { a(); } else { b(); }", Some("if (a !== b) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (a != null) { a(); } else { b(); }", Some("if (a == null) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (a < b) { a(); } else { b(); }", Some("if (!(a < b)) { b(); } else { a(); }")),
    (
        FLIP_IF,
        TSX,
        "¦if (a instanceof B) { a(); } else { b(); }",
        Some("if (!(a instanceof B)) { b(); } else { a(); }"),
    ),
    (FLIP_IF, TSX, "¦if (a = next()) { a(); } else { b(); }", Some("if (!(a = next())) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (a ?? b) { a(); } else { b(); }", Some("if (!(a ?? b)) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (await load()) { a(); } else { b(); }", Some("if (!await load()) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (typeof a) { a(); } else { b(); }", Some("if (!(typeof a)) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (a as boolean) { a(); } else { b(); }", Some("if (!(a as boolean)) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (user?.names[0]) { a(); } else { b(); }", Some("if (!user?.names[0]) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if ((a === b)) { a(); } else { b(); }", Some("if ((a !== b)) { b(); } else { a(); }")),
    // applies De Morgan's laws to %s
    (FLIP_IF, TSX, "¦if (a && !b) { a(); } else { b(); }", Some("if (!a || b) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (a || b || c) { a(); } else { b(); }", Some("if (!a && !b && !c) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (a && b || c) { a(); } else { b(); }", Some("if ((!a || !b) && !c) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (a || b && c) { a(); } else { b(); }", Some("if (!a && (!b || !c)) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if ((a || b) && c) { a(); } else { b(); }", Some("if ((!a && !b) || !c) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (!(a ?? b) && c) { a(); } else { b(); }", Some("if ((a ?? b) || !c) { b(); } else { a(); }")),
    (FLIP_IF, TSX, "¦if (!(a = b) || c) { a(); } else { b(); }", Some("if ((a = b) && !c) { b(); } else { a(); }")),
    (
        FLIP_IF,
        TSX,
        "¦if (a // first\n  && b // second\n) { a(); } else { b(); }",
        Some("if (!a // first\n  || !b // second\n) { b(); } else { a(); }"),
    ),
    (FLIP_IF, TSX, "¦if (!(a // why\n)) { a(); } else { b(); }", Some("if ((a // why\n)) { b(); } else { a(); }")),
    // puts an else-if into braces and leaves the lines of its template strings alone
    (
        FLIP_IF,
        TSX,
        "  ¦if (a) {\n    x();\n  } else if (b) {\n    y(`1\n  2`);\n\n    z();\n  } else {\n    w();\n  }",
        Some(
            "  if (!a) {\n    if (b) {\n      y(`1\n  2`);\n\n      z();\n    } else {\n      w();\n    }\n  } else {\n    x();\n  }",
        ),
    ),
    // leaves the lines of a JSX attribute alone
    (
        FLIP_IF,
        TSX,
        "¦if (a) {\n} else if (b) {\n  x = <p title=\"1\n  2\" />;\n}",
        Some("if (!a) {\n  if (b) {\n    x = <p title=\"1\n  2\" />;\n  }\n} else {\n}"),
    ),
    // is not offered when a comment next to a branch would end up at the other one
    (FLIP_IF, TSX, "¦if (a) return 1; // cached\nelse return 2;", None),
    (FLIP_IF, TSX, "¦if (a) return 1;\nelse return 2; // computed", None),
    (FLIP_IF, TSX, "¦if (a) {\n}\n// otherwise\nelse {\n}", None),
    (FLIP_IF, TSX, "¦if (a)\n  // @ts-expect-error\n  x();\nelse y();", None),
    // flips an else-if on its own
    (
        FLIP_IF,
        TSX,
        "if (a) {\n  x();\n} else if (¦b) {\n  y();\n} else {\n  z();\n}",
        Some("if (a) {\n  x();\n} else if (!b) {\n  z();\n} else {\n  y();\n}"),
    ),
    // keeps an if without else from taking the else of the flipped one
    (
        FLIP_IF,
        TSX,
        "¦if (a) x();\nelse for (const i of s) if (i) y();",
        Some("if (!a) {\n  for (const i of s) if (i) y();\n}\nelse x();"),
    ),
    // indents a wrapped statement that was already on its own line once
    (
        FLIP_IF,
        TSX,
        "¦if (a) x();\nelse\n  for (const i of s) {\n    y(i);\n  }",
        Some("if (!a) {\n  for (const i of s) {\n    y(i);\n  }\n}\nelse\n  x();"),
    ),
    // keeps `else` apart from the statement moved behind it
    (FLIP_IF, TSX, "¦if(a)return 1;else{ return 2; }", Some("if(!a){ return 2; }else return 1;")),
    // flips branches without braces
    (FLIP_IF, TSX, "¦if (a)\n  return 1;\nelse\n  return 2;", Some("if (!a)\n  return 2;\nelse\n  return 1;")),
    (FLIP_IF, TSX, "¦if (a)\n  x();\nelse {\n  y();\n}", Some("if (!a) {\n  y();\n}\nelse x();")),
    (FLIP_IF, TSX, "¦if (a)\n{\n  x();\n}\nelse\n{\n  y();\n}", Some("if (!a)\n{\n  y();\n}\nelse\n{\n  x();\n}")),
    // adds a semicolon only where the code needs one
    (FLIP_IF, TSX, "¦if (a) { x() } else y()", Some("if (!a) y(); else { x() }")),
    (FLIP_IF, TSX, "¦if (a) x()\nelse { y() }\n[1].map(z)", Some("if (!a) { y() }\nelse x();\n[1].map(z)")),
    (FLIP_IF, TSX, "¦if (a) x()\nelse { y() }\nz()", Some("if (!a) { y() }\nelse x()\nz()")),
    // is offered from the keyword to the end of the condition
    (FLIP_IF, TSX, "if¦ (a) {} else {}", Some("*")),
    (FLIP_IF, TSX, "if (a¦) {} else {}", Some("*")),
    (FLIP_IF, TSX, "if (a)¦ {} else {}", Some("*")),
    (FLIP_IF, TSX, "if (a)¦{} else {}", Some("*")),
    (FLIP_IF, TSX, "if (a) {¦} else {}", None),
    (FLIP_IF, TSX, "if (a) {} else¦ {}", None),
    (FLIP_IF, TSX, "if (a) { x¦(); } else {}", None),
    (FLIP_IF, TSX, "if (list.some((i) => { return i¦; })) {} else {}", None),
    (FLIP_IF, TSX, "if (¦a¦) {} else {}", None),
    // is not offered without an else, on broken code or in a read-only file
    (FLIP_IF, TSX, "¦if (a) {}", None),
    (FLIP_IF, TSX, "¦if (a {} else {}", None),
    (FLIP_IF, TSX, "¦if () {} else {}", None),
    (FLIP_IF, TSX, "¦if (a) { x( } else {}", None),
    // is not offered where the grammar groups the condition differently than the language
    (FLIP_IF, TS, "¦if (new A && b || c) {} else {}", Some("if ((!(new A) || !b) && !c) {} else {}")),
    (FLIP_IF, TS, "¦if (a && <boolean>b || c) {} else {}", Some("if ((!a || !(<boolean>b)) && !c) {} else {}")),
    (FLIP_IF, TS, "¦if (i < s.length && x > (y + 1)) {} else {}", None),
    (FLIP_IF, TS, "¦if (a < b || c > (d)) {} else {}", Some("if (!(a < b) && !(c > (d))) {} else {}")),
    (FLIP_IF, TS, "¦if (x || a<b && c>[0]) {} else {}", Some("if (!x && (!(a<b) || !(c>[0]))) {} else {}")),
    (FLIP_IF, TS, "¦if (x < lo | x > (hi)) {} else {}", None),
    (FLIP_IF, TS, "¦if (a < b && c > (d) || !e) {} else {}", Some("if ((!(a < b) || !(c > (d))) && e) {} else {}")),
    (FLIP_IF, TS, "¦if (new A || new B()) {} else {}", Some("if (!(new A) && !(new B())) {} else {}")),
    (
        FLIP_IF,
        TSX,
        "function* f() { ¦if (yield a === b) {} else {} }",
        Some("function* f() { if (!(yield a === b)) {} else {} }"),
    ),
    (
        FLIP_IF,
        TSX,
        "function* f() { ¦if ((yield a) && b) { x = yield a + b; } else {} }",
        Some("function* f() { if (!(yield a) || !b) {} else { x = yield a + b; } }"),
    ),
    (
        FLIP_IF,
        TSX,
        "¦if (is<A>(x) && new A()) { a(); } else { b(); }",
        Some("if (!is<A>(x) || !(new A())) { b(); } else { a(); }"),
    ),
    (
        FLIP_IF,
        TSX,
        "¦if (i < n && x > y) { a(); } else { b(); }",
        Some("if (!(i < n) || !(x > y)) { b(); } else { a(); }"),
    ),
];

const DE_MORGAN: &[Row] = &[
    // negates %s from the outside
    (MORGAN, TSX, "if (a ¦&& b) {}", Some("if (!(!a || !b)) {}")),
    (MORGAN, TSX, "if (a ||¦ b) {}", Some("if (!(!a && !b)) {}")),
    (MORGAN, TSX, "if (a && b ¦&& c) {}", Some("if (!(!a || !b || !c)) {}")),
    (MORGAN, TSX, "if (a ¦&& b && c) {}", Some("if (!(!a || !b || !c)) {}")),
    (MORGAN, TSX, "if (a ¦&& b || c) {}", Some("if (!(!a || !b) || c) {}")),
    (MORGAN, TSX, "if (a && b ¦|| c) {}", Some("if (!((!a || !b) && !c)) {}")),
    (MORGAN, TSX, "if (a < 1 ¦|| !b) {}", Some("if (!(!(a < 1) && b)) {}")),
    (MORGAN, TSX, "if (a // first\n  ¦&& b) {}", Some("if (!(!a // first\n  || !b)) {}")),
    // removes the negation of %s
    (MORGAN, TSX, "if (!(a ¦&& b)) {}", Some("if (!a || !b) {}")),
    (MORGAN, TSX, "if (¦!(a && b)) {}", Some("if (!a || !b) {}")),
    (MORGAN, TSX, "if (!¦(!a || b === 1)) {}", Some("if (a && b !== 1) {}")),
    (MORGAN, TSX, "if (!(\n  a ¦&&\n  b\n)) {}", Some("if (!a ||\n  !b) {}")),
    (MORGAN, TSX, "if (!!(a ¦&& b)) {}", Some("if (!(!a || !b)) {}")),
    (MORGAN, TSX, "if ((!(a ¦&& b))) {}", Some("if ((!a || !b)) {}")),
    // keeps parentheses where the new operator binds looser than what is around it
    (MORGAN, TSX, "if (!(a ¦&& b) && c) {}", Some("if ((!a || !b) && c) {}")),
    (MORGAN, TSX, "if (c && !(a ¦|| b)) {}", Some("if (c && !a && !b) {}")),
    (MORGAN, TSX, "if (c || !(a ¦|| b)) {}", Some("if (c || !a && !b) {}")),
    (MORGAN, TSX, "if (c || !(a ¦&& b)) {}", Some("if (c || !a || !b) {}")),
    (MORGAN, TSX, "x = c ?? !(a ¦&& b);", Some("x = c ?? (!a || !b);")),
    (MORGAN, TSX, "x = !(a ¦&& b) === c;", Some("x = (!a || !b) === c;")),
    (MORGAN, TSX, "x = !(a ¦&& b) as boolean;", Some("x = (!a || !b) as boolean;")),
    // works in every kind of condition
    (MORGAN, TSX, "while (a ¦&& b) {}", Some("while (!(!a || !b)) {}")),
    (MORGAN, TSX, "do {} while (a ¦&& b);", Some("do {} while (!(!a || !b));")),
    (MORGAN, TSX, "for (; a ¦&& b;) {}", Some("for (; !(!a || !b);) {}")),
    (MORGAN, TSX, "for (let i = 0; a ¦&& b; i++) {}", Some("for (let i = 0; !(!a || !b); i++) {}")),
    (MORGAN, TSX, "x = a ¦&& b ? c : d;", Some("x = !(!a || !b) ? c : d;")),
    // is offered for a value only when the value stays the same
    (MORGAN, TSX, "const x = a > 1 ¦&& b === 2;", Some("const x = !(!(a > 1) || b !== 2);")),
    (MORGAN, TSX, "f((a in b) ¦|| !c, d);", Some("f(!(!(a in b) && c), d);")),
    (MORGAN, TSX, "const x = !(a ¦&& b);", Some("const x = !a || !b;")),
    (MORGAN, TSX, "const f = (x) => !(x.a ¦|| x.b);", Some("const f = (x) => !x.a && !x.b;")),
    (MORGAN, TSX, "const x = !(!!a ¦&& b);", Some("const x = !a || !b;")),
    (MORGAN, TSX, "const x = a ¦&& b;", None),
    (MORGAN, TSX, "const x = a > 1 ¦&& b;", None),
    (MORGAN, TSX, "f(a ¦|| {});", None),
    (MORGAN, TSX, "const x = !(!a ¦&& b);", None),
    (MORGAN, TSX, "const x = !(b ¦|| (c && !a));", None),
    (MORGAN, TSX, "const x = c ? a ¦&& b : d;", None),
    (MORGAN, TSX, "for (a ¦&& b; ; ) {}", None),
    (MORGAN, TSX, "for (; ; a ¦&& b) {}", None),
    (MORGAN, TSX, "if (f(a ¦&& b)) {}", None),
    (MORGAN, TSX, "const x = <p>{a ¦&& <b />}</p>;", None),
    // keeps a keyword apart from the expression
    (MORGAN, TSX, "function f() { return!(!!!a ¦&& b === 1) }", Some("function f() { return !!a || b !== 1 }")),
    (MORGAN, TSX, "function f() { return!(!(a in b) ¦&& c) }", Some("function f() { return (a in b) || !c }")),
    (MORGAN, TSX, "function f() { return !(\n  a ¦&& b\n); }", Some("function f() { return !a || !b; }")),
    // keeps parentheses around a comment that would end a `return`
    (
        MORGAN,
        TSX,
        "function f() { return !(! // why\n (a in b) ¦&& c); }",
        Some("function f() { return (// why\n (a in b) || !c); }"),
    ),
    // is offered only on the operator and the negation
    (MORGAN, TSX, "if (¦a && b) {}", None),
    (MORGAN, TSX, "if (a && b¦) {}", None),
    (MORGAN, TSX, "if (a¦ && b) {}", None),
    (MORGAN, TSX, "if (a ¦&&¦ b) {}", None),
    (MORGAN, TSX, "if (¦!a && b) {}", None),
    (MORGAN, TSX, "x = a ¦?? b;", None),
    (MORGAN, TSX, "x = a ¦? b : c;", None),
    (MORGAN, TSX, "if (a ¦=== b) {}", None),
    (MORGAN, TSX, "x = a ¦& b;", None),
    // is not offered with a comment beside the parentheses, on broken code or in a read-only file
    (MORGAN, TSX, "if (!(a ¦&& b /* why */)) {}", None),
    (MORGAN, TSX, "if (!( // why\n  a ¦&& b)) {}", None),
    (MORGAN, TSX, "if (a ¦&& ) {}", None),
    (MORGAN, TSX, "if (¦!()) {}", None),
    (MORGAN, TSX, "x = ¦!(", None),
    (MORGAN, TSX, "x = ¦!(/* a */", None),
    // is not offered where the grammar groups the expression differently than the language
    (MORGAN, TS, "if (new A ¦&& b) {}", Some("if (!(!(new A) || !b)) {}")),
    (MORGAN, TS, "if (<boolean>a ¦&& b) {}", Some("if (!(!(<boolean>a) || !b)) {}")),
    (MORGAN, TS, "if (c || i < n && x > (y) ¦|| b) {}", Some("if (!(!c && (!(i < n) || !(x > (y))) && !b)) {}")),
    (MORGAN, TS, "const big = a > lim\n!(busy) ¦&& !stop", Some("const big = a > lim\n!((busy) || stop)")),
    (MORGAN, TS, "function* f() { if (yield a ¦&& b) {} }", None),
    (MORGAN, TS, "function* f() { if (yield x && (a ¦&& b)) {} }", None),
];

const CONDITIONAL_ROWS: &[Row] = &[
    // rewrites %s
    (CONDITIONAL, TSX, "¦if (a) { return 1; } else { return 2; }", Some("return a ¦? 1 : 2;")),
    (CONDITIONAL, TSX, "if (¦a) return 1; else return 2;", Some("return a ¦? 1 : 2;")),
    (CONDITIONAL, TSX, "if (a¦) x = 1; else { x = 2; }", Some("x = a ¦? 1 : 2;")),
    (CONDITIONAL, TSX, "¦if (a) x += 1; else x += 2;", Some("x += a ¦? 1 : 2;")),
    (CONDITIONAL, TSX, "¦if (f()) this.x = 1; else this.x = 2;", Some("this.x = f() ¦? 1 : 2;")),
    (CONDITIONAL, TSX, "¦if (f()) x = 1; else x = 2;", Some("x = f() ¦? 1 : 2;")),
    (CONDITIONAL, TSX, "¦if (a.b) o.list[i] = 1; else o.list[i] = 2;", Some("o.list[i] = a.b ¦? 1 : 2;")),
    (
        CONDITIONAL,
        TSX,
        "if (a) return 0; else ¦if (b) return 1; else return 2;",
        Some("if (a) return 0; else return b ¦? 1 : 2;"),
    ),
    // adds the parentheses %s needs
    (CONDITIONAL, TSX, "¦if (x = f()) return 1; else return 2;", Some("return (x = f()) ¦? 1 : 2;")),
    (CONDITIONAL, TSX, "¦if (a ? b : c) return 1; else return 2;", Some("return (a ? b : c) ¦? 1 : 2;")),
    (CONDITIONAL, TSX, "¦if (a, b) return 1; else return 2;", Some("return (a, b) ¦? 1 : 2;")),
    (CONDITIONAL, TSX, "¦if (a as T) return 1; else return 2;", Some("return (a as T) ¦? 1 : 2;")),
    (CONDITIONAL, TSX, "¦if (a && b as T) return -1; else return 2;", Some("return (a && b as T) ¦? -1 : 2;")),
    (CONDITIONAL, TSX, "¦if (a ?? b) return 1; else return 2;", Some("return a ?? b ¦? 1 : 2;")),
    (CONDITIONAL, TSX, "¦if (a) return b, c; else return d, e;", Some("return a ¦? (b, c) : (d, e);")),
    (CONDITIONAL, TSX, "¦if (a) return () => 1; else return x = 2;", Some("return a ¦? () => 1 : x = 2;")),
    // keeps the style without semicolons, unless the next line would continue the statement
    (CONDITIONAL, TSX, "¦if (a) {\n  x = 1\n} else {\n  x = 2\n}\nfoo()", Some("x = a ¦? 1 : 2\nfoo()")),
    (CONDITIONAL, TSX, "¦if (a) {\n  x = 1\n} else {\n  x = 2\n}\n(foo)()", Some("x = a ¦? 1 : 2;\n(foo)()")),
    (CONDITIONAL, TSX, "¦if (a) {\n  x = 1\n} else {\n  x = 2\n} foo()", Some("x = a ¦? 1 : 2; foo()")),
    // moves the lines of a value to the indentation of the statement, but not those of a string
    (
        CONDITIONAL,
        TSX,
        "  ¦if (a) {\n    return f({\n      b,\n    });\n  } else {\n    return `x\n      y`;\n  }",
        Some("  return a ¦? f({\n    b,\n  }) : `x\n      y`;"),
    ),
    // isn't offered with %s
    (CONDITIONAL, TSX, "¦if (a) return 1;", None),
    (CONDITIONAL, TSX, "¦if (a) x = 1; else y = 2;", None),
    (CONDITIONAL, TSX, "¦if (a) x = 1; else x += 2;", None),
    (CONDITIONAL, TSX, "¦if (a) return 1; else x = 2;", None),
    (CONDITIONAL, TSX, "¦if (a) return; else return 2;", None),
    (CONDITIONAL, TSX, "¦if (a) { f(); return 1; } else return 2;", None),
    (CONDITIONAL, TSX, "¦if (a) {} else return 2;", None),
    (CONDITIONAL, TSX, "¦if (a) f(); else g();", None),
    (CONDITIONAL, TSX, "¦if (a) {\n  // why\n  return 1;\n} else return 2;", None),
    (CONDITIONAL, TSX, "¦if (a) return /* b */ 1; else return 2;", None),
    (CONDITIONAL, TSX, "¦if (next()) list[i] = 1; else list[i] = 2;", None),
    (CONDITIONAL, TSX, "¦if (next()) x += 1; else x += 2;", None),
    (CONDITIONAL, TSX, "¦if (o.y) x ??= 1; else x ??= 2;", None),
    (CONDITIONAL, TSX, "¦if (a) list[i++] = 1; else list[i++] = 2;", None),
    (CONDITIONAL, TSX, "¦if (a) (b as T).x = 1; else (b as T).x = 2;", None),
    (CONDITIONAL, TSX, "¦if (a) [x] = b; else [x] = c;", None),
    (CONDITIONAL, TSX, "if (a) { ¦return 1; } else { return 2; }", None),
    (CONDITIONAL, TSX, "¦if (a) return 1 +; else return 2;", None),
    // keeps a comment inside a value
    (CONDITIONAL, TSX, "¦if (a) return f(/* b */ 1); else return 2;", Some("return a ¦? f(/* b */ 1) : 2;")),
    // rewrites %s
    (CONDITIONAL, TSX, "return a ¦? 1 : 2;", Some("¦if (a) {\n  return 1;\n} else {\n  return 2;\n}")),
    (CONDITIONAL, TSX, "return a ? 1 ¦: 2;", Some("¦if (a) {\n  return 1;\n} else {\n  return 2;\n}")),
    (CONDITIONAL, TSX, "return (a) ?¦ 1 : 2", Some("¦if (a) {\n  return 1\n} else {\n  return 2\n}")),
    (CONDITIONAL, TSX, "o.x += a ¦? 1 : 2;", Some("¦if (a) {\n  o.x += 1;\n} else {\n  o.x += 2;\n}")),
    (CONDITIONAL, TSX, "const x: T = a ¦? 1 : 2;", Some("let x: T;\n¦if (a) {\n  x = 1;\n} else {\n  x = 2;\n}")),
    (
        CONDITIONAL,
        TSX,
        "let x: T | null = a ¦? 1 : 2;",
        Some("let x: T | null;\n¦if (a) {\n  x = 1;\n} else {\n  x = 2;\n}"),
    ),
    (CONDITIONAL, TSX, "var x = a ¦? 1 : 2", Some("var x\n¦if (a) {\n  x = 1\n} else {\n  x = 2\n}")),
    (CONDITIONAL, TSX, "a ¦? f() : g();", Some("¦if (a) {\n  f();\n} else {\n  g();\n}")),
    (CONDITIONAL, TSX, "return a ¦? 1 : b ? 2 : 3;", Some("¦if (a) {\n  return 1;\n} else {\n  return b ? 2 : 3;\n}")),
    (CONDITIONAL, TSX, "return (\n  a ¦? 1 : 2\n);", Some("¦if (a) {\n  return 1;\n} else {\n  return 2;\n}")),
    (
        CONDITIONAL,
        TSX,
        "switch (a) {\n  case 1:\n    return b ¦? 1 : 2;\n}",
        Some("switch (a) {\n  case 1:\n    ¦if (b) {\n      return 1;\n    } else {\n      return 2;\n    }\n}"),
    ),
    // puts the statement in braces when it is the body of another one
    (
        CONDITIONAL,
        TSX,
        "if (a) return b ¦? 1 : 2;\nelse f();",
        Some("if (a) {\n  ¦if (b) {\n    return 1;\n  } else {\n    return 2;\n  }\n}\nelse f();"),
    ),
    // doesn't start a statement with a brace, a function or a class
    (
        CONDITIONAL,
        TSX,
        "a ¦? {}.b() : function () {}();",
        Some("¦if (a) {\n  ({}.b());\n} else {\n  (function () {}());\n}"),
    ),
    // aligns values that take several lines
    (
        CONDITIONAL,
        TSX,
        "  return a\n    ¦? f({\n        b,\n      })\n    : c\n        .d()\n        .e();",
        Some("  ¦if (a) {\n    return f({\n      b,\n    });\n  } else {\n    return c\n      .d()\n      .e();\n  }"),
    ),
    (
        CONDITIONAL,
        TSX,
        "return a ¦? (\n  <b>\n    {c}\n  </b>\n) : null;",
        Some("¦if (a) {\n  return (\n    <b>\n      {c}\n    </b>\n  );\n} else {\n  return null;\n}"),
    ),
    (
        CONDITIONAL,
        TSX,
        "x = a ¦? f(`\nb`, {\n    c,\n  }) : 2;",
        Some("¦if (a) {\n  x = f(`\nb`, {\n    c,\n  });\n} else {\n  x = 2;\n}"),
    ),
    // aligns a condition that takes several lines
    (
        CONDITIONAL,
        TSX,
        "  const x =\n    a &&\n    b\n      ¦? 1\n      : 2;",
        Some("  let x;\n  ¦if (a &&\n    b) {\n    x = 1;\n  } else {\n    x = 2;\n  }"),
    ),
    // isn't offered for %s
    (CONDITIONAL, TSX, "f(a ¦? 1 : 2);", None),
    (CONDITIONAL, TSX, "return 1 + (a ¦? 1 : 2);", None),
    (CONDITIONAL, TSX, "return a ? 1 : b ¦? 2 : 3;", None),
    (CONDITIONAL, TSX, "const f = () => a ¦? 1 : 2;", None),
    (CONDITIONAL, TSX, "let x = a ¦? 1 : 2, y;", None),
    (CONDITIONAL, TSX, "export const x = a ¦? 1 : 2;", None),
    (CONDITIONAL, TSX, "for (let i = a ¦? 1 : 2; ; ) {}", None),
    (CONDITIONAL, TSX, "const { x } = a ¦? b : c;", None),
    (CONDITIONAL, TSX, "f(x = a ¦? 1 : 2);", None),
    (CONDITIONAL, TSX, "list[i] = next() ¦? 1 : 2;", None),
    (CONDITIONAL, TSX, "x ??= o.y ¦? 1 : 2;", None),
    (CONDITIONAL, TSX, "function* f() { yield a ¦? 1 : 2; }", None),
    (CONDITIONAL, TSX, "function* f() { x = yield a ¦? 1 : 2; }", None),
    (CONDITIONAL, TSX, "return a // why\n  ¦? 1 : 2;", None),
    (CONDITIONAL, TSX, "return a ¦? /* b */ 1 : 2;", None),
    (CONDITIONAL, TSX, "return a ? ¦1 : 2;", None),
    (CONDITIONAL, TSX, "type A = { b¦?: string };", None),
    (CONDITIONAL, TSX, "type A = B extends C ¦? D : E;", None),
    (CONDITIONAL, TSX, "return a ¦? 1 : ;", None),
    // leaves %s alone
    (CONDITIONAL, SVELTE, "<p>{a ¦? b : c}</p>", None),
    (CONDITIONAL, SVELTE, "<p class={a ¦? 'x' : 'y'}></p>", None),
    (CONDITIONAL, SVELTE, "{#if a ¦? b : c}x{/if}", None),
    (CONDITIONAL, SVELTE, "{@const x = a ¦? 1 : 2}", None),
    (CONDITIONAL, SVELTE, "<script>$: x = a ¦? 1 : 2;</script>", None),
    // rewrites statements in the script and in event handlers
    (
        CONDITIONAL,
        SVELTE,
        "<script>x = a ¦? 1 : 2;</script>",
        Some("<script>¦if (a) {\n  x = 1;\n} else {\n  x = 2;\n}</script>"),
    ),
    (CONDITIONAL, SVELTE, "<b on:click={() => { x = a ¦? 1 : 2; }} />", None),
];

const SPLIT_IF: &[Row] = &[
    // nests the right operand of && and indents the body
    (
        SPLIT,
        TSX,
        "  if (a &¦& b) {\n    x();\n\n    y();\n  }\n  z();",
        Some("  if (a) {\n    if (b) {\n      x();\n\n      y();\n    }\n  }\n  z();"),
    ),
    (SPLIT, TSX, "if (a &¦& b) x()\nz()", Some("if (a) {\n  if (b) x()\n}\nz()")),
    (SPLIT, TSX, "if (a &¦& b)\n  x();", Some("if (a) {\n  if (b)\n    x();\n}")),
    // gives || an else if with a copy of the body, before the else there is
    (
        SPLIT,
        TSX,
        "if (a |¦| b) {\n  x();\n} else {\n  y();\n}",
        Some("if (a) {\n  x();\n} else if (b) {\n  x();\n} else {\n  y();\n}"),
    ),
    (SPLIT, TSX, "if (a |¦| b)\n{\n  x();\n}", Some("if (a)\n{\n  x();\n}\nelse if (b)\n{\n  x();\n}")),
    // puts an unbraced body of || in braces, so that no else changes its if
    (SPLIT, TSX, "if (a |¦| b) x()\nelse y()", Some("if (a) {\n  x()\n} else if (b) {\n  x()\n}\nelse y()")),
    (SPLIT, TSX, "if (a |¦| b)\n  if (c) x();", Some("if (a) {\n  if (c) x();\n} else if (b) {\n  if (c) x();\n}")),
    // splits a chain at the caret, and only at its own operators
    (SPLIT, TSX, "if (a && b &¦& c) {}", Some("if (a && b) {\n  if (c) {}\n}")),
    (SPLIT, TSX, "if (a &¦& b && c) {}", Some("if (a) {\n  if (b && c) {}\n}")),
    (SPLIT, TSX, "if (a |¦| b && c) {}", Some("if (a) {} else if (b && c) {}")),
    (SPLIT, TSX, "if (a &¦& (b || c)) {}", Some("if (a) {\n  if (b || c) {}\n}")),
    (SPLIT, TSX, "if (a || b &¦& c) {}", None),
    (SPLIT, TSX, "if (a && (b |¦| c)) {}", None),
    (SPLIT, TSX, "if (!(a &¦& b)) {}", None),
    (SPLIT, TSX, "if (f(a &¦& b)) {}", None),
    (SPLIT, TSX, "if (a &¦& b ? c : d) {}", None),
    (SPLIT, TSX, "if (a ?¦? b) {}", None),
    // drops the line breaks and parentheses around the whole condition
    (
        SPLIT,
        TSX,
        "if (\n  a &&\n  b &¦&\n  f(\n    c,\n  )\n) {\n  x();\n}",
        Some("if (a &&\n  b) {\n  if (f(\n      c,\n    )) {\n    x();\n  }\n}"),
    ),
    (SPLIT, TSX, "if(((a &¦& b))){}", Some("if(a) {\n  if (b){}\n}")),
    // splits an else if
    (
        SPLIT,
        TSX,
        "if (p) {\n  o();\n} else if (a &¦& b) {\n  x();\n}",
        Some("if (p) {\n  o();\n} else if (a) {\n  if (b) {\n    x();\n  }\n}"),
    ),
    // leaves the lines of a template string alone
    (SPLIT, TSX, "if (a &¦& b) {\n  x(`\n  one\n`);\n}", Some("if (a) {\n  if (b) {\n    x(`\n  one\n`);\n  }\n}")),
    // keeps comments, or isn't offered when one has no place to go
    (
        SPLIT,
        TSX,
        "if (a &¦& b) { // why\n  x();\n} // end",
        Some("if (a) {\n  if (b) { // why\n    x();\n  }\n} // end"),
    ),
    (SPLIT, TSX, "if (a &¦& b /* 1 */ && c) {}", Some("if (a) {\n  if (b /* 1 */ && c) {}\n}")),
    (SPLIT, TSX, "if (a // one\n  &¦& b) {}", None),
    (SPLIT, TSX, "if (a &¦& /* two */ b) {}", None),
    (SPLIT, TSX, "if (/* 0 */ a &¦& b) {}", None),
    (SPLIT, TSX, "if (a &¦& b) /* 3 */ {}", None),
    (SPLIT, TSX, "if (a |¦| b) // 4\n  x();", None),
    // is not offered on && with an else, off the operator, on broken code or in a read-only file
    (SPLIT, TSX, "if (a &¦& b) {} else {}", None),
    (SPLIT, TSX, "i¦f (a && b) {}", None),
    (SPLIT, TSX, "if (a¦ && b) {}", None),
    (SPLIT, TSX, "if (a ¦&¦& b) {}", None),
    (SPLIT, TSX, "if (a &¦& ) {}", None),
    (SPLIT, TSX, "if (a &¦& b) { x( }", None),
    (SPLIT, TSX, "while (a &¦& b) {}", None),
    // joins from the keyword or the condition of either if
    (
        JOIN,
        TSX,
        "¦if (a) {\n  if (b) {\n    x();\n\n    y();\n  }\n}\nz();",
        Some("if (a && b) {\n  x();\n\n  y();\n}\nz();"),
    ),
    (
        JOIN,
        TSX,
        "i¦f (a) {\n  if (b) {\n    x();\n\n    y();\n  }\n}\nz();",
        Some("if (a && b) {\n  x();\n\n  y();\n}\nz();"),
    ),
    (
        JOIN,
        TSX,
        "if (¦a) {\n  if (b) {\n    x();\n\n    y();\n  }\n}\nz();",
        Some("if (a && b) {\n  x();\n\n  y();\n}\nz();"),
    ),
    (
        JOIN,
        TSX,
        "if (a)¦ {\n  if (b) {\n    x();\n\n    y();\n  }\n}\nz();",
        Some("if (a && b) {\n  x();\n\n  y();\n}\nz();"),
    ),
    (
        JOIN,
        TSX,
        "if (a) {\n  ¦if (b) {\n    x();\n\n    y();\n  }\n}\nz();",
        Some("if (a && b) {\n  x();\n\n  y();\n}\nz();"),
    ),
    (
        JOIN,
        TSX,
        "if (a) {\n  i¦f (b) {\n    x();\n\n    y();\n  }\n}\nz();",
        Some("if (a && b) {\n  x();\n\n  y();\n}\nz();"),
    ),
    (
        JOIN,
        TSX,
        "if (a) {\n  if (¦b) {\n    x();\n\n    y();\n  }\n}\nz();",
        Some("if (a && b) {\n  x();\n\n  y();\n}\nz();"),
    ),
    (
        JOIN,
        TSX,
        "if (a) {\n  if (b)¦ {\n    x();\n\n    y();\n  }\n}\nz();",
        Some("if (a && b) {\n  x();\n\n  y();\n}\nz();"),
    ),
    (JOIN, TSX, "if (a) {\n  if (b) {\n    x¦();\n\n    y();\n  }\n}\nz();", None),
    // joins three ifs two at a time
    (
        JOIN,
        TSX,
        "¦if (a) {\n  if (b) {\n    if (c) {\n      x();\n    }\n  }\n}",
        Some("if (a && b) {\n  if (c) {\n    x();\n  }\n}"),
    ),
    (
        JOIN,
        TSX,
        "if (a) {\n  ¦if (b) {\n    if (c) {\n      x();\n    }\n  }\n}",
        Some("if (a) {\n  if (b && c) {\n    x();\n  }\n}"),
    ),
    (
        JOIN,
        TSX,
        "if (a) {\n  if (b) {\n    ¦if (c) {\n      x();\n    }\n  }\n}",
        Some("if (a) {\n  if (b && c) {\n    x();\n  }\n}"),
    ),
    // keeps the parentheses that && needs
    (JOIN, TSX, "¦if (a || b) { if (c || d) { x(); } }", Some("if ((a || b) && (c || d)) { x(); }")),
    (JOIN, TSX, "¦if (a && b) { if (c && d) { x(); } }", Some("if (a && b && c && d) { x(); }")),
    (JOIN, TSX, "¦if (a ?? b) { if (!c) { x(); } }", Some("if ((a ?? b) && !c) { x(); }")),
    (JOIN, TSX, "¦if (x = f()) { if ((y, z)) { x(); } }", Some("if ((x = f()) && (y, z)) { x(); }")),
    (JOIN, TSX, "¦if (a ? b : c) { if (d === 1) { x(); } }", Some("if ((a ? b : c) && d === 1) { x(); }")),
    (JOIN, TSX, "¦if ((a || b)) { if (((c))) { x(); } }", Some("if ((a || b) && c) { x(); }")),
    // joins ifs without braces
    (JOIN, TSX, "¦if (a) if (b) x();", Some("if (a && b) x();")),
    (JOIN, TSX, "¦if (a)\n  if (b)\n    x();\nz();", Some("if (a && b)\n  x();\nz();")),
    // ends an unbraced statement when the next line could continue it
    (JOIN, TSX, "¦if (a) { if (b) x() }\nz()", Some("if (a && b) x()\nz()")),
    (JOIN, TSX, "¦if (a) { if (b) x() }\n(y)", Some("if (a && b) x();\n(y)")),
    (JOIN, TSX, "¦if (a) { if (b) x = {} } z()", Some("if (a && b) x = {}; z()")),
    (JOIN, TSX, "¦if (a) { if (b) for (;;) x() } // z", Some("if (a && b) for (;;) x(); // z")),
    (JOIN, TSX, "do ¦if (a) { if (b) x() } while (c)", Some("do if (a && b) x(); while (c)")),
    // adds no ; after a body that ends with a block
    (
        JOIN,
        TSX,
        "¦if (a) { if (b) for (const x of xs) { f(x); } } // z",
        Some("if (a && b) for (const x of xs) { f(x); } // z"),
    ),
    (
        JOIN,
        TSX,
        "do ¦if (a) { if (b) for (const x of xs) { f(x); } } while (d)",
        Some("do if (a && b) for (const x of xs) { f(x); } while (d)"),
    ),
    (JOIN, TSX, "¦if (a) { if (b) while (c) { x(); } } // z", Some("if (a && b) while (c) { x(); } // z")),
    (
        JOIN,
        TSX,
        "do ¦if (a) { if (b) while (c) { x(); } } while (d)",
        Some("do if (a && b) while (c) { x(); } while (d)"),
    ),
    (JOIN, TSX, "¦if (a) { if (b) switch (c) {} } // z", Some("if (a && b) switch (c) {} // z")),
    (JOIN, TSX, "do ¦if (a) { if (b) switch (c) {} } while (d)", Some("do if (a && b) switch (c) {} while (d)")),
    (JOIN, TSX, "¦if (a) { if (b) try {} finally {} } // z", Some("if (a && b) try {} finally {} // z")),
    (
        JOIN,
        TSX,
        "do ¦if (a) { if (b) try {} finally {} } while (d)",
        Some("do if (a && b) try {} finally {} while (d)"),
    ),
    (JOIN, TSX, "¦if (a) { if (b) if (c) {} else {} } // z", Some("if (a && b) if (c) {} else {} // z")),
    (
        JOIN,
        TSX,
        "do ¦if (a) { if (b) if (c) {} else {} } while (d)",
        Some("do if (a && b) if (c) {} else {} while (d)"),
    ),
    (JOIN, TSX, "¦if (a) { if (b) do {} while (c) } // z", Some("if (a && b) do {} while (c) // z")),
    (JOIN, TSX, "do ¦if (a) { if (b) do {} while (c) } while (d)", Some("do if (a && b) do {} while (c) while (d)")),
    (JOIN, TSX, "¦if (a) { if (b) l: for (;;) {} } // z", Some("if (a && b) l: for (;;) {} // z")),
    (JOIN, TSX, "do ¦if (a) { if (b) l: for (;;) {} } while (d)", Some("do if (a && b) l: for (;;) {} while (d)")),
    // leaves the lines of a template string alone
    (JOIN, TSX, "¦if (a) {\n  if (b) {\n    x(`\n    one\n`);\n  }\n}", Some("if (a && b) {\n  x(`\n    one\n`);\n}")),
    // keeps the comments in the body, and isn't offered when another would get lost
    (JOIN, TSX, "¦if (a) {\n  if (b) { // why\n    x();\n  }\n}", Some("if (a && b) { // why\n  x();\n}")),
    (JOIN, TSX, "¦if (a) { // one\n  if (b) {}\n}", None),
    (JOIN, TSX, "¦if (a) {\n  if (b) {} // two\n}", None),
    (JOIN, TSX, "¦if (a) {\n  if (b /* 3 */) {}\n}", None),
    (JOIN, TSX, "¦if (a) // 4\n  if (b) {}", None),
    // is not offered with an else, another statement, broken code or in a read-only file
    (JOIN, TSX, "¦if (a) { if (b) {} } else {}", None),
    (JOIN, TSX, "¦if (a) { if (b) {} else {} }", None),
    (JOIN, TSX, "¦if (a) if (b) {} else {}", None),
    (JOIN, TSX, "¦if (a) { if (b) {} x(); }", None),
    (JOIN, TSX, "¦if (a) { let c; if (c) {} }", None),
    (JOIN, TSX, "¦if (a) { while (b) {} }", None),
    (JOIN, TSX, "¦if (a) {}", None),
    (JOIN, TSX, "¦if (a) { if (b) { x( } }", None),
    (JOIN, TSX, "¦if (new A) { if (b) {} }", Some("if (new A && b) {}")),
    (JOIN, TSX, "if (p) { if (¦b) {} } else {}", None),
];

const FLIP_COMPARISON: &[Row] = &[
    // flips the innermost comparison at the caret in %s
    (FLIP, TSX, "x = ¦a < b;", Some("x = b > a;")),
    (FLIP, TSX, "x = a < b¦;", Some("x = b > a;")),
    (FLIP, TSX, "x = f(a, b¦) < c;", Some("x = c > f(a, b);")),
    (FLIP, TSX, "x = f(a ¦< b) == c;", Some("x = f(b > a) == c;")),
    (FLIP, TSX, "x = a && b ¦< c;", Some("x = a && c > b;")),
    // isn't offered from the body of a function or a JSX child in an operand
    (FLIP, TSX, "x = a.filter((b) => b¦.c).length > 0;", None),
    (FLIP, TSX, "x = f(function () { re¦turn 1; }) > 0;", None),
    (FLIP, TSX, "x = <a>{b¦}</a> == c;", None),
    // keeps line breaks and comments between the operands in place
    (FLIP, TSX, "x = a /* 1 */ ¦< // 2\n  b;", Some("x = b /* 1 */ > // 2\n  a;")),
    // keeps the grouping of chained comparisons
    (FLIP, TSX, "x = a == b ¦== c;", Some("x = c == (a == b);")),
    (FLIP, TSX, "x = a < b ¦<= c;", Some("x = c >= (a < b);")),
    (FLIP, TSX, "x = a < b ¦== c;", Some("x = c == a < b;")),
    (FLIP, TSX, "x = a ¦< b == c;", Some("x = b > a == c;")),
    (FLIP, TSX, "x = a in b ¦< c;", None),
    (FLIP, TSX, "x = a in b ¦== c;", Some("x = c == a in b;")),
    (FLIP, TSX, "x = a as T ¦> b;", Some("x = b < (a as T);")),
    (FLIP, TSX, "x = a as T ¦=== b;", Some("x = b === (a as T);")),
    // keeps words and operators apart
    (FLIP, TSX, "function f() { return(a)¦===b }", Some("function f() { return b===(a) }")),
    (FLIP, TSX, "x = a¦<(b)in c;", Some("x = (b)>a in c;")),
    (FLIP, TSX, "x = a¦==b!;", None),
    (FLIP, TSX, "x = a ¦== b!;", None),
    // puts an object or a function in front in parentheses
    (FLIP, TSX, "f = () => a ¦== {};", Some("f = () => ({}) == a;")),
    (FLIP, TSX, "a ¦== function () {};", Some("(function () {}) == a;")),
    (FLIP, TSX, "x = a ¦== letter;", Some("x = letter == a;")),
    // isn't offered where the flipped line would continue the one above
    (FLIP, TSX, "f()\na ¦=== (b) && g()", None),
    (FLIP, TSX, "f()\na ¦=== [b] && g()", None),
    (FLIP, TSX, "f()\na ¦=== <b/> && g()", None),
    (FLIP, TSX, "f() // g();\na ¦=== (b) && g()", None),
    (FLIP, TSX, "f(); // !\na ¦=== (b) && g()", Some("f(); // !\n(b) === a && g()")),
    (FLIP, TSX, "f();\na ¦=== (b) && g()", Some("f();\n(b) === a && g()")),
    (FLIP, TSX, "f()\na ¦=== b && g()", Some("f()\nb === a && g()")),
    (FLIP, TSX, "f()\n!a ¦=== b && g()", Some("f()\nb === !a && g()")),
    (FLIP, TSX, "f()\nx = a ¦=== (b)", Some("f()\nx = (b) === a")),
    // isn't offered where the result would be read as type arguments
    (FLIP, TSX, "f(x ¦> a, y > (b));", None),
    (FLIP, TSX, "f(x ¦> a, y > b);", Some("f(a < x, y > b);")),
    (FLIP, TSX, "f((x) => x ¦> a, y > (b));", None),
    (FLIP, TSX, "f(a < x ¦== z, y > (b));", None),
    (FLIP, TSX, "f(p < q, (a) ¦< b);", None),
    (FLIP, TSX, "f(p < q, a ¦== r > (s));", None),
    (FLIP, TSX, "f(p < q, a == b ¦== r);", Some("f(p < q, r == (a == b));")),
    (FLIP, TSX, "f(p < q, a < b ¦< r);", None),
    (FLIP, TSX, "f(x ¦> a, (y) => y > (b));", None),
    (FLIP, TSX, "f(x ¦> a, y > /* 1 */ (b));", None),
    (FLIP, TSX, "f(x ¦> a, y > // 1\n b);", None),
    (FLIP, TSX, "x = f<T>(a) as T ¦> b;", Some("x = b < (f<T>(a) as T);")),
    (FLIP, TSX, "x = new Map<K, V>(a).size ¦> b;", Some("x = b < new Map<K, V>(a).size;")),
    (FLIP, TSX, "f(g<T>(p), a ¦> b);", Some("f(g<T>(p), b < a);")),
    (FLIP, TSX, "if (x ¦> a) f(y > (b));", Some("if (a < x) f(y > (b));")),
    (FLIP, TSX, "x = f<T>(a) ¦== b;", Some("x = b == f<T>(a);")),
    (FLIP, TSX, "x = b ¦> a && c > (d);", Some("x = a < b && c > (d);")),
    // isn't offered when one side uses a variable the other changes
    (FLIP, TSX, "x = (n = f()) ¦> n / 2;", None),
    (FLIP, TSX, "x = i++ ¦< i;", None),
    (FLIP, TSX, "x = i ¦< --i;", None),
    (FLIP, TSX, "x = this.i++ ¦< this.i;", None),
    (FLIP, TSX, "x = i++ ¦< f({ i });", None),
    (FLIP, TSX, "x = ([n] = f()) ¦== n;", None),
    (FLIP, TSX, "x = ({ n } = f()) ¦== n;", None),
    (FLIP, TSX, "x = delete o.a ¦=== (\"a\" in o);", None),
    (FLIP, TSX, "while ((m = f()) ¦!== null) {}", Some("while (null !== (m = f())) {}")),
    (FLIP, TSX, "x = i++ ¦< n;", Some("x = n > i++;")),
    // isn't offered where the parser groups the code differently than the language
    (FLIP, TSX, "x = new A ¦> b;", Some("x = b < new A;")),
    (FLIP, TSX, "x = new A ¦> b && c;", Some("x = b < new A && c;")),
    (FLIP, TS, "x = <T>a ¦> b;", Some("x = b < <T>a;")),
    (FLIP, TS, "x = <T>a ¦> b ? c : d;", Some("x = b < <T>a ? c : d;")),
    (FLIP, TS, "x = b ¦> <T>a ? c : d;", Some("x = <T>a < b ? c : d;")),
    (FLIP, TSX, "function* f() { yield a ¦> b; }", Some("function* f() { yield b < a; }")),
    (FLIP, TSX, "x = new A() ¦> b;", Some("x = b < new A();")),
    // isn't offered on other operators, types, broken code, a selection or in a read-only file
    (FLIP, TSX, "x = a ¦in b;", None),
    (FLIP, TSX, "x = a ¦+ b;", None),
    (FLIP, TSX, "x = a < b && c¦;", None),
    (FLIP, TSX, "let x: Array¦<T>;", None),
    (FLIP, TSX, "x = a ¦< ;", None),
];

const SWITCH_IF: &[Row] = &[
    // turns the cases into tests and the default into an else
    (
        SWITCH,
        TSX,
        "  ¦switch (a.kind) {\n    case 1:\n    case 'x':\n      one();\n\n      two({\n        b,\n      });\n      break;\n    case C.D: {\n      return 3;\n    }\n    default:\n      four();\n  }",
        Some(
            "  ¦if (a.kind === 1 || a.kind === 'x') {\n    one();\n\n    two({\n      b,\n    });\n  } else if (a.kind === C.D) {\n    return 3;\n  } else {\n    four();\n  }",
        ),
    ),
    // is offered with the caret on %s
    (SWITCH, TSX, "swi¦tch (a) { case 1: b(); }", Some("¦if (a === 1) {\n  b();\n}")),
    (SWITCH, TSX, "switch (a¦) { case 1: b(); }", Some("¦if (a === 1) {\n  b();\n}")),
    // rewrites %s
    (
        SWITCH,
        TSX,
        "¦switch (a) { case 1: { const b = 1; c(b); break; } case 2: { const b = 2; c(b); } }",
        Some("¦if (a === 1) {\n  const b = 1; c(b);\n} else if (a === 2) {\n  const b = 2; c(b);\n}"),
    ),
    (
        SWITCH,
        TSX,
        "¦switch (a) { default: c(); break; case 1: b(); }",
        Some("¦if (a === 1) {\n  b();\n} else {\n  c();\n}"),
    ),
    (
        SWITCH,
        TSX,
        "¦switch (a) { case 1: b(); break; case 2: default: c(); }",
        Some("¦if (a === 1) {\n  b();\n} else {\n  c();\n}"),
    ),
    (SWITCH, TSX, "¦switch (a) { case 1: b(); break; default: break; }", Some("¦if (a === 1) {\n  b();\n}")),
    (
        SWITCH,
        TSX,
        "¦switch (a) { case 1: { b(); break; } case 2: { c(); } break; }",
        Some("¦if (a === 1) {\n  b();\n} else if (a === 2) {\n  c();\n}"),
    ),
    (
        SWITCH,
        TSX,
        "¦switch (a) { case 1: if (b) return 1; else throw c; case 2: }",
        Some("¦if (a === 1) {\n  if (b) return 1; else throw c;\n} else if (a === 2) {\n}"),
    ),
    (
        SWITCH,
        TSX,
        "¦switch (a) { case 1: for (;;) { break; } break; case 2: c() }",
        Some("¦if (a === 1) {\n  for (;;) { break; }\n} else if (a === 2) {\n  c()\n}"),
    ),
    // compares %s with %s
    (SWITCH, TSX, "¦switch (a ?? b) { case 1: d(); }", Some("¦if ((a ?? b) === 1) {\n  d();\n}")),
    (SWITCH, TSX, "¦switch (a as T) { case b ? 1 : 2: d(); }", Some("¦if ((a as T) === (b ? 1 : 2)) {\n  d();\n}")),
    (SWITCH, TSX, "¦switch (a & 1) { case b === c: d(); }", Some("¦if ((a & 1) === (b === c)) {\n  d();\n}")),
    (SWITCH, TSX, "¦switch (typeof a) { case -1: d(); }", Some("¦if (typeof a === -1) {\n  d();\n}")),
    (SWITCH, TSX, "¦switch (a % 2) { case b + 1: d(); }", Some("¦if (a % 2 === b + 1) {\n  d();\n}")),
    (SWITCH, TSX, "¦switch (true) { case a > b: d(); }", Some("¦if (a > b) {\n  d();\n}")),
    (SWITCH, TSX, "¦switch (true) { case !a && b in c: d(); }", Some("¦if (!a && b in c) {\n  d();\n}")),
    (SWITCH, TSX, "¦switch (true) { case a: d(); }", Some("¦if (true === a) {\n  d();\n}")),
    (SWITCH, TSX, "¦switch (true) { case a && b > 1: d(); }", Some("¦if (true === (a && b > 1)) {\n  d();\n}")),
    (SWITCH, TSX, "¦switch (next()) { case 1: d(); }", Some("¦if (next() === 1) {\n  d();\n}")),
    // keeps the comments, those above a label with its code
    (
        SWITCH,
        TSX,
        "¦switch (a) {\n  // First\n  case 1: // one\n    b(); // b\n    break; // done\n\n  // Second\n  case 2:\n    // two\n    c();\n}",
        Some(
            "¦if (a === 1) {\n  // First\n  // one\n  b(); // b\n  // done\n} else if (a === 2) {\n  // Second\n  // two\n  c();\n}",
        ),
    ),
    // leaves the lines of a template string alone
    (
        SWITCH,
        TSX,
        "¦switch (a) {\n    case 1:\n        b(`\n        c`);\n}",
        Some("¦if (a === 1) {\n  b(`\n        c`);\n}"),
    ),
    // isn't offered for %s
    (SWITCH, TSX, "¦switch (a) { case 1: b(); case 2: c(); }", None),
    (SWITCH, TSX, "¦switch (a) { case 1: if (b) break; c(); }", None),
    (SWITCH, TSX, "¦switch (f()) { case 1: b(); break; case 2: c(); }", None),
    (SWITCH, TSX, "¦switch (a) { case a++: b(); break; case 2: c(); }", None),
    (SWITCH, TSX, "¦switch (a) { case 1: b(); break; case f(): default: c(); }", None),
    (SWITCH, TSX, "¦switch (a) { case b: default: c(); break; case 1: d(); }", None),
    (SWITCH, TSX, "¦switch (a) { case 1: let b = 1; break; case 2: b = 2; }", None),
    (SWITCH, TSX, "¦switch (a) { case 1: f(); break; case 2: function f() {} }", None),
    (SWITCH, TSX, "¦switch (a) { case 1: const b = 1; break; case 2: c({ b }); }", None),
    (SWITCH, TSX, "¦switch (a) { case 1: c: function f() {} break; case 2: f(); }", None),
    (SWITCH, TSX, "¦switch (a) { case 1: return <B />; default: function B() {} }", None),
    (SWITCH, TSX, "¦switch (a) { case b: const b = 1; }", None),
    (SWITCH, TSX, "¦switch (a) { default: b(); }", None),
    (SWITCH, TSX, "¦switch (a) {}", None),
    (SWITCH, TSX, "¦switch (a /* b */) { case 1: c(); }", None),
    (SWITCH, TSX, "¦switch (a) { case 1 /* b */: c(); }", None),
    (SWITCH, TSX, "b: ¦switch (a) { case 1: for (;;) break b; }", None),
    (SWITCH, TSX, "if (b) ¦switch (a) { case 1: c(); } else d();", None),
    (SWITCH, TSX, "¦switch (a) { case 1: b(; }", None),
    (SWITCH, TSX, "switch (a) { case 1: ¦b(); }", None),
    (SWITCH, TSX, "¦switch¦ (a) { case 1: b(); }", None),
    // works in a Svelte script
    (
        SWITCH,
        SVELTE,
        "<script>\n¦switch (a) { case 1: b(); }\n</script>",
        Some("<script>\n¦if (a === 1) {\n  b();\n}\n</script>"),
    ),
    // turns the tests into cases and the else into the default
    (
        SWITCH,
        TSX,
        "  ¦if (a.kind === 1 || ('x' === a.kind)) {\n    one();\n\n    // two\n    two();\n  } else if (a.kind === C.D) {\n    return 3;\n  } else {\n    four();\n  }",
        Some(
            "  ¦switch (a.kind) {\n    case 1:\n    case 'x':\n      one();\n\n      // two\n      two();\n      break;\n    case C.D:\n      return 3;\n    default:\n      four();\n      break;\n  }",
        ),
    ),
    // rewrites %s
    (
        SWITCH,
        TSX,
        "¦if (a === 1) b(); else if (a === 2) c()",
        Some("¦switch (a) {\n  case 1:\n    b();\n    break;\n  case 2:\n    c()\n    break\n}"),
    ),
    (SWITCH, TSX, "¦if (a === 1 || a === 2) {} else {}", Some("¦switch (a) {\n  case 1:\n  case 2:\n    break;\n}")),
    (
        SWITCH,
        TSX,
        "¦if (1 === a || b === a) c();",
        Some("¦switch (a) {\n  case 1:\n  case b:\n    c();\n    break;\n}"),
    ),
    (
        SWITCH,
        TSX,
        "¦if (a === 1 || a === 2) { const b = 1; c(b); }",
        Some("¦switch (a) {\n  case 1:\n  case 2: {\n    const b = 1; c(b);\n    break;\n  }\n}"),
    ),
    (
        SWITCH,
        TSX,
        "¦if (typeof a === 'x' || typeof a === 'y') for (;;) break;",
        Some("¦switch (typeof a) {\n  case 'x':\n  case 'y':\n    for (;;) break;\n    break;\n}"),
    ),
    // isn't offered for %s
    (SWITCH, TSX, "¦if (a === 1) b(); else c();", None),
    (SWITCH, TSX, "¦if (a == 1) b(); else if (a == 2) c();", None),
    (SWITCH, TSX, "¦if (a === 1) b(); else if (a === 2 && d) c();", None),
    (SWITCH, TSX, "¦if (a === 1) b(); else if (c === 2) d();", None),
    (SWITCH, TSX, "¦if (f() === 1) b(); else if (f() === 2) c();", None),
    (SWITCH, TSX, "¦if (a === f()) b(); else if (a === 2) c();", None),
    (SWITCH, TSX, "for (;;) { ¦if (a === 1) break; else if (a === 2) c(); }", None),
    (SWITCH, TSX, "¦if (a === 1) // b\n  c();\nelse if (a === 2) d();", None),
    (SWITCH, TSX, "¦if (a === 1) b(); else if (a === 2) c(); else /* d */ if (a === 3) e();", None),
    (SWITCH, TSX, "¦if (a === 1) { b(); } // c\nelse if (a === 2) d();", None),
    (SWITCH, TSX, "if (a === 1) b(); else ¦if (a === 2) c(); else if (a === 3) d();", None),
    (SWITCH, TSX, "¦if (a === 1) b(; else if (a === 2) c();", None),
];
