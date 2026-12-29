//! Language services reached through real keys against a real host (no language server needed).

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_core::{Diagnostic, IdeEvent, Pos, Range, Severity};
use ide_gpui::backend::BackendEvent;

#[gpui_kit::test]
fn ctrl_j_shows_the_diagnostic_under_the_caret(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"let x = bad;\n")]);
    rig.trust();
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.txt");
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let target = file.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(target, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let item = Diagnostic {
        range: Range::new(Pos::new(0, 8), Pos::new(0, 11)),
        severity: Severity::Error,
        message: "bad name".into(),
        source: None,
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event = IdeEvent::Diagnostics { path: file.into(), source: "test".into(), items: vec![item] };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    rig.cx.run_until_parked();
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(9..9, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_keystrokes("ctrl-j");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.until("the quick documentation", |cx| {
        view.read_with(cx, |v, _| v.quick_doc().is_some_and(|(_, text)| text.contains("bad name")))
    });
}

#[gpui_kit::test]
fn the_pointer_over_a_squiggle_shows_the_diagnostic_once(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"let x = bad;\n")]);
    rig.trust();
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.txt");
    let target = file.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(target, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let item = Diagnostic {
        range: Range::new(Pos::new(0, 8), Pos::new(0, 11)),
        severity: Severity::Error,
        message: "bad name".into(),
        source: None,
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event = IdeEvent::Diagnostics { path: file.into(), source: "test".into(), items: vec![item] };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    rig.cx.run_until_parked();
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    let at = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(9..9)).unwrap().center());
    rig.cx.simulate_event(gpui_kit::MouseMoveEvent {
        position: at,
        pressed_button: None,
        modifiers: gpui_kit::Modifiers::default(),
    });
    for _ in 0..40 {
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    state.read_with(&rig.cx, |s, _| {
        assert!(s.diagnostic_popover().is_some(), "the kit popover shows the message");
        assert!(s.hover_popover().is_none(), "and the hover does not repeat it");
    });
}

#[test]
fn method_declarations_are_functions_and_calls_are_calls_in_each_query() {
    use gpui_kit::component::highlighter::SyntaxHighlighter;
    use gpui_kit::component::input::Rope;
    let name_at = |lang: &str, code: &str, word: &str| {
        let at = code.find(word).unwrap();
        let found = SyntaxHighlighter::new(lang).capture_names(&Rope::from_str(code));
        found.iter().rev().find(|(r, _)| r.start <= at && at < r.end).map(|(_, n)| n.to_string()).unwrap_or_default()
    };
    for (lang, code) in [
        ("go", "package p\nfunc (t T) decl() {}\nfunc g() { t.callee(); plain() }\n"),
        ("javascript", "class A { decl() {} }\nfunction g() { t.callee(); plain() }\n"),
        ("typescript", "class A { decl() {} }\nfunction g() { t.callee(); plain() }\n"),
    ] {
        assert_eq!(name_at(lang, code, "decl"), "function", "{lang} declaration");
        assert_eq!(name_at(lang, code, "callee"), "function.call", "{lang} method call");
        assert_eq!(name_at(lang, code, "plain"), "function.call", "{lang} call");
    }
}

#[test]
fn declarations_are_functions_and_calls_are_calls_in_every_registered_query() {
    use gpui_kit::component::highlighter::LanguageRegistry;
    let query = |name: &str| LanguageRegistry::singleton().language(name).expect(name).highlights.to_string();
    for (name, declaration, call) in [
        ("java", "(method_declaration\n  name: (identifier) @function)", "name: (identifier) @function.call)"),
        ("python", "(function_definition\n  name: (identifier) @function)", "function: (identifier) @function.call)"),
        ("php", "(method_declaration\n  name: (name) @function)", "] @function.call)"),
        (
            "ruby",
            "(method name: [(identifier) (constant)] @function)",
            "method: [(identifier) (constant)] @function.method)",
        ),
        ("scala", "name: (identifier) @function)", "function: (identifier) @function.call)"),
    ] {
        let text = query(name);
        assert!(text.contains(declaration), "{name}: the declaration is a function");
        assert!(text.contains(call), "{name}: the call is not");
    }
    assert!(!query("java").contains("name: (identifier) @function.method)"));
}

#[test]
fn every_changed_query_compiles_and_colours_a_declaration_and_a_call() {
    use gpui_kit::component::highlighter::SyntaxHighlighter;
    use gpui_kit::component::input::Rope;
    let name_at = |lang: &str, code: &str, word: &str| {
        let at = code.find(word).unwrap();
        let found = SyntaxHighlighter::try_new(lang)
            .unwrap_or_else(|e| panic!("{lang}: {e:#}"))
            .capture_names(&Rope::from_str(code));
        found
            .iter()
            .filter(|(r, _)| r.start <= at && at < r.end)
            .map(|(_, n)| n.to_string())
            .find(|n| n.starts_with("function"))
            .unwrap_or_default()
    };
    let js = "class A { decl() {} }\nfunction g() { t.callee(); plain() }\n";
    for (lang, code) in [
        ("go", "package p\nfunc (t T) decl() {}\nfunc g() { t.callee(); plain() }\n"),
        ("javascript", js),
        ("typescript", js),
        ("tsx", js),
        ("lua", "function decl() end\nlocal function g() callee(); t.plain() end\n"),
        ("kotlin", "class A { fun decl() {} }\nfun g() { t.callee(); plain() }\n"),
        ("java", "class A { void decl() {} void g() { t.callee(); plain(); } }\n"),
        ("python", "def decl():\n    pass\ndef g():\n    t.callee()\n    plain()\n"),
        ("php", "<?php class A { function decl() {} function g() { $t->callee(); plain(); } }\n"),
        ("ruby", "class A\n  def decl\n  end\n  def g\n    t.callee\n    plain()\n  end\nend\n"),
        ("scala", "class A { def decl() = 1\n def g() = { t.callee(); plain() } }\n"),
        ("rust", "fn decl() {}\nfn g() { t.callee(); plain(); }\n"),
    ] {
        assert!(
            gpui_kit::component::highlighter::LanguageRegistry::singleton().language(lang).is_some(),
            "{lang} is registered"
        );
        let decl = name_at(lang, code, "decl");
        assert!(decl.starts_with("function") && !decl.contains("call"), "{lang} declaration: {decl:?}");
        let call = name_at(lang, code, "plain");
        assert!(call.starts_with("function"), "{lang} call: {call:?}");
        let method = name_at(lang, code, "callee");
        assert!(method.starts_with("function"), "{lang} method call: {method:?}");
    }
}
