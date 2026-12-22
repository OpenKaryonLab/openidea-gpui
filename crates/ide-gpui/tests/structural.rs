//! Exercise the real syntax engine, project settings and multi-document undo through GPUI.
mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_core::Severity;
use ide_gpui::inspect::{Node, Scope};
use ide_gpui::structural::{self, Panel};
use std::time::{Duration, Instant};

fn wait(rig: &mut Rig, what: &str, done: impl Fn(&Rig) -> bool) {
    let end = Instant::now() + Duration::from_secs(45);
    while !done(rig) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn current(rig: &Rig) -> Entity<Panel> {
    rig.ws.read_with(&rig.cx, |w, cx| w.inspection().read(cx).analysis.clone().expect("analysis open"))
}

fn settle(rig: &mut Rig, panel: &Entity<Panel>) {
    wait(rig, "analysis", |r| panel.read_with(&r.cx, |p, _| !p.running()));
}

fn run(rig: &mut Rig, panel: &Entity<Panel>) {
    panel.update(&mut rig.cx, |p, cx| p.run(cx));
    settle(rig, panel);
    panel.read_with(&rig.cx, |p, _| assert_eq!(p.error, None));
}

fn open(rig: &mut Rig, panel: &Entity<Panel>, i: usize, text: &str) {
    let path = panel.read_with(&rig.cx, |p, _| p.hits()[i].path.clone());
    panel.update_in(&mut rig.cx, |p, win, cx| p.open(i, win, cx));
    wait(rig, "exact selection", |r| {
        r.ws.read_with(&r.cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                let s = v.state.read(cx);
                v.path == path && s.text().slice(s.selected_range()) == text
            })
        })
    });
}

fn replace(rig: &mut Rig) -> Entity<Panel> {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.dispatch_action(structural::ReplaceStructurally);
    rig.cx.run_until_parked();
    let panel = current(rig);
    panel.update_in(&mut rig.cx, |p, window, cx| {
        p.pattern.update(cx, |s, cx| s.set_value("$e$.unwrap()", window, cx));
        p.replacement.update(cx, |s, cx| s.set_value("$e$.expect(\"value\")", window, cx));
    });
    rig.cx.run_until_parked();
    panel
}

const A: &str = "fn a(){ x . unwrap(); y.unwrap(); }\n// z.unwrap()\n";
const B: &str = "fn b(){ w.unwrap(); }\n";

#[gpui_kit::test]
fn preview_from_plain_text_uses_the_supported_language_shown_in_the_picker(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("note.txt", b"no syntax here"), ("a.rs", A.as_bytes())]);
    let note = rig.project().join("note.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(note.clone(), None, window, cx)));
    wait(&mut rig, "plain text editor", |r| {
        r.ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == note))
    });
    let panel = replace(&mut rig);
    run(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.language.as_str(), "rust");
        assert_eq!(p.hits().len(), 2);
    });
    assert_eq!(std::fs::read_to_string(note).unwrap(), "no syntax here");
}

#[gpui_kit::test]
fn replace_structurally_honours_selection_and_undoes_two_files_at_once(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", A.as_bytes()), ("b.rs", B.as_bytes())]);
    let panel = replace(&mut rig);
    run(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(
            p.hits().iter().map(|h| h.content.as_str()).collect::<Vec<_>>(),
            ["x . unwrap()", "y.unwrap()", "w.unwrap()"]
        );
        assert_eq!(p.hits()[0].replacement.as_deref(), Some("x.expect(\"value\")"));
    });
    open(&mut rig, &panel, 0, "x . unwrap()");
    panel.update(&mut rig.cx, |p, cx| p.toggle(1, cx));
    panel.update_in(&mut rig.cx, |p, w, cx| p.apply(w, cx));
    settle(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| assert_eq!(p.error, None));
    let v = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    wait(&mut rig, "the grouped edit", |r| v.read_with(&r.cx, |v, _| v.refactoring()));
    assert_eq!(v.read_with(&rig.cx, |v, cx| v.text(cx)), A.replace("x . unwrap()", "x.expect(\"value\")"));
    let path = rig.project().join("b.rs");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), B.replace("unwrap()", "expect(\"value\")"));
    rig.cx.simulate_keystrokes(common::UNDO);
    wait(&mut rig, "grouped undo", |r| {
        v.read_with(&r.cx, |v, cx| v.text(cx) == A) && std::fs::read_to_string(&path).is_ok_and(|s| s == B)
    });
}

#[gpui_kit::test]
fn cancel_and_stale_preview_never_write(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", A.as_bytes()), ("b.rs", B.as_bytes())]);
    let panel = replace(&mut rig);
    run(&mut rig, &panel);
    panel.update(&mut rig.cx, |p, cx| p.cancel(cx));
    panel.read_with(&rig.cx, |p, _| assert!(p.hits().is_empty() && !p.running()));
    panel.update_in(&mut rig.cx, |p, w, cx| p.apply(w, cx));
    assert_eq!(std::fs::read_to_string(rig.project().join("a.rs")).unwrap(), A);
    run(&mut rig, &panel);
    let path = rig.project().join("b.rs");
    std::fs::write(&path, "// new work\n").unwrap();
    panel.update_in(&mut rig.cx, |p, w, cx| p.apply(w, cx));
    settle(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| assert!(p.error.is_some(), "{}", p.summary()));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "// new work\n");
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).text(cx)), A);
}

#[gpui_kit::test]
fn duplicate_scan_replaces_cancelled_results_and_navigates_both_fragments(cx: &mut TestAppContext) {
    let a = "fn one(items: &[u32]) -> u32 { let mut sum=0; for n in items { sum += n; } sum }";
    let b = "fn two(values: &[u32]) -> u32 { let mut total=0; for x in values { total += x; } total }";
    let mut rig = rig_with(cx, &[("a.rs", a.as_bytes()), ("b.rs", b.as_bytes()), (".git/copy.rs", a.as_bytes())]);
    rig.cx.dispatch_action(structural::LocateDuplicates);
    rig.cx.run_until_parked();
    let panel = current(&rig);
    panel.update_in(&mut rig.cx, |p, w, cx| p.threshold.update(cx, |s, cx| s.set_value("20", w, cx)));
    panel.update(&mut rig.cx, |p, cx| {
        p.run(cx);
        p.cancel(cx);
        p.options.anonymize_identifiers = false;
    });
    run(&mut rig, &panel);
    assert!(panel.read_with(&rig.cx, |p, _| p.hits().is_empty()));
    panel.update(&mut rig.cx, |p, _| p.options.anonymize_identifiers = true);
    run(&mut rig, &panel);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.hits().len()), 2);
    open(&mut rig, &panel, 0, a);
    open(&mut rig, &panel, 1, b);

    // Show Diff compares the selected copy with the first one.
    let names = panel.read_with(&rig.cx, |p, _| p.duplicate_pair().map(|(x, y)| (x.label.clone(), y.label.clone())));
    assert_eq!(names, Some(("a.rs".to_owned(), "b.rs".to_owned())));
    panel.update(&mut rig.cx, |p, cx| p.show_diff(cx));
    rig.cx.run_until_parked();
    let shown = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().map(|(t, _)| t));
    assert!(shown.is_some_and(|t| t.read_with(&rig.cx, |t, _| t.path.ends_with("b.rs"))));
}

fn inspect(rig: &mut Rig) {
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.inspection());
    rig.cx.update(|w, cx| rig.ws.update(cx, |ws, cx| ide_gpui::inspect::start(ws, Scope::Project, None, w, cx)));
    wait(rig, "Inspect Code", |r| panel.read_with(&r.cx, |p, _| !p.running()));
    panel.read_with(&rig.cx, |p, _| assert_eq!(p.error(), None));
}

#[gpui_kit::test]
fn named_rule_persists_rejects_invalid_input_and_previews_an_inspection_fix(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake(cx, &[("a.rs", A.as_bytes()), ("other.fk", b"let z = UnresolvedOther;\n")]);
    let panel = replace(&mut rig);
    panel.update_in(&mut rig.cx, |p, w, cx| {
        p.rule.update(cx, |s, cx| s.set_value("Avoid unwrap", w, cx));
        p.pattern.update(cx, |s, cx| s.set_value("", w, cx));
    });
    panel.update(&mut rig.cx, |p, cx| p.save(cx));
    settle(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| assert!(p.error.is_some()));
    panel.update_in(&mut rig.cx, |p, w, cx| p.pattern.update(cx, |s, cx| s.set_value("$e$.unwrap()", w, cx)));
    panel.update(&mut rig.cx, |p, cx| p.save(cx));
    settle(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| assert_eq!(p.error, None));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let settings = ide_workspace::SettingsStore::load(&backend.dirs.config, Some(&rig.project())).effective();
    let saved = &settings.inspections.active()["structural:Avoid unwrap"];
    assert_eq!(saved.structural.as_ref().unwrap().pattern, "$e$.unwrap()");
    inspect(&mut rig);
    let ins = rig.ws.read_with(&rig.cx, |w, _| w.inspection());
    let kind = "Structural(Avoid unwrap)";
    let kinds = ins.read_with(&rig.cx, |p, _| p.groups());
    let found = kinds.iter().flat_map(|s| &s.kinds).find(|k| k.kind == kind).unwrap();
    assert_eq!(found.count, 2, "ignores the commented-out call");
    ins.update_in(&mut rig.cx, |p, w, cx| {
        p.select(Node::Kind(Severity::Warning, kind.into()), cx);
        p.apply_or_preview(w, cx);
    });
    rig.cx.run_until_parked();
    let preview = current(&rig);
    settle(&mut rig, &preview);
    preview.read_with(&rig.cx, |p, _| {
        assert_eq!(p.error, None);
        assert_eq!(p.hits().len(), 2);
        assert_eq!(p.hits()[1].replacement.as_deref(), Some("y.expect(\"value\")"));
    });
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::SettingsScope::Global,
        "inspections.default.structural:Avoid unwrap.enabled".into(),
        "false".into(),
    )
    .unwrap();
    inspect(&mut rig);
    let kinds = ins.read_with(&rig.cx, |p, _| p.kinds());
    assert!(!kinds.iter().any(|k| k == kind));
    assert!(kinds.iter().any(|k| k == "fake(E0425)"));
}

#[gpui_kit::test]
fn java_cycles_navigate_to_source_evidence_and_respect_test_roots(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("pom.xml", b"<project/>"),
            ("src/main/java/a/A.java", b"package a; import b.B; class A { B b; }"),
            ("src/main/java/b/B.java", b"package b; class B { c.C c; }"),
            ("src/test/java/c/C.java", b"package c; import a.A; class C { A a; }"),
        ],
    );
    rig.cx.dispatch_action(structural::PackageCycles);
    rig.cx.run_until_parked();
    let panel = current(&rig);
    settle(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.error, None);
        assert_eq!(p.hits().len(), 3);
        assert_eq!(p.hits().iter().filter(|h| h.heading.is_some()).count(), 1);
    });
    for (n, expr) in ["B", "c.C", "A"].into_iter().enumerate() {
        open(&mut rig, &panel, n, expr);
    }
    panel.update(&mut rig.cx, |p, _| p.exclude_tests = true);
    run(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| {
        assert!(p.summary().starts_with("0 cyclic package groups"), "{}", p.summary());
        assert_eq!(p.hits().len(), 1);
        assert!(p.hits()[0].label.contains("unresolved"));
    });
}

#[gpui_kit::test]
fn typed_search_and_data_flow_follow_java_values_from_the_editor(cx: &mut TestAppContext) {
    let source = "import java.util.List; import java.util.Map;\nclass T {\n  int make(boolean b){if(b)return 41;return 7;}\n  void run(List a, Map b){a.clear(); b.clear(); unknown.clear(); int val=make(true); consume(val);}\n  void consume(int x){int out=x;}\n  void other(){int val=99;}\n}";
    let mut rig = rig_with(cx, &[("T.java", source.as_bytes())]);
    rig.cx.dispatch_action(structural::SearchStructurally);
    rig.cx.run_until_parked();
    let panel = current(&rig);
    panel.update_in(&mut rig.cx, |p, w, cx| {
        p.language = ide_core::LanguageId::new("java");
        p.pattern.update(cx, |s, cx| s.set_value("$r$.clear()", w, cx));
        p.capture.update(cx, |s, cx| s.set_value("r", w, cx));
        p.expression_type.update(cx, |s, cx| s.set_value("java.util.List", w, cx));
    });
    run(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.hits().len(), 1);
        assert!(p.summary().contains("1 skipped"), "{}", p.summary());
    });
    open(&mut rig, &panel, 0, "a.clear()");
    let state = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
    let at = source.find("val=").unwrap();
    for forward in [false, true] {
        state.update_in(&mut rig.cx, |s, w, cx| {
            s.set_selected_range(at..at, cx);
            s.focus(w, cx);
        });
        rig.cx.run_until_parked();
        if forward {
            rig.cx.dispatch_action(structural::DataFlowFrom);
        } else {
            rig.cx.dispatch_action(structural::DataFlowTo);
        }
        rig.cx.run_until_parked();
        let flow = current(&rig);
        settle(&mut rig, &flow);
        let target = if forward { "out" } else { "41" };
        let index = flow.read_with(&rig.cx, |p, _| {
            assert_eq!(p.error, None);
            assert!(!p.hits().iter().any(|h| h.content == "99"));
            p.hits().iter().position(|h| h.content == target).unwrap()
        });
        open(&mut rig, &flow, index, target);
    }
}

#[test]
fn analysis_commands_appear_in_find_action() {
    let actions = ide_gpui::everywhere::action_titles();
    for title in [
        "Search Structurally",
        "Replace Structurally",
        "Locate Duplicates",
        "Analyze Java Package Cycles",
        "Data Flow to Here",
        "Data Flow from Here",
    ] {
        assert!(actions.iter().any(|(label, _)| label == title), "Missing {title}");
    }
}
