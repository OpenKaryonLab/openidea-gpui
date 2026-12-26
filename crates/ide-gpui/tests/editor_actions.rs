//! Editor actions without a default shortcut, run as the menus and Find Action run them.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Action, Entity, TestAppContext};
use ide_gpui::actions::*;
use ide_gpui::editor::DocView;
use ide_gpui::workspace as ws;

fn open(rig: &mut Rig, name: &str) -> Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let (area, name) = (rig.ws.clone(), name.to_owned());
    rig.until("the tab", |cx| {
        area.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(&name)))
    });
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn select(rig: &mut Rig, view: &Entity<DocView>, range: std::ops::Range<usize>) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(range, cx)));
}

fn run(rig: &mut Rig, action: impl Action) {
    rig.cx.update(|window, cx| window.dispatch_action(action.boxed_clone(), cx));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_caret_goes_to_the_ends_of_the_text_with_and_without_the_selection(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree\n")]);
    let view = open(&mut rig, "a.txt");
    let selected = |rig: &Rig| view.read_with(&rig.cx, |v, cx| v.state.read(cx).selected_range());
    select(&mut rig, &view, 4..7);
    run(&mut rig, TextEndWithSelection);
    assert_eq!(selected(&rig), 4..14);
    run(&mut rig, TextStartWithSelection);
    assert_eq!(selected(&rig), 0..4);
    run(&mut rig, TextEnd);
    assert_eq!(selected(&rig), 14..14);
    run(&mut rig, TextStart);
    assert_eq!(selected(&rig), 0..0);
}

#[gpui_kit::test]
fn special_characters_are_encoded_in_html_only(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.html", b"<p>a & b</p>\n"), ("a.txt", b"a & b\n")]);
    for (name, range, want) in [("a.html", 0..12, "<p>a &amp; b</p>\n"), ("a.txt", 0..5, "a & b\n")] {
        let view = open(&mut rig, name);
        select(&mut rig, &view, range);
        run(&mut rig, EscapeEntities);
        assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), want);
    }
}

#[gpui_kit::test]
fn the_path_is_copied_with_the_line_of_the_caret(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("src/a.yml", b"a:\n  b: 1\n")]);
    let name = format!("src{}a.yml", std::path::MAIN_SEPARATOR);
    let view = open(&mut rig, &name);
    select(&mut rig, &view, 5..5);
    let clip = |rig: &mut Rig| rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())).unwrap();
    run(&mut rig, CopyPathWithLineNumber);
    assert_eq!(clip(&mut rig), format!("{name}:2"));
    run(&mut rig, CopyAbsolutePathWithLineNumber);
    let file = view.read_with(&rig.cx, |v, _| v.path.clone());
    assert!(file.is_absolute());
    assert_eq!(clip(&mut rig), format!("{}:2", file.display()));
}

#[gpui_kit::test]
fn a_tab_is_selected_by_its_position(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a\n"), ("b.txt", b"b\n"), ("c.txt", b"c\n")]);
    for name in ["a.txt", "b.txt", "c.txt"] {
        open(&mut rig, name);
    }
    let shown = |rig: &Rig| rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).name());
    run(&mut rig, ws::GoToTab1);
    assert_eq!(shown(&rig), "a.txt");
    run(&mut rig, ws::GoToTab9);
    assert_eq!(shown(&rig), "a.txt", "no ninth tab: nothing happens");
    run(&mut rig, ws::GoToLastTab);
    assert_eq!(shown(&rig), "c.txt");
    run(&mut rig, ws::GoToTab2);
    assert_eq!(shown(&rig), "b.txt");
}

#[gpui_kit::test]
fn the_highlighting_level_takes_problems_then_colours_out_of_the_editor(cx: &mut TestAppContext) {
    use ide_gpui::editor::Highlighting;
    let (mut rig, _) = common::rig_fake(cx, &[("a.fk", b"let z = UnresolvedOther;\n")]);
    let view = open(&mut rig, "a.fk");
    let v = view.clone();
    let problems =
        |v: &Entity<DocView>, cx: &gpui_kit::VisualTestContext| v.read_with(cx, |v, cx| v.diagnostics_shown(cx));
    rig.until("the problem", |cx| problems(&v, cx) > 0);
    let pick = |rig: &mut Rig, name: &str| {
        run(rig, ide_gpui::inspect::ConfigureCurrentFile);
        rig.cx.simulate_input(name);
        rig.cx.run_until_parked();
        rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
        rig.cx.simulate_keystrokes("enter");
        rig.cx.run_until_parked();
    };
    pick(&mut rig, "Syntax");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.highlighting()), Highlighting::Syntax);
    assert_eq!(problems(&view, &rig.cx), 0);
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("highlighting-level").is_some(), "the widget names the level");
    pick(&mut rig, "None");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.state.read(cx).language_name().to_string()), "text");
    pick(&mut rig, "All");
    assert!(problems(&view, &rig.cx) > 0);
}

/// Opens `name`, types `keys` at the end of its text and returns the text with `|` at the caret.
fn typed(rig: &mut Rig, name: &str, range: std::ops::Range<usize>, keys: &str) -> String {
    let view = open(rig, name);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    select(rig, &view, range);
    rig.cx.run_until_parked();
    for key in keys.chars() {
        match key {
            '\n' => rig.cx.simulate_keystrokes("enter"),
            _ => rig.cx.simulate_input(&key.to_string()),
        }
        rig.cx.run_until_parked();
    }
    view.read_with(&rig.cx, |v, cx| {
        let mut text = v.text(cx);
        text.insert(v.state.read(cx).selected_range().end, '|');
        text
    })
}

#[gpui_kit::test]
fn a_go_template_block_gets_its_end_while_typing(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.tmpl", b"\t"), ("b.tmpl", b""), ("c.txt", b"")]);
    assert_eq!(typed(&mut rig, "a.tmpl", 1..1, "{{ range .A }}\nx"), "\t{{ range .A }}\n\tx|\n\t{{ end }}");
    // The end typed by hand takes the place of the added one.
    assert_eq!(typed(&mut rig, "b.tmpl", 0..0, "{{ if .A }}x{{ end }}"), "{{ if .A }}x{{ end }}|");
    assert_eq!(typed(&mut rig, "c.txt", 0..0, "{{ if .A }}"), "{{ if .A }}|");
}

#[gpui_kit::test]
fn a_quote_typed_over_a_quote_changes_the_string(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.ts", b"let a = 'it';\n")]);
    assert_eq!(typed(&mut rig, "a.ts", 8..9, "\""), "let a = \"|it\";\n");
}

/// Show Context Actions with the caret at `at`, then the first of the list; the text afterwards.
fn first_action(rig: &mut Rig, view: &Entity<DocView>, at: usize) -> String {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    select(rig, view, at..at);
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("alt-enter");
    rig.until("the actions", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    let before = view.read_with(&rig.cx, |v, cx| v.text(cx));
    rig.cx.simulate_keystrokes("enter");
    rig.until_clocked("the edit", |cx| view.read_with(cx, |v, cx| v.text(cx)) != before);
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

#[gpui_kit::test]
fn context_actions_edit_css_editorconfig_and_json(cx: &mut TestAppContext) {
    let css = b"a {\n  color: red;\n  top: 0;\n}\n";
    let config = b"[*]\nindent_size = 2\nindent_size = 4\n";
    let files: &[(&str, &[u8])] = &[("a.css", css), (".editorconfig", config), ("a.json", b"{ \"a\": 1 }")];
    let mut rig = rig_with(cx, files);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = open(&mut rig, "a.css");
    assert_eq!(first_action(&mut rig, &view, 22), "a {\n  color: red;\n}\n\na {\n  top: 0;\n}\n");

    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let view = open(&mut rig, ".editorconfig");
    let path = rig.project().join(".editorconfig");
    rig.until_clocked("the problem", |cx| intel.read_with(cx, |i, _| i.diagnostics_for(&path).len() == 1));
    assert_eq!(first_action(&mut rig, &view, 6), "[*]\nindent_size = 4\n");
    rig.until_clocked("the problem to go", |cx| intel.read_with(cx, |i, _| i.diagnostics_for(&path).is_empty()));

    let view = open(&mut rig, "a.json");
    let path = rig.project().join("a.json");
    let problem = ide_core::Diagnostic {
        range: ide_core::Range::new(ide_core::Pos::new(0, 0), ide_core::Pos::new(0, 1)),
        severity: ide_core::Severity::Warning,
        message: "Missing property \"name\".".into(),
        source: None,
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    rig.cx.update(|_, cx| intel.update(cx, |i, cx| i.publish(path, "test", vec![problem], cx)));
    // No server completes the name here: it is added alone.
    assert_eq!(first_action(&mut rig, &view, 0), "{ \"a\": 1, \"name\": null }");
}

#[gpui_kit::test]
fn lines_pasted_into_a_yaml_list_become_items(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.yaml", b"k:\n  - x\n  - "), ("a.txt", b"k:\n  - x\n  - ")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    for (name, want) in [("a.yaml", "k:\n  - x\n  - one\n  - two"), ("a.txt", "k:\n  - x\n  - one\n  two")] {
        let view = open(&mut rig, name);
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
        select(&mut rig, &view, 13..13);
        rig.cx.update(|_, cx| cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("one\ntwo".into())));
        rig.cx.run_until_parked();
        run(&mut rig, gpui_kit::component::input::Paste);
        assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), want);
    }
}
