//! TypeScript and TSX files in the editor, without a language server.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;

fn open(rig: &mut Rig, name: &str) -> Entity<DocView> {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    let name = name.to_owned();
    rig.until("the tab", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(&name)))
    });
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
}

#[gpui_kit::test]
fn opening_a_disabled_typescript_log_offers_settings_without_changing_them(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.ts", b"const value = 1;")]);
    let view = open(&mut rig, "a.ts");
    view.update_in(&mut rig.cx, |v, window, cx| {
        v.open_typescript_file(ide_lsp::types::TypeScriptFile::ServerLog, window, cx);
    });
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    overlay.update_in(&mut rig.cx, |o, window, cx| {
        assert_eq!(o.title(), Some("TypeScript Server Log"));
        assert_eq!(o.labels(), ["Open Settings", "Cancel"]);
        o.choose("Cancel", window, cx);
    });
    let level = rig.ws.read_with(&rig.cx, |w, _| w.backend().effective().languages.typescript.tsserver_log);
    assert_eq!(level, ide_core::settings::TsServerLog::Off);
}

#[gpui_kit::test]
fn tsx_and_module_files_get_their_grammar(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("a.tsx", b"export const A = () => <div>{1}</div>;\n"),
            ("b.mts", b"export const b: number = 1;\n"),
            ("c.cts", b"export const c: number = 1;\n"),
            ("d.ts", b"export const d: number = 1;\n"),
        ],
    );
    for (file, language, grammar) in [
        ("a.tsx", "typescriptreact", "tsx"),
        ("b.mts", "typescript", "typescript"),
        ("c.cts", "typescript", "typescript"),
        ("d.ts", "typescript", "typescript"),
    ] {
        let view = open(&mut rig, file);
        let (id, name) = view.read_with(&rig.cx, |v, cx| (v.language.clone(), v.state.read(cx).language_name()));
        assert_eq!((id.as_str(), name.as_ref()), (language, grammar), "{file}");
    }
}

#[gpui_kit::test]
fn comment_line_in_a_tsx_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.tsx", b"const a = 1;\nconst b = 2;\n")]);
    let view = open(&mut rig, "a.tsx");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(0..0, cx)));
    rig.cx.simulate_keystrokes("cmd-/");
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "//const a = 1;\nconst b = 2;\n");
}

/// The configuration of Run 'index.ts' runs the fixture with the Node.js of its folder itself, once its version is known
/// (skipped without a Node.js that strips types).
#[test]
fn run_index_ts_of_the_fixture() {
    use ide_gpui::targets::TsRuntime;
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ts-app");
    let file = dunce::canonicalize(fixture.join("src/index.ts")).unwrap();
    let dir = ide_gpui::targets::script_dir(&file, "src/index.ts").unwrap().to_path_buf();
    ide_gpui::targets::warm_node_version(&dir);
    let start = std::time::Instant::now();
    let version = loop {
        if let Some(version) = ide_gpui::targets::node_version_of(&dir) {
            break version;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(30), "node --version did not answer");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let Some(version) = version else { return eprintln!("no Node.js: skipped") };
    let runtime = ide_gpui::targets::node_type_stripping(&version);
    // The script relative to the working directory, with the platform's separator.
    let script = std::path::Path::new("src").join("index.ts").display().to_string();
    let expected = match runtime {
        Some(TsRuntime::Node) => vec![script.as_str()],
        Some(TsRuntime::NodeFlag) => vec!["--experimental-strip-types", script.as_str()],
        _ => return eprintln!("Node.js {version} cannot strip types: skipped"),
    };
    let target = ide_gpui::targets::script("src/index.ts").unwrap();
    let config = ide_gpui::targets::config(&target, &file, "src/index.ts").unwrap();
    assert_eq!(
        (config.command.as_str(), config.args.iter().map(String::as_str).collect::<Vec<_>>()),
        ("node", expected)
    );
    let out = std::process::Command::new(&config.command)
        .args(&config.args)
        .current_dir(config.cwd.as_ref().unwrap())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("Total"),
        "{config:?}\n{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Run 'index.ts' and Debug 'index.ts' in the editor's context menu, and Run/Debug Context Configuration run the file as
/// a script from its package folder; a TSX component has no such entries.
#[gpui_kit::test]
fn the_editor_menu_runs_and_debugs_a_ts_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("package.json", b"{}"),
            ("src/index.ts", b"console.log('Total');\n"),
            ("src/App.tsx", b"export const App = () => <div />;\n"),
        ],
    );
    let view = open(&mut rig, "src/index.ts");
    let name = view.read_with(&rig.cx, |v, cx| v.context_target(cx).map(|t| ide_gpui::targets::label(&t)));
    assert_eq!(name.as_deref(), Some("index.ts"));
    let labels = |name: &str| {
        let list = ide_gpui::ctxmenu::with_run_items(ide_gpui::ctxmenu::entries(false, false, false), name, true);
        list.iter().filter_map(|e| e.label().map(str::to_owned)).collect::<Vec<_>>()
    };
    let list = labels("index.ts");
    let at = list.iter().position(|l| l == "Run 'index.ts'").expect("Run 'index.ts'");
    assert_eq!(list[at + 1], "Debug 'index.ts'");
    assert_eq!(list[at + 2], "Split Right");

    let started = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let s = started.clone();
    rig.cx.update(|_, cx| {
        cx.subscribe(&view, move |_, e: &ide_gpui::editor::DocEvent, _| match e {
            ide_gpui::editor::DocEvent::Run(c) => s.borrow_mut().push(("run", c.kind.clone(), c.args.clone())),
            ide_gpui::editor::DocEvent::Debug(c) => s.borrow_mut().push(("debug", c.kind.clone(), c.args.clone())),
            _ => {}
        })
        .detach()
    });
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_keystrokes("ctrl-shift-r");
    rig.cx.simulate_keystrokes("ctrl-shift-d");
    rig.cx.run_until_parked();
    let started = started.borrow().clone();
    assert_eq!(
        started.iter().map(|(how, kind, _)| (*how, kind.as_str())).collect::<Vec<_>>(),
        [("run", "node"), ("debug", "node")]
    );
    assert!(started[0].2.last().is_some_and(|a| a == "src/index.ts"), "{started:?}");

    let app = open(&mut rig, "src/App.tsx");
    assert!(app.read_with(&rig.cx, |v, cx| v.context_target(cx)).is_none());
}

/// Opens `name` holding `text` with the caret at its `|`; the view and its text without the bar.
fn open_at(cx: &mut TestAppContext, name: &str, text: &str) -> (Rig, Entity<DocView>) {
    let at = text.find('|').expect("a caret");
    let body = text.replacen('|', "", 1);
    let mut rig = rig_with(cx, &[(name, body.as_bytes())]);
    let view = open(&mut rig, name);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx);
    });
    rig.cx.run_until_parked();
    (rig, view)
}

/// The text of `view` with `|` at the caret.
fn shown(rig: &Rig, view: &Entity<DocView>) -> String {
    view.read_with(&rig.cx, |v, cx| {
        let mut text = v.text(cx);
        text.insert(v.state.read(cx).selected_range().start, '|');
        text
    })
}

fn type_text(rig: &mut Rig, typed: &str) {
    for c in typed.chars() {
        rig.cx.simulate_input(&c.to_string());
        rig.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn typing_in_an_opening_tag_renames_its_closing_tag(cx: &mut TestAppContext) {
    for file in ["a.tsx", "a.jsx"] {
        let (mut rig, view) = open_at(cx, file, "export const A = () => <div|>x</div>;\n");
        type_text(&mut rig, "ider");
        assert_eq!(shown(&rig, &view), "export const A = () => <divider|>x</divider>;\n", "{file}");
        // Typing over the whole name, too.
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        let name = "export const A = () => <".len();
        rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(name..name + "divider".len(), cx)));
        type_text(&mut rig, "p");
        assert_eq!(shown(&rig, &view), "export const A = () => <p|>x</p>;\n", "{file}");
    }
}

#[gpui_kit::test]
fn replacing_a_mismatched_tag_preserves_the_other_tag_of_the_same_length(cx: &mut TestAppContext) {
    let (mut rig, view) = open_at(cx, "a.tsx", "export const A = () => <div|>x</nav>;\n");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let name = "export const A = () => <".len();
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(name..name + 3, cx)));
    type_text(&mut rig, "p");
    assert_eq!(shown(&rig, &view), "export const A = () => <p|>x</nav>;\n");
}

#[gpui_kit::test]
fn typing_in_a_closing_tag_renames_its_opening_tag(cx: &mut TestAppContext) {
    let (mut rig, view) = open_at(cx, "a.tsx", "export const A = () => (\n  <main>\n    <b>x</b>\n  </main|>\n);\n");
    type_text(&mut rig, "s");
    assert_eq!(shown(&rig, &view), "export const A = () => (\n  <mains>\n    <b>x</b>\n  </mains|>\n);\n");
}

#[gpui_kit::test]
fn gt_closes_the_tag_and_slash_completes_the_closing_tag(cx: &mut TestAppContext) {
    for file in ["a.tsx", "a.jsx"] {
        let (mut rig, view) = open_at(cx, file, "export const A = () => <section|;\n");
        type_text(&mut rig, ">");
        assert_eq!(shown(&rig, &view), "export const A = () => <section>|</section>;\n", "{file}");
        let (mut rig, view) = open_at(cx, file, "export const A = () => (\n  <ul>\n    <li>x</li>\n  |\n);\n");
        type_text(&mut rig, "</");
        assert_eq!(shown(&rig, &view), "export const A = () => (\n  <ul>\n    <li>x</li>\n  </ul>|\n);\n", "{file}");
        // A comparison is no tag.
        let (mut rig, view) = open_at(cx, file, "export const b = 1 |2;\n");
        type_text(&mut rig, ">");
        assert_eq!(shown(&rig, &view), "export const b = 1 >|2;\n", "{file}");
    }
}

#[gpui_kit::test]
fn comment_line_in_jsx_children_uses_a_jsx_comment(cx: &mut TestAppContext) {
    for file in ["a.tsx", "a.jsx"] {
        let (mut rig, view) = open_at(cx, file, "export const A = () => (\n  <main>\n    |<b>x</b>\n  </main>\n);\n");
        rig.cx.simulate_keystrokes("cmd-/");
        rig.cx.run_until_parked();
        let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
        assert_eq!(text, "export const A = () => (\n  <main>\n    {/* <b>x</b> */}\n  </main>\n);\n", "{file}");
    }
}

/// A Run right after Trust, while the project's Node.js has not answered yet, starts with that Node.js and not `npx tsx`,
/// and a second press while it is awaited starts nothing.
#[cfg(unix)]
#[gpui_kit::test]
fn run_right_after_trust_waits_for_the_project_node(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;

    let mut rig = rig_with(cx, &[("a.ts", b"console.log(1);\n")]);
    let node = rig.project().join("node");
    std::fs::write(&node, "#!/bin/sh\nsleep 0.5\ntest \"$1\" = --version && echo v22.18.0\n").unwrap();
    std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o700)).unwrap();
    let _ = open(&mut rig, "a.ts");
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Project,
        "languages.node.interpreter".into(),
        serde_json::Value::String(node.display().to_string()).to_string(),
    )
    .unwrap();
    rig.cx.simulate_keystrokes("ctrl-shift-r");
    rig.cx.simulate_keystrokes("ctrl-shift-r");
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the Run tab", |cx| run.read_with(cx, |r, _| r.tab_count() > 0));
    std::thread::sleep(std::time::Duration::from_millis(800));
    rig.cx.run_until_parked();
    run.read_with(&rig.cx, |r, _| {
        assert_eq!(r.tab_count(), 1);
        let config = r.tab_config(0).unwrap();
        assert_eq!((config.command.as_str(), config.args.as_slice()), ("node", &["a.ts".to_owned()][..]));
    });
}
