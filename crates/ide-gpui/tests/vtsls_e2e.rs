//! TypeScript in the native app against a real vtsls on `fixtures/ts-app` and `fixtures/ts-monorepo`.
//! Runs on request (`-- --ignored`) with `vtsls` on PATH (`npm i -g @vtsls/language-server typescript`, the versions in
//! `.github/tool-versions.env`); without it the tests fail.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn has_vtsls() -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|d| d.join("vtsls").is_file()))
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A trusted project holding a copy of `fixtures/ts-app`.
fn ts_app(cx: &mut TestAppContext) -> Rig {
    ts_app_with(cx, None)
}

/// [`ts_app`] with this `settings.toml`.
fn ts_app_with(cx: &mut TestAppContext, settings: Option<&str>) -> Rig {
    assert!(
        has_vtsls(),
        "vtsls is not on PATH: install it (`npm i -g @vtsls/language-server typescript`) to run this suite"
    );
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ts-app");
    let mut rig = rig_prepared(cx, &[], false, |project| {
        copy_dir(&fixture, project);
        if let Some(settings) = settings {
            // The imports of `src/index.ts` out of order, for the actions on save to sort.
            let index = project.join("src/index.ts");
            let text = std::fs::read_to_string(&index).unwrap();
            let (cart, money) = (text.lines().next().unwrap(), text.lines().nth(1).unwrap());
            let swapped = text.replacen(&format!("{cart}\n{money}\n"), &format!("{money}\n{cart}\n"), 1);
            std::fs::write(&index, swapped).unwrap();
            let config = project.parent().unwrap().join("config");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(config.join("settings.toml"), settings).unwrap();
        }
    });
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig
}

fn open(rig: &mut Rig, rel: &str) -> Entity<DocView> {
    let file = rig.project().join(rel);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    let rel = rel.to_owned();
    rig.until("the tab", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(&rel)))
    });
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

/// Waits until vtsls answers a hover in `view` at `pos`: the project is loaded.
fn ready(rig: &mut Rig, view: &Entity<DocView>, pos: ide_core::Pos) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
        let sink = answer.clone();
        rig.cx.update(|_, cx| {
            let task = backend.call_trusted(cx, move |host, w| async move {
                ide_host::ops::lsp::lsp_hover(&host, &w, ide_core::RequestId::next(), doc, pos).await
            });
            cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
        });
        rig.until("a hover answer", |_| answer.borrow().is_some());
        if matches!(answer.borrow_mut().take().unwrap(), Ok(Some(_))) {
            return;
        }
        assert!(Instant::now() < end, "vtsls never answered a hover");
        std::thread::sleep(Duration::from_secs(2));
    }
}

fn wait_for(rig: &mut Rig, what: &str, secs: u64, mut done: impl FnMut(&mut Rig) -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !done(rig) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn read(path: PathBuf) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

/// `src/index.ts` open once its project is loaded: until then vtsls' syntax server answers alone, from the one file
/// (a definition is the import), so this waits for the semantic error the fixture has (`unusedHelper` is never read).
fn index_ready(cx: &mut TestAppContext) -> (Rig, Entity<DocView>) {
    index_ready_with(cx, None)
}

fn index_ready_with(cx: &mut TestAppContext, settings: Option<&str>) -> (Rig, Entity<DocView>) {
    let mut rig = ts_app_with(cx, settings);
    let view = open(&mut rig, "src/index.ts");
    ready(&mut rig, &view, ide_core::Pos::new(1, 10));
    let path = view.read_with(&rig.cx, |v, _| v.path.clone());
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    wait_for(&mut rig, "the project to load", 120, |rig| {
        intel.read_with(&rig.cx, |i, _| i.diagnostics_for(&path).iter().any(|d| d.message.contains("unusedHelper")))
    });
    (rig, view)
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn renaming_a_file_in_the_tree_updates_its_imports(cx: &mut TestAppContext) {
    let (mut rig, _) = index_ready(cx);
    open(&mut rig, "src/money.ts");
    let from = rig.project().join("src/money.ts");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(from.clone(), cx);
            t.rename_selected(window, cx);
        })
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| {
        let overlay = rig.ws.read(cx).overlay().clone();
        let input = overlay.read(cx).input().cloned().expect("the name field");
        input.update(cx, |s, cx| s.set_value("price.ts", window, cx));
        overlay.update(cx, |o, cx| o.choose("Rename", window, cx));
    });
    let index = rig.project().join("src/index.ts");
    wait_for(&mut rig, "the import of the renamed file", 60, |_| read(index.clone()).contains("from \"./price.ts\""));
    let to = rig.project().join("src/price.ts");
    wait_for(&mut rig, "the moved file", 30, |_| to.is_file() && !from.exists());
    assert!(!read(rig.project().join("src/index.ts")).contains("./money.ts"));
    for file in ["src/index.ts", "src/cart.ts", "tests/cart.test.ts"] {
        let text = read(rig.project().join(file));
        assert!(text.contains("price.ts\"") && !text.contains("money.ts"), "{file}:\n{text}");
    }
    let ws = rig.ws.clone();
    rig.until("the renamed tab", move |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().iter().any(|v| v.read(cx).path.ends_with("src/price.ts")))
    });
}

fn text(rig: &Rig, view: &Entity<DocView>) -> String {
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

/// Puts the caret at the end of the line holding `needle` and types a new line with `typed` (caret at its end).
fn type_line_after(rig: &mut Rig, view: &Entity<DocView>, needle: &str, typed: &str) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = text(rig, view).find(needle).expect(needle) + needle.len();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx);
        s.insert(format!("\n{typed}"), window, cx);
    });
    rig.cx.run_until_parked();
}

fn caret_on(rig: &mut Rig, view: &Entity<DocView>, needle: &str, nth: usize) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = text(rig, view).match_indices(needle).nth(nth).expect(needle).0 + 1;
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx);
    });
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn accepting_a_completion_from_another_module_adds_its_import(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready(cx);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    type_line_after(&mut rig, &view, "const total = cart.total();", "  addMo");
    rig.cx.simulate_keystrokes("n");
    let end = Instant::now() + Duration::from_secs(60);
    let at = loop {
        rig.cx.executor().advance_clock(Duration::from_millis(50));
        rig.cx.run_until_parked();
        let found = state.read_with(&rig.cx, |s, _| {
            let menu = s.completion_menu_state();
            menu.open.then(|| menu.items.iter().position(|i| i.label == "addMoney")).flatten()
        });
        if let Some(at) = found {
            break at;
        }
        assert!(Instant::now() < end, "vtsls never offered addMoney");
        std::thread::sleep(Duration::from_millis(50));
    };
    for _ in 0..at {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    let view2 = view.clone();
    // The late resolve of the item waits on the test clock for the host to have the accepted text.
    wait_for(&mut rig, "the import", 30, move |rig| {
        rig.cx.executor().advance_clock(Duration::from_millis(50));
        let t = text(rig, &view2);
        t.contains("  addMoney")
            && t.lines().any(|l| l.starts_with("import") && l.contains("addMoney") && l.contains("./money.ts"))
    });
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn the_import_quick_fix_adds_the_missing_import(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready(cx);
    type_line_after(&mut rig, &view, "const total = cart.total();", "  console.log(addMoney(total, total));");
    let path = view.read_with(&rig.cx, |v, _| v.path.clone());
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    wait_for(&mut rig, "the unresolved name", 60, |rig| {
        intel.read_with(&rig.cx, |i, _| i.diagnostics_for(&path).iter().any(|d| d.message.contains("addMoney")))
    });
    caret_on(&mut rig, &view, "addMoney(total", 0);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.simulate_keystrokes("alt-enter");
    let mut at = None;
    wait_for(&mut rig, "the import fix", 30, |rig| {
        at = state.read_with(&rig.cx, |s, _| {
            let menu = s.code_action_menu_state();
            menu.open.then(|| menu.items.iter().position(|i| i.action.title.contains("./money.ts"))).flatten()
        });
        at.is_some()
    });
    for _ in 0..at.unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    let view2 = view.clone();
    wait_for(&mut rig, "the import", 30, move |rig| {
        text(rig, &view2).contains("import { addMoney, cents, formatMoney } from \"./money.ts\";")
    });
    wait_for(&mut rig, "the problem to go", 60, |rig| {
        intel.read_with(&rig.cx, |i, _| !i.diagnostics_for(&path).iter().any(|d| d.message.contains("addMoney")))
    });
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn optimize_imports_removes_an_unused_import(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready(cx);
    type_line_after(
        &mut rig,
        &view,
        "import { cents, formatMoney } from \"./money.ts\";",
        "import { readFileSync } from \"node:fs\";",
    );
    let path = view.read_with(&rig.cx, |v, _| v.path.clone());
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    wait_for(&mut rig, "the unused import", 60, |rig| {
        intel.read_with(&rig.cx, |i, _| i.diagnostics_for(&path).iter().any(|d| d.message.contains("readFileSync")))
    });
    rig.cx.simulate_keystrokes("ctrl-alt-o");
    let view2 = view.clone();
    wait_for(&mut rig, "the unused import to go", 30, move |rig| !text(rig, &view2).contains("readFileSync"));
    assert!(text(&rig, &view).contains("import { cents, formatMoney } from \"./money.ts\";"));
}

/// Tools › Actions on Save › Optimize Imports in a TS file: the unused import goes first, then the rest are sorted,
/// before the file is written.
#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn saving_with_optimize_imports_on_sorts_and_drops_unused_imports(cx: &mut TestAppContext) {
    let settings = "[actionsOnSave]\noptimizeImports = true\n";
    let (mut rig, view) = index_ready_with(cx, Some(settings));
    type_line_after(
        &mut rig,
        &view,
        "import { cents, formatMoney } from \"./money.ts\";",
        "import { readFileSync } from \"node:fs\";",
    );
    let (path, before) = view.read_with(&rig.cx, |v, cx| (v.path.clone(), v.text(cx)));
    let imports = |text: &str| text.lines().filter(|l| l.starts_with("import ")).map(str::to_owned).collect::<Vec<_>>();
    let sorted =
        ["import { Cart, type Product } from \"./cart.ts\";", "import { cents, formatMoney } from \"./money.ts\";"];
    assert_eq!(imports(&before).len(), 3, "{before}");
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let p = path.clone();
    wait_for(&mut rig, "the unused import", 60, |rig| {
        intel.read_with(&rig.cx, |i, _| i.diagnostics_for(&p).iter().any(|d| d.message.contains("readFileSync")))
    });
    let on_disk = read(path.clone());
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
    wait_for(&mut rig, "the saved file", 60, |_| read(path.clone()) != on_disk);
    let saved = read(path);
    assert_eq!(imports(&saved), sorted, "{saved}");
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn typing_a_semicolon_formats_the_statement_when_asked_to(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready_with(cx, Some("[languages.typescript]\nformatOnType = true\n"));
    type_line_after(&mut rig, &view, "const total = cart.total();", "const   crowded  =  1");
    rig.cx.simulate_keystrokes(";");
    let shown = view.clone();
    // The request waits on the test clock for the host to have the typed text.
    wait_for(&mut rig, "the formatted statement", 30, move |rig| {
        rig.cx.executor().advance_clock(Duration::from_millis(50));
        text(rig, &shown).contains("const crowded = 1;")
    });
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn typing_a_brace_formats_the_block_when_asked_to(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready_with(cx, Some("[languages.typescript]\nformatOnType = true\n"));
    type_line_after(&mut rig, &view, "const total = cart.total();", "if (total) {\nreturn   total\n");
    rig.cx.simulate_keystrokes("}");
    let shown = view.clone();
    wait_for(&mut rig, "the formatted block", 30, move |rig| {
        rig.cx.executor().advance_clock(Duration::from_millis(50));
        let t = text(rig, &shown);
        t.contains("    return total\n  }") && !t.contains("return   total")
    });
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn go_to_definition_opens_the_other_module(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready(cx);
    caret_on(&mut rig, &view, "formatMoney(total)", 0);
    rig.cx.simulate_keystrokes("cmd-b");
    let ws = rig.ws.clone();
    rig.until("money.ts", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("src/money.ts")))
    });
    let money = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let (caret, body) = money.read_with(&rig.cx, |v, cx| (v.state.read(cx).selected_range().start, v.text(cx)));
    let line = body[..caret].lines().count().max(1) - 1;
    assert!(body.lines().nth(line).unwrap_or_default().contains("export function formatMoney"), "caret on line {line}");
}

/// Advances the test clock while waiting: the editor's debounced requests (hints, usages, rename) run on it.
fn wait_ticking(rig: &mut Rig, what: &str, secs: u64, mut done: impl FnMut(&mut Rig) -> bool) {
    wait_for(rig, what, secs, |rig| {
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        done(rig)
    });
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn find_usages_lists_the_uses_in_other_files(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready(cx);
    caret_on(&mut rig, &view, "formatMoney(total)", 0);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    rig.cx.simulate_keystrokes("alt-f7");
    let files =
        |rig: &Rig| panel.read_with(&rig.cx, |p, _| p.groups().iter().map(|g| g.rel.clone()).collect::<Vec<_>>());
    wait_ticking(&mut rig, "the usages", 60, |rig| files(rig).iter().any(|f| f.ends_with("tests/cart.test.ts")));
    assert!(files(&rig).iter().any(|f| f.ends_with("src/index.ts")), "{:?}", files(&rig));
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn rename_changes_the_symbol_in_every_file(cx: &mut TestAppContext) {
    let (mut rig, _) = index_ready(cx);
    let money = open(&mut rig, "src/money.ts");
    caret_on(&mut rig, &money, "addMoney(a", 0);
    rig.cx.simulate_keystrokes("shift-f6");
    wait_ticking(&mut rig, "the rename", 30, |rig| money.read_with(&rig.cx, |v, _| v.rename_active()));
    rig.cx.simulate_input("sumMoney");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("enter");
    let cart = rig.project().join("src/cart.ts");
    let open_cart = |rig: &Rig| {
        rig.ws.read_with(&rig.cx, |w, cx| {
            w.editors().read(cx).tabs().iter().find(|v| v.read(cx).path == cart).map(|v| v.read(cx).text(cx))
        })
    };
    wait_ticking(&mut rig, "the renamed use in cart.ts", 60, |rig| {
        open_cart(rig).unwrap_or_else(|| read(rig.project().join("src/cart.ts"))).contains("sumMoney(sum")
    });
    assert!(text(&rig, &money).contains("export function sumMoney(a: Cents"));
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn inlay_hints_name_the_parameters(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready(cx);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let labels = |rig: &Rig| {
        state.read_with(&rig.cx, |s, _| s.inlay_hints().iter().map(|h| h.label.to_string()).collect::<Vec<_>>())
    };
    wait_ticking(&mut rig, "the parameter hints", 60, |rig| labels(rig).iter().any(|l| l.contains("value")));
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn the_errors_of_the_file_are_in_problems(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready(cx);
    let path = view.read_with(&rig.cx, |v, _| v.path.clone());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Problems, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.problems());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_tab(ide_gpui::problems::Tab::Project, cx)));
    let listed = panel.read_with(&rig.cx, |p, cx| p.arranged(cx));
    let (_, items) = listed.iter().find(|(f, _)| *f == path).expect("src/index.ts in Problems");
    assert!(items.iter().any(|(d, _)| d.message.contains("unusedHelper")), "{items:?}");
}

fn active_path(rig: &Rig) -> Option<PathBuf> {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).path.clone()))
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn go_to_source_definition_opens_the_javascript_of_a_package(cx: &mut TestAppContext) {
    let mut rig = ts_app(cx);
    let pkg = rig.project().join("node_modules/greeter");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(
        pkg.join("package.json"),
        r#"{"name":"greeter","version":"1.0.0","main":"index.js","types":"index.d.ts"}"#,
    )
    .unwrap();
    std::fs::write(pkg.join("index.d.ts"), "export declare function greet(name: string): string;\n").unwrap();
    std::fs::write(pkg.join("index.js"), "export function greet(name) {\n  return `hi ${name}`;\n}\n").unwrap();
    std::fs::write(
        rig.project().join("src/greet.ts"),
        "import { greet } from \"greeter\";\n\nconsole.log(greet(\"a\"));\n",
    )
    .unwrap();
    let view = open(&mut rig, "src/greet.ts");
    ready(&mut rig, &view, ide_core::Pos::new(0, 10));
    caret_on(&mut rig, &view, "greet(\"a\")", 0);
    rig.cx.dispatch_action(ide_gpui::lsp::GotoSourceDefinition);
    wait_for(&mut rig, "index.js", 60, |rig| {
        active_path(rig).is_some_and(|p| p.ends_with("node_modules/greeter/index.js"))
    });
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn typescript_project_configuration_opens_the_tsconfig(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready(cx);
    caret_on(&mut rig, &view, "formatMoney(total)", 0);
    rig.cx.dispatch_action(ide_gpui::lsp::GotoProjectConfig);
    wait_for(&mut rig, "tsconfig.json", 60, |rig| active_path(rig).is_some_and(|p| p.ends_with("tsconfig.json")));
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn add_missing_and_remove_unused_imports(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready(cx);
    type_line_after(
        &mut rig,
        &view,
        "import { cents, formatMoney } from \"./money.ts\";",
        "import { Cart as Unused } from \"./cart.ts\";",
    );
    type_line_after(&mut rig, &view, "const total = cart.total();", "  console.log(addMoney(total, total));");
    let path = view.read_with(&rig.cx, |v, _| v.path.clone());
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    wait_for(&mut rig, "the unresolved name", 60, |rig| {
        intel.read_with(&rig.cx, |i, _| i.diagnostics_for(&path).iter().any(|d| d.message.contains("addMoney")))
    });
    caret_on(&mut rig, &view, "const total", 0);
    rig.cx.dispatch_action(ide_gpui::actions::AddMissingImports);
    let v = view.clone();
    wait_for(&mut rig, "the added import", 30, move |rig| {
        text(rig, &v).contains("import { addMoney, cents, formatMoney } from \"./money.ts\";")
    });
    rig.cx.dispatch_action(ide_gpui::actions::RemoveUnusedImports);
    let v = view.clone();
    wait_for(&mut rig, "the unused import to go", 30, move |rig| !text(rig, &v).contains("Unused"));
    assert!(text(&rig, &view).contains("import { Cart, type Product } from \"./cart.ts\";"));
}

#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn the_servers_popup_names_the_typescript_version_and_restart_brings_the_service_back(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready(cx);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    rig.cx.update(|_, cx| bar.update(cx, |b, cx| b.toggle(ide_gpui::statusbar::Item::Servers, cx)));
    wait_for(&mut rig, "the TypeScript version", 30, |rig| {
        bar.read_with(&rig.cx, |b, _| {
            b.typescript_version().is_some_and(|v| v.split('.').take(2).all(|n| n.parse::<u32>().is_ok()))
        })
    });
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let pid = || {
        backend
            .host
            .project(&backend.window)
            .ok()
            .and_then(|p| p.lsp.servers().into_iter().find(|s| s.name == "vtsls").and_then(|s| s.pid))
    };
    let before = pid().expect("vtsls runs");
    caret_on(&mut rig, &view, "formatMoney(total)", 0);
    rig.cx.dispatch_action(ide_gpui::lsp::RestartTypeScriptService);
    wait_for(&mut rig, "a new vtsls", 60, |_| pid().is_some_and(|p| p != before));
    ready(&mut rig, &view, ide_core::Pos::new(1, 10));
}

/// Asks the backend for `op`'s answer and waits for it.
fn ask<T, Fut>(
    rig: &mut Rig,
    op: impl FnOnce(std::sync::Arc<ide_host::Host>, std::sync::Arc<str>) -> Fut + Send + 'static,
) -> ide_core::IdeResult<T>
where
    T: Send + 'static,
    Fut: Future<Output = ide_core::IdeResult<T>> + Send + 'static,
{
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
    let sink = answer.clone();
    rig.cx.update(|_, cx| {
        let task = backend.call_trusted(cx, op);
        cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
    });
    rig.until("the answer", |_| answer.borrow().is_some());
    answer.borrow_mut().take().unwrap()
}

/// vtsls has no type hierarchy: the classes implementing an interface come from its implementations, the supertypes of
/// a class from its `extends` and `implements` clauses, each with its body so that the up markers find its methods.
#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn type_hierarchy_lists_the_implementing_classes_and_the_supertypes(cx: &mut TestAppContext) {
    use ide_lsp::types::HierarchyDirection::{Incoming, Outgoing};
    let mut rig = ts_app(cx);
    let shapes = "export interface Shape {\n  area(): number;\n}\n\nexport abstract class Base {}\n\n\
        export class Square implements Shape {\n  constructor(private side: number) {}\n  area(): number {\n    return this.side * this.side;\n  }\n}\n\n\
        export class Circle extends Base implements Shape {\n  constructor(private r: number) {}\n  area(): number {\n    return 3 * this.r * this.r;\n  }\n}\n\n\
        export const unit: Shape = { area: () => 1 };\n";
    std::fs::write(rig.project().join("src/shapes.ts"), shapes).unwrap();
    let view = open(&mut rig, "src/shapes.ts");
    ready(&mut rig, &view, ide_core::Pos::new(0, 18));
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let at = |needle: &str| {
        let (line, text) = shapes.lines().enumerate().find(|(_, l)| l.contains(needle)).unwrap();
        ide_core::Pos::new(line as u32, text.find(needle).unwrap() as u32 + 1)
    };
    let shape = at("Shape {");
    let root = ask(&mut rig, move |host, w| async move {
        ide_host::ops::lsp::lsp_prepare_type_hierarchy(&host, &w, doc, shape).await
    })
    .unwrap()
    .expect("a root item");
    assert_eq!((root.name.as_str(), root.kind), ("Shape", ide_core::SymbolKind::Interface));
    let mut subtypes = Vec::new();
    wait_for(&mut rig, "the implementing classes", 60, |rig| {
        subtypes = ask(rig, move |host, w| async move {
            ide_host::ops::lsp::lsp_type_hierarchy(&host, &w, ide_core::RequestId::next(), doc, shape, Outgoing).await
        })
        .unwrap()
        .into_iter()
        .map(|i| i.name)
        .collect::<Vec<_>>();
        subtypes.len() >= 2
    });
    subtypes.sort();
    assert_eq!(subtypes, ["Circle", "Square"]);
    let circle = at("Circle extends");
    let supers = ask(&mut rig, move |host, w| async move {
        ide_host::ops::lsp::lsp_type_hierarchy(&host, &w, ide_core::RequestId::next(), doc, circle, Incoming).await
    })
    .unwrap();
    let names: Vec<_> = supers.iter().map(|i| (i.name.as_str(), i.kind)).collect();
    assert_eq!(names, [("Base", ide_core::SymbolKind::Class), ("Shape", ide_core::SymbolKind::Interface)]);
    let shape_item = &supers[1];
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let (_, _, area) = ide_gpui::hints::method_in(&host, shape_item, "area").expect("area() in Shape's body");
    assert_eq!(area, ide_core::Pos::new(1, 2));
}

/// Languages & Frameworks › TypeScript › TypeScript: a TypeScript lib folder restarts vtsls on it.
#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn choosing_a_typescript_version_restarts_vtsls_on_it(cx: &mut TestAppContext) {
    let (mut rig, view) = index_ready(cx);
    // The TypeScript installed next to vtsls, a version other than the one it bundles.
    let path = std::env::var_os("PATH").unwrap();
    let bin = std::env::split_paths(&path).find(|d| d.join("vtsls").is_file()).unwrap();
    let lib = bin.join("../lib/node_modules/typescript/lib");
    let version = |dir: &Path| -> Option<String> {
        let json: serde_json::Value = serde_json::from_str(&read(dir.join("package.json"))).ok()?;
        json["version"].as_str().map(str::to_owned)
    };
    let bundled = version(&bin.join("../lib/node_modules/@vtsls/language-server/node_modules/typescript"));
    let Some(wanted) = version(&lib.join("..")).filter(|v| Some(v) != bundled.as_ref()) else {
        eprintln!("no second TypeScript next to vtsls: skipped");
        return;
    };
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let running = |rig: &mut Rig| {
        ask(rig, move |host, w| async move { host.project(&w)?.lsp.typescript_version(doc).await }).ok()
    };
    wait_for(&mut rig, "the bundled TypeScript", 60, |rig| running(rig).is_some());
    assert_ne!(running(&mut rig).as_deref(), Some(wanted.as_str()));
    let value = serde_json::to_string(&lib.canonicalize().unwrap().to_string_lossy()).unwrap();
    ask(&mut rig, move |host, w| async move {
        let scope = ide_workspace::settings::SettingsScope::Project;
        ide_host::ops::project::settings_set(&host, &w, scope, "languages.typescript.version".into(), value).map(|_| ())
    })
    .unwrap();
    wait_for(&mut rig, "vtsls on the chosen TypeScript", 120, |rig| running(rig).as_deref() == Some(wanted.as_str()));
}

/// A trusted project holding a copy of `fixtures/ts-monorepo`, with the links to its packages that `npm install`
/// makes in `node_modules` (the workspace has no other dependency).
fn monorepo(cx: &mut TestAppContext) -> Rig {
    assert!(has_vtsls(), "vtsls is not on PATH: install it (`npm i -g @vtsls/language-server typescript`)");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ts-monorepo");
    let mut rig = rig_prepared(cx, &[], false, |project| {
        copy_dir(&fixture, project);
        let scope = project.join("node_modules/@monorepo");
        std::fs::create_dir_all(&scope).unwrap();
        for name in ["a", "b"] {
            #[cfg(unix)]
            std::os::unix::fs::symlink(Path::new("../../packages").join(name), scope.join(name)).unwrap();
            #[cfg(windows)]
            std::os::windows::fs::symlink_dir(project.join("packages").join(name), scope.join(name)).unwrap();
        }
    });
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig
}

const PACKAGE_A: &str = "packages/a/src/index.ts";
const PACKAGE_B: &str = "packages/b/src/index.ts";

/// The position of the `nth` `needle` in `view`, one character in.
fn pos_of(rig: &Rig, view: &Entity<DocView>, needle: &str, nth: usize) -> ide_core::Pos {
    let body = text(rig, view);
    let at = body.match_indices(needle).nth(nth).expect(needle).0;
    let line = body[..at].matches('\n').count();
    let column = at - body[..at].rfind('\n').map_or(0, |n| n + 1);
    ide_core::Pos::new(line as u32, body[at - column..at].encode_utf16().count() as u32 + 1)
}

/// `packages/b/src/index.ts` open once vtsls resolves `@monorepo/a` through the project reference: a definition of
/// `addCents` lands in package a's source. Until b's project is loaded the syntax server answers with the import.
fn package_b_ready(cx: &mut TestAppContext) -> (Rig, Entity<DocView>) {
    let mut rig = monorepo(cx);
    let view = open(&mut rig, PACKAGE_B);
    ready(&mut rig, &view, ide_core::Pos::new(0, 10));
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let at = pos_of(&rig, &view, "addCents(sum", 0);
    wait_for(&mut rig, "the definition in package a", 120, |rig| {
        let found = ask(rig, move |host, w| async move {
            ide_host::ops::lsp::lsp_goto(&host, &w, doc, at, ide_lsp::types::GotoKind::Definition).await
        });
        found.is_ok_and(|l| l.iter().any(|l| l.path.ends_with(PACKAGE_A)))
    });
    (rig, view)
}

/// ⌘B on a function imported from another workspace package opens its source, not a built `.d.ts`.
#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn go_to_definition_across_workspace_packages_opens_the_source(cx: &mut TestAppContext) {
    let (mut rig, view) = package_b_ready(cx);
    caret_on(&mut rig, &view, "formatCents(sum)", 0);
    rig.cx.simulate_keystrokes("cmd-b");
    wait_for(&mut rig, "package a's source", 60, |rig| active_path(rig).is_some_and(|p| p.ends_with(PACKAGE_A)));
    let a = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let (caret, body) = a.read_with(&rig.cx, |v, cx| (v.state.read(cx).selected_range().start, v.text(cx)));
    let line = body[..caret].lines().count().max(1) - 1;
    assert!(body.lines().nth(line).unwrap_or_default().contains("export function formatCents"), "caret on line {line}");
}

/// An edit in package a, not saved, is checked in package b: removing an export b imports is an error in b.
#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn an_edit_in_one_package_updates_the_problems_of_the_other(cx: &mut TestAppContext) {
    let (mut rig, b) = package_b_ready(cx);
    let b_path = b.read_with(&rig.cx, |v, _| v.path.clone());
    let a = open(&mut rig, PACKAGE_A);
    ready(&mut rig, &a, ide_core::Pos::new(4, 18));
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let b_mentions = |rig: &Rig, name: &str| {
        intel.read_with(&rig.cx, |i, _| i.diagnostics_for(&b_path).iter().any(|d| d.message.contains(name)))
    };
    assert!(!b_mentions(&rig, "formatCents"));
    let state = a.read_with(&rig.cx, |v, _| v.state.clone());
    let at = text(&rig, &a).find("formatCents").unwrap();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at + "formatCents".len(), cx);
        s.replace("formatAmount", window, cx);
    });
    rig.cx.run_until_parked();
    wait_ticking(&mut rig, "the error in package b", 60, |rig| b_mentions(rig, "formatCents"));
    let at = text(&rig, &a).find("formatAmount").unwrap();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at + "formatAmount".len(), cx);
        s.replace("formatCents", window, cx);
    });
    rig.cx.run_until_parked();
    wait_ticking(&mut rig, "the error in package b to go", 60, |rig| !b_mentions(rig, "formatCents"));
}

/// Shift+F6 on a function of package a renames its uses in package b.
#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn rename_in_one_package_changes_the_uses_in_the_other(cx: &mut TestAppContext) {
    let (mut rig, _) = package_b_ready(cx);
    let a = open(&mut rig, PACKAGE_A);
    ready(&mut rig, &a, ide_core::Pos::new(4, 18));
    caret_on(&mut rig, &a, "addCents(a", 0);
    rig.cx.simulate_keystrokes("shift-f6");
    wait_ticking(&mut rig, "the rename", 30, |rig| a.read_with(&rig.cx, |v, _| v.rename_active()));
    rig.cx.simulate_input("sumCents");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("enter");
    let b_path = rig.project().join(PACKAGE_B);
    let b_text = |rig: &Rig| {
        rig.ws
            .read_with(&rig.cx, |w, cx| {
                w.editors().read(cx).tabs().iter().find(|v| v.read(cx).path == b_path).map(|v| v.read(cx).text(cx))
            })
            .unwrap_or_else(|| read(b_path.clone()))
    };
    wait_ticking(&mut rig, "the renamed use in package b", 60, |rig| b_text(rig).contains("sumCents(sum, line.price)"));
    let b = b_text(&rig);
    assert!(b.contains("import { sumCents, type Cents, formatCents } from \"@monorepo/a\";"), "{b}");
    assert!(text(&rig, &a).contains("export function sumCents(a: Cents"));
}

/// A file no tsconfig includes is checked in an inferred project: hover, completion and its errors.
#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn a_file_outside_every_tsconfig_still_gets_code_intelligence(cx: &mut TestAppContext) {
    let mut rig = monorepo(cx);
    let view = open(&mut rig, "scripts/release.ts");
    let at = pos_of(&rig, &view, "releaseNotes([", 0);
    ready(&mut rig, &view, at);
    let path = view.read_with(&rig.cx, |v, _| v.path.clone());
    type_line_after(&mut rig, &view, "const version = \"0.1.0\";", "const major: number = version;");
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    wait_ticking(&mut rig, "the type error", 60, |rig| {
        intel.read_with(&rig.cx, |i, _| i.diagnostics_for(&path).iter().any(|d| d.message.contains("not assignable")))
    });
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    type_line_after(&mut rig, &view, "const major: number = version;", "version.toUpp");
    rig.cx.simulate_keystrokes("e");
    wait_ticking(&mut rig, "the completion of a string method", 60, |rig| {
        state.read_with(&rig.cx, |s, _| {
            let menu = s.completion_menu_state();
            menu.open && menu.items.iter().any(|i| i.label == "toUpperCase")
        })
    });
}

/// The titles of the open code action list of `view`, once it is open.
fn listed_actions(rig: &mut Rig, view: &Entity<DocView>) -> Vec<String> {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let mut titles = Vec::new();
    wait_for(rig, "the code action list", 60, |rig| {
        titles = state.read_with(&rig.cx, |s, _| {
            let menu = s.code_action_menu_state();
            if menu.open { menu.items.iter().map(|i| i.action.title.clone()).collect() } else { Vec::new() }
        });
        !titles.is_empty()
    });
    titles
}

/// Refactor › Move (F6) on a function lists both moves; Move to File asks for the target, offering tsserver's
/// suggestions and the project's `.ts` files, and moves the function with its imports in one undoable change.
#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn move_to_file_moves_a_function_and_rewrites_its_imports(cx: &mut TestAppContext) {
    let (mut rig, index) = index_ready(cx);
    let money = open(&mut rig, "src/money.ts");
    let before = (text(&rig, &money), text(&rig, &index), read(rig.project().join("src/cart.ts")));
    caret_on(&mut rig, &money, "formatMoney(value", 0);
    rig.cx.simulate_keystrokes("f6");
    let titles = listed_actions(&mut rig, &money);
    assert!(titles.iter().any(|t| t == "Move to a new file"), "{titles:?}");
    let at = titles.iter().position(|t| t == "Move to file").unwrap_or_else(|| panic!("{titles:?}"));
    for _ in 0..at {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    wait_for(&mut rig, "the target chooser", 60, |rig| {
        chooser.read_with(&rig.cx, |c, _| c.is_open() && c.labels().iter().any(|l| l == "src/cart.ts"))
    });
    let labels = chooser.read_with(&rig.cx, |c, _| c.labels());
    assert_eq!(chooser.read_with(&rig.cx, |c, _| c.title().to_owned()), "Move to File");
    assert!(!labels.iter().any(|l| l == "src/money.ts"), "the file itself is no target: {labels:?}");
    assert!(labels.iter().any(|l| l == "tests/cart.test.ts"), "the project's other files are: {labels:?}");
    rig.cx.update(|window, cx| {
        chooser.update(cx, |c, cx| {
            c.set_query("src/cart.ts", window, cx);
            c.pick(window, cx);
        })
    });
    let cart = rig.project().join("src/cart.ts");
    let cart_text = |rig: &Rig| {
        rig.ws
            .read_with(&rig.cx, |w, cx| {
                w.editors().read(cx).tabs().iter().find(|v| v.read(cx).path == cart).map(|v| v.read(cx).text(cx))
            })
            .unwrap_or_else(|| read(cart.clone()))
    };
    let index2 = index.clone();
    wait_for(&mut rig, "the import of formatMoney from cart.ts", 60, move |rig| {
        text(rig, &index2).lines().any(|l| l.starts_with("import") && l.contains("formatMoney") && l.contains("./cart"))
    });
    assert!(cart_text(&rig).contains("export function formatMoney(value: Cents"), "{}", cart_text(&rig));
    assert!(!text(&rig, &money).contains("function formatMoney"), "{}", text(&rig, &money));

    // One undo takes the move back in every file.
    money.update_in(&mut rig.cx, |v, window, cx| v.state.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.dispatch_action(gpui_kit::base::input::Undo);
    let index3 = index.clone();
    wait_for(&mut rig, "the undone move", 60, move |rig| text(rig, &index3) == before.1);
    assert_eq!(text(&rig, &money), before.0);
    assert_eq!(cart_text(&rig), before.2);
}

/// A new-file move resolves to a workspace edit. Only the newly created module should gain focus.
#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn move_to_a_new_file_opens_the_created_module(cx: &mut TestAppContext) {
    let (mut rig, index) = index_ready(cx);
    let money = open(&mut rig, "src/money.ts");
    caret_on(&mut rig, &money, "formatMoney(value", 0);
    rig.cx.simulate_keystrokes("f6");
    let titles = listed_actions(&mut rig, &money);
    let at = titles.iter().position(|t| t == "Move to a new file").unwrap_or_else(|| panic!("{titles:?}"));
    for _ in 0..at {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    let target = rig.project().join("src/formatMoney.ts");
    wait_for(&mut rig, "the new module's tab and its rewritten import", 60, |rig| {
        rig.ws.read_with(&rig.cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                v.read(cx).path == target && v.read(cx).text(cx).contains("export function formatMoney(value: Cents")
            })
        }) && text(rig, &index).lines().any(|l| l.starts_with("import") && l.contains("./formatMoney"))
    });
    assert!(target.is_file());
    assert!(!text(&rig, &money).contains("function formatMoney"));
}

/// Types `typed` at the caret and accepts the completion `label`, waiting for vtsls to offer it.
fn accept_completion(rig: &mut Rig, view: &Entity<DocView>, typed: &str, label: &str) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.simulate_input(typed);
    let end = Instant::now() + Duration::from_secs(90);
    let at = loop {
        rig.cx.executor().advance_clock(Duration::from_millis(50));
        rig.cx.run_until_parked();
        let found = state.read_with(&rig.cx, |s, _| {
            let menu = s.completion_menu_state();
            menu.open.then(|| menu.items.iter().position(|i| i.label == label)).flatten()
        });
        if let Some(at) = found {
            break at;
        }
        assert!(Instant::now() < end, "vtsls never offered {label}");
        std::thread::sleep(Duration::from_millis(50));
    };
    for _ in 0..at {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
}

/// Accepting a prop of a TSX (and JSX) component adds `=""` for a string and `={}` for anything else, the caret inside.
#[gpui_kit::test]
#[ignore = "needs vtsls"]
fn accepting_a_jsx_prop_adds_its_value_braces_or_quotes(cx: &mut TestAppContext) {
    let mut rig = ts_app(cx);
    let tsconfig = rig.project().join("tsconfig.json");
    let options = "\"strict\": true,\n    \"jsx\": \"preserve\",\n    \"allowJs\": true,\n    \"checkJs\": true,";
    let config = read(tsconfig.clone()).replace("\"strict\": true,", options);
    std::fs::write(&tsconfig, config).unwrap();
    let jsx_types = "declare global {\n  namespace JSX {\n    interface Element {}\n    \
        interface IntrinsicElements { [name: string]: unknown }\n  }\n}\n\n";
    let button = "export function Button(props: { label: string; count: number }) {\n  return null;\n}\n";
    let tsx = format!("{jsx_types}{button}\nexport const view = <Button />;\n");
    std::fs::write(rig.project().join("src/button.tsx"), tsx).unwrap();
    std::fs::write(
        rig.project().join("src/view.jsx"),
        "import { Button } from \"./button.tsx\";\n\nexport const other = <Button />;\n",
    )
    .unwrap();
    // Hovers on `Button` tell the project is loaded.
    for (file, hover) in [("src/button.tsx", ide_core::Pos::new(7, 18)), ("src/view.jsx", ide_core::Pos::new(0, 10))] {
        let needle = "<Button ";
        let view = open(&mut rig, file);
        ready(&mut rig, &view, hover);
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        let at = text(&rig, &view).rfind(needle).unwrap() + needle.len();
        state.update_in(&mut rig.cx, |s, window, cx| {
            s.focus(window, cx);
            s.set_selected_range(at..at, cx);
        });
        accept_completion(&mut rig, &view, "lab", "label");
        let view2 = view.clone();
        wait_for(&mut rig, "label=\"\"", 30, move |rig| text(rig, &view2).contains("<Button label=\"\"/>"));
        let caret = state.read_with(&rig.cx, |s, _| s.selected_range().start);
        assert_eq!(caret, at + "label=\"".len(), "{file}: the caret is between the quotes");
        let end = at + "label=\"\"".len();
        state.update_in(&mut rig.cx, |s, window, cx| {
            s.set_selected_range(end..end, cx);
            s.insert(" ", window, cx);
        });
        accept_completion(&mut rig, &view, "cou", "count");
        let view2 = view.clone();
        wait_for(&mut rig, "count={}", 30, move |rig| text(rig, &view2).contains("<Button label=\"\" count={}/>"));
    }
}
