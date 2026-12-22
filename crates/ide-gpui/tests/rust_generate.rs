//! Generate (Cmd+N), Alt+Enter, Optimize Imports and auto-import completion on Rust against a real rust-analyzer.

mod common;

use gpui_kit::component::input::Position;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use ide_core::event::ServerStatus;
use ide_gpui::editor::DocView;
use std::time::{Duration, Instant};

const MAIN: &str = concat!(
    "trait Shape {\n    fn area(&self) -> f64;\n    fn name(&self) -> String;\n}\n\n",
    "struct Square {\n    side: f64,\n}\n\nimpl Shape for Square {}\n\n",
    "fn main() {\n    let s = Square { side: 2.0 };\n    println!(\"{}\", s.side);\n}\n",
);

fn titles(view: &Entity<DocView>, cx: &VisualTestContext) -> Vec<String> {
    let state = view.read_with(cx, |v, _| v.state.clone());
    state.read_with(cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect())
}

fn list_at(rig: &mut common::Rig, view: &Entity<DocView>, line: u32, col: u32, keys: &str, want: &str) -> Vec<String> {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let mut asked = Instant::now() - Duration::from_secs(60);
    let mut rev = 0;
    rig.until(want, |cx| {
        if asked.elapsed() > Duration::from_secs(3) {
            rev = state.read_with(cx, |s, _| s.code_action_menu_state().revision());
            state.update_in(cx, |s, window, cx| {
                s.dismiss_lsp_overlays(cx);
                s.focus(window, cx);
                s.set_cursor_position(Position::new(line, col), window, cx);
            });
            if keys == "generate" {
                cx.dispatch_action(ide_gpui::lsp::GenerateCode);
            } else {
                cx.simulate_keystrokes(keys);
            }
            asked = Instant::now();
        }
        let fresh = state.read_with(cx, |s, _| {
            let m = s.code_action_menu_state();
            m.open && m.revision() != rev
        });
        fresh && titles(view, cx).iter().any(|t| t.contains(want))
    });
    titles(view, &rig.cx)
}

fn pick(rig: &mut common::Rig, view: &Entity<DocView>, want: &str) {
    let at = titles(view, &rig.cx).iter().position(|t| t == want).unwrap_or_else(|| panic!("{want}"));
    for _ in 0..at {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
}

fn open(cx: &mut TestAppContext) -> (common::Rig, Entity<DocView>) {
    let manifest: &[u8] = b"[package]\nname = \"gen\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n";
    let mut rig = common::rig_with(cx, &[("Cargo.toml", manifest), ("src/main.rs", MAIN.as_bytes())]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("src/main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    (rig, view)
}

#[gpui_kit::test]
fn generate_implements_missing_members_and_adds_derives_and_accessors(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    let text = |cx: &VisualTestContext| view.read_with(cx, |v, cx| v.text(cx));

    let t = list_at(&mut rig, &view, 5, 8, "alt-enter", "Derive `Debug`");
    assert!(!t.iter().any(|t| t == "Derive `Clone`"), "Alt+Enter offers only Debug: {t:?}");

    // The derives are the IDE's own: they are listed while rust-analyzer has no entries yet.
    let t = list_at(&mut rig, &view, 5, 8, "generate", "Generate impl for `Square`");
    for want in ["Derive `Debug`", "Derive `Clone`", "Derive `PartialEq`", "Derive `Ord`"] {
        assert!(t.iter().any(|t| t == want), "{want} in {t:?}");
    }
    pick(&mut rig, &view, "Derive `Clone`");
    rig.until_clocked("the derive", |cx| text(cx).contains("#[derive(Clone)]\nstruct Square {"));

    let t = list_at(&mut rig, &view, 6, 8, "generate", "Derive `Copy`");
    assert!(!t.iter().any(|t| t == "Derive `Clone`"), "Clone is derived already: {t:?}");
    pick(&mut rig, &view, "Derive `Copy`");
    rig.until_clocked("the grown derive", |cx| text(cx).contains("#[derive(Clone, Copy)]\nstruct Square {"));

    let t = list_at(&mut rig, &view, 10, 16, "generate", "Implement missing members");
    assert!(!t.iter().any(|t| t.starts_with("Derive")), "no derive on an impl: {t:?}");
    pick(&mut rig, &view, "Implement missing members");
    let mut shown = Instant::now();
    rig.until_clocked("the stubs", |cx| {
        let t = text(cx);
        // Without the stubs, the log says what was picked and what came of it.
        if shown.elapsed() > Duration::from_secs(30) {
            println!("no stubs; the list has {:?} and the text is\n{t}", titles(&view, cx));
            shown = Instant::now();
        }
        t.contains("fn area(&self) -> f64 {") && t.contains("fn name(&self) -> String {")
    });

    // Until the standard library is loaded rust-analyzer cannot tell that f64 is Copy, and its getter returns `&f64`.
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let project = backend.host.project(&backend.window).unwrap();
    rig.until("the loaded project", |_| {
        project.lsp.servers().iter().any(|s| s.name == "rust-analyzer" && s.status == ServerStatus::Ready)
    });
    // It can still answer before the index is complete. Undo and ask again then, as a user would.
    let asked = Instant::now();
    loop {
        let t = list_at(&mut rig, &view, 7, 6, "generate", "Generate a getter method");
        assert!(t.iter().any(|t| t == "Generate a setter method"), "{t:?}");
        let before = text(&rig.cx);
        pick(&mut rig, &view, "Generate a getter method");
        rig.until_clocked("the getter", |cx| text(cx).contains("fn side(&self) -> "));
        let now = text(&rig.cx);
        if now.contains("fn side(&self) -> f64 {") {
            break;
        }
        assert!(now.contains("fn side(&self) -> &f64 {"), "{now}");
        assert!(asked.elapsed() < Duration::from_secs(110), "`f64` is still not known as `Copy`: {now}");
        rig.cx.simulate_keystrokes(common::UNDO);
        rig.until_clocked("the getter to be undone", |cx| text(cx) == before);
        rig.settle(Duration::from_secs(1));
    }
}

const IMPORTS: &str = concat!(
    "use std::fmt::Write;\nuse std::collections::BTreeMap;\n\n",
    "fn main() {\n    let m: BTreeMap<u8, u8> = BTreeMap::new();\n    println!(\"{}\", m.len());\n    \n}\n",
);

#[gpui_kit::test]
fn optimize_imports_drops_an_unused_one_and_completion_imports_what_it_inserts(cx: &mut TestAppContext) {
    let manifest: &[u8] = b"[package]\nname = \"gen\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n";
    let mut rig = common::rig_with(cx, &[("Cargo.toml", manifest), ("src/main.rs", IMPORTS.as_bytes())]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("src/main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let text = |cx: &VisualTestContext| view.read_with(cx, |v, cx| v.text(cx));
    list_at(&mut rig, &view, 0, 14, "alt-enter", "Merge imports");
    rig.cx.simulate_keystrokes("escape");
    let mut asked = Instant::now() - Duration::from_secs(60);
    rig.until("the unused import to go", |cx| {
        if asked.elapsed() > Duration::from_secs(3) {
            cx.dispatch_action(ide_gpui::actions::OptimizeImports);
            asked = Instant::now();
        }
        !text(cx).contains("std::fmt::Write")
    });
    assert!(text(&rig.cx).starts_with("use std::collections::BTreeMap;\n\nfn main() {"));

    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(5, 4), window, cx);
    });
    rig.cx.simulate_keystrokes("H a s h S e");
    // rust-analyzer answers before it has indexed the standard library (later on a slower machine), without
    // HashSet, and nothing asks again: ask as a user would, with Ctrl+Space.
    let mut asked = Instant::now();
    rig.until("the HashSet item", |cx| {
        let found = state.read_with(cx, |s, _| {
            let m = s.completion_menu_state();
            m.open && m.items.first().is_some_and(|i| i.label.starts_with("HashSet"))
        });
        if !found && asked.elapsed() > Duration::from_secs(5) {
            state.update_in(cx, |s, window, cx| {
                s.dismiss_lsp_overlays(cx);
                s.show_completions(window, cx)
            });
            asked = Instant::now();
        }
        found
    });
    // Enter at once, before the item's resolve (which brings the import) has answered.
    rig.cx.simulate_keystrokes("enter");
    rig.until("the import", |cx| {
        cx.executor().advance_clock(Duration::from_millis(20));
        let t = text(cx);
        t.contains("use std::collections::{BTreeMap, HashSet};\n") || t.contains("use std::collections::HashSet;\n")
    });
    assert!(text(&rig.cx).contains("    HashSet\n"), "{}", text(&rig.cx));
}
