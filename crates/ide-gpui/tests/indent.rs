//! Indentation as the web does it: the file's own indent first, auto indent on Enter in every language.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;

fn open(rig: &mut Rig, name: &str, tabs: usize) -> Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == tabs));
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
}

fn press(rig: &mut Rig, keys: &str) {
    rig.cx.simulate_keystrokes(keys);
    rig.cx.run_until_parked();
}

fn caret_at_end(rig: &mut Rig, view: &Entity<DocView>) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let len = view.read_with(&rig.cx, |v, cx| v.text(cx).len());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(len..len, cx)));
}

#[gpui_kit::test]
fn enter_indents_after_an_opening_in_every_language(cx: &mut TestAppContext) {
    let cases: [(&str, &str, &str); 8] = [
        ("a.rs", "fn main() {", "fn main() {\n    "),
        ("A.java", "class A {", "class A {\n    "),
        ("a.ts", "function f() {", "function f() {\n  "),
        ("a.py", "def f():", "def f():\n    "),
        ("a.go", "func f() {", "func f() {\n\t"),
        ("a.json", "{", "{\n  "),
        ("a.yaml", "a:", "a:\n  "),
        ("b.rs", "    let x = 1;", "    let x = 1;\n    "),
    ];
    let list: Vec<_> = cases.iter().map(|(n, t, _)| (*n, t.as_bytes())).collect();
    let mut rig = rig_with(cx, &list);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let mut bad = Vec::new();
    for (i, (name, _, want)) in cases.iter().enumerate() {
        let view = open(&mut rig, name, i + 1);
        caret_at_end(&mut rig, &view);
        press(&mut rig, "enter");
        let got = view.read_with(&rig.cx, |v, cx| v.text(cx));
        if got != *want {
            bad.push(format!("{name}: {got:?} instead of {want:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[gpui_kit::test]
fn a_file_keeps_its_own_indent_for_tab_and_enter(cx: &mut TestAppContext) {
    let two = "fn a() {\n  let x = 1;\n  if x {\n    y();\n  }\n}\n";
    let tabs = "fn a() {\n\tlet x = 1;\n\tif x {\n\t\ty();\n\t}\n}\n";
    let mut rig = rig_with(cx, &[("two.rs", two.as_bytes()), ("tabs.rs", tabs.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = open(&mut rig, "two.rs", 1);
    assert_eq!(view.read_with(&rig.cx, |v, _| v.indent.unit()), "  ");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(0..0, cx)));
    press(&mut rig, "tab");
    assert!(view.read_with(&rig.cx, |v, cx| v.text(cx)).starts_with("  fn a()"));
    let view = open(&mut rig, "tabs.rs", 2);
    assert_eq!(view.read_with(&rig.cx, |v, _| v.indent.unit()), "\t");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(0..0, cx)));
    press(&mut rig, "tab");
    assert!(view.read_with(&rig.cx, |v, cx| v.text(cx)).starts_with("\tfn a()"));
}

#[gpui_kit::test]
fn the_indent_of_a_new_tsx_and_go_file_comes_from_the_language_definitions(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.tsx", b"const a = {"), ("b.go", b"func f() {")]);
    for (name, tabs, indent) in [("a.tsx", 1, "  "), ("b.go", 2, "\t")] {
        let view = open(&mut rig, name, tabs);
        caret_at_end(&mut rig, &view);
        press(&mut rig, "enter");
        let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
        assert!(text.ends_with(&format!("{{\n{indent}")), "{name}: {text:?}");
    }
}

fn caret_at(rig: &mut Rig, view: &Entity<DocView>, at: usize) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(at..at, cx)));
}

#[gpui_kit::test]
fn home_goes_to_the_first_non_blank_then_to_column_zero(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn a() {\n    let x = 1;\n}\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = open(&mut rig, "a.rs", 1);
    caret_at(&mut rig, &view, 20);
    let mut seen = Vec::new();
    for _ in 0..2 {
        press(&mut rig, "home");
        seen.push(view.read_with(&rig.cx, |v, cx| v.state.read(cx).cursor()));
    }
    assert_eq!(seen, [13, 9]);
}

#[gpui_kit::test]
fn home_from_the_end_of_an_indented_line_goes_to_the_first_non_blank_first(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn a() {\n    let x = 1;\n}\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = open(&mut rig, "a.rs", 1);
    caret_at(&mut rig, &view, 15);
    press(&mut rig, "end");
    let mut seen = Vec::new();
    for _ in 0..3 {
        press(&mut rig, "home");
        seen.push(view.read_with(&rig.cx, |v, cx| v.state.read(cx).cursor()));
    }
    assert_eq!(seen, [13, 9, 13]);
}

#[gpui_kit::test]
fn home_in_a_java_file_from_the_end_of_a_deeply_indented_line(cx: &mut TestAppContext) {
    let text = "class A {\n    void f() {\n        int x = 1;\n    }\n}\n";
    let mut rig = rig_with(cx, &[("A.java", text.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = open(&mut rig, "A.java", 1);
    let end = text.find("1;").unwrap() + 2;
    let start = text.find("        int").unwrap();
    caret_at(&mut rig, &view, end);
    let mut seen = Vec::new();
    for _ in 0..3 {
        press(&mut rig, "home");
        seen.push(view.read_with(&rig.cx, |v, cx| v.state.read(cx).cursor()));
    }
    assert_eq!(seen, [start + 8, start, start + 8]);
}

#[gpui_kit::test]
fn a_closing_brace_typed_on_a_blank_line_dedents(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn a() {\n    if x {\n        y();\n        ")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = open(&mut rig, "a.rs", 1);
    caret_at_end(&mut rig, &view);
    press(&mut rig, "}");
    let got = view.read_with(&rig.cx, |v, cx| v.text(cx));
    assert_eq!(got, "fn a() {\n    if x {\n        y();\n    }");
}

#[gpui_kit::test]
fn backspace_in_the_indent_goes_back_one_level(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn a() {\n        ")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = open(&mut rig, "a.rs", 1);
    caret_at_end(&mut rig, &view);
    press(&mut rig, "backspace");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "fn a() {\n    ");
}

/// Starlark has no editor mode: its definition, as a plugin brings it, says how it is typed.
#[gpui_kit::test]
fn a_definition_s_editing_rules_drive_enter_and_quotes(cx: &mut TestAppContext) {
    use ide_language::plugin_point::parse_definition;
    let definition = r##"
id = "starlark"
name = "Starlark"
extensions = ["bzl"]
line-comment = "#"
[indent]
tab-size = 4
insert-spaces = true
[editing]
indent-after = [":"]
dedent-after = ["return", "pass", "fail"]
pairs = ['"""', "'''"]
string-prefixes = ["r", "b"]
"##;
    let cases = [
        ("def f(ctx):", "enter", "def f(ctx):\n    "),
        ("def f(ctx):  # note", "enter", "def f(ctx):  # note\n    "),
        ("x = 1  # note:", "enter", "x = 1  # note:\n"),
        ("x = \"a:\"", "enter", "x = \"a:\"\n"),
        ("x = [", "enter", "x = [\n    "),
        ("def f():\n    return x", "enter", "def f():\n    return x\n"),
        ("def f():\n    returned = 1", "enter", "def f():\n    returned = 1\n    "),
        ("def f():\n    fail(\"a\",", "enter", "def f():\n    fail(\"a\",\n    "),
        ("x = ", "\" \" \"", "x = \"\"\"\"\"\""),
        ("x = ", "\" a", "x = \"a\""),
        ("x = r", "\"", "x = r\"\""),
        ("x = car", "\"", "x = car\""),
    ];
    let names: Vec<_> = (0..cases.len()).map(|i| format!("a{i}.bzl")).collect();
    let files: Vec<_> = names.iter().zip(&cases).map(|(n, c)| (n.as_str(), c.0.as_bytes())).collect();
    let mut rig = rig_with(cx, &files);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).expect("a plugin host");
    let _added = host.language_store().add("p".into(), parse_definition(definition).unwrap());
    let mut bad = Vec::new();
    for (i, (text, keys, want)) in cases.iter().enumerate() {
        let view = open(&mut rig, &names[i], i + 1);
        caret_at_end(&mut rig, &view);
        press(&mut rig, keys);
        let got = view.read_with(&rig.cx, |v, cx| v.text(cx));
        if got != *want {
            bad.push(format!("{text:?} + {keys}: {got:?} instead of {want:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[gpui_kit::test]
fn svelte_blocks_indent_their_body_and_fold_by_branch(cx: &mut TestAppContext) {
    let folds = b"{#if a}\n  <p>x</p>\n  {x}\n{:else if b}\n  {y}\n  {z}\n{:else}\n  {z}\n{/if}\n<p>end</p>\n";
    let mut rig = rig_with(cx, &[("A.svelte", b"<div>\n  {#if a}"), ("B.svelte", folds)]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = open(&mut rig, "A.svelte", 1);
    caret_at_end(&mut rig, &view);
    press(&mut rig, "enter");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "<div>\n  {#if a}\n    ");
    // The branch and the closing tag go back under the opening one as they are typed.
    press(&mut rig, "x enter { : e l s e");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "<div>\n  {#if a}\n    x\n  {:else}");
    press(&mut rig, "} enter y enter { / i f");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "<div>\n  {#if a}\n    x\n  {:else}\n    y\n  {/if}");

    let view = open(&mut rig, "B.svelte", 2);
    let ends = view.read_with(&rig.cx, |v, cx| {
        v.state.read(cx).fold_candidates().iter().map(|f| (f.start_line, f.end_line)).collect::<Vec<_>>()
    });
    assert_eq!(ends, [(0, 3), (3, 6), (6, 8)]);
}
