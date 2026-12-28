//! The rewrites Show Context Actions (Alt+Enter) offers next to the language servers' actions, and the smart key that
//! starts a Ruby interpolation.

mod common;

use common::{Rig, rig_fake_with, rig_prepared, toml_str};
use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext};

const UNDO: &str = if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" };

/// Opens `name` with `marked`, whose `|` is the caret.
fn open(rig: &mut Rig, name: &str, caret: usize) -> Entity<EditorState> {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let file = dunce::canonicalize(rig.project()).unwrap().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    state
}

fn editor(cx: &mut TestAppContext, name: &str, marked: &str) -> (Rig, Entity<EditorState>) {
    let (caret, text) = (marked.find('|').unwrap(), marked.replacen('|', "", 1));
    let mut rig = common::rig_with(cx, &[(name, text.as_bytes())]);
    let state = open(&mut rig, name, caret);
    (rig, state)
}

fn text(rig: &Rig, state: &Entity<EditorState>) -> String {
    state.read_with(&rig.cx, |s, _| s.text().to_string())
}

/// Alt+Enter, then the action `title` with the arrow keys and Enter.
fn choose(rig: &mut Rig, state: &Entity<EditorState>, title: &str) {
    rig.cx.simulate_keystrokes("alt-enter");
    let at = |s: &EditorState| {
        let menu = s.code_action_menu_state();
        menu.open.then(|| menu.items.iter().position(|i| i.action.title == title)).flatten()
    };
    let s = state.clone();
    // The list waits on a timer until the host has the text.
    rig.until_clocked(title, |cx| s.read_with(cx, |s, _| at(s).is_some()));
    for _ in 0..state.read_with(&rig.cx, |s, _| at(s)).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
}

/// The text after `title` at the `|` of `marked`; one undo brings the old one back.
fn rewritten(cx: &mut TestAppContext, name: &str, marked: &str, title: &str) -> String {
    let (mut rig, state) = editor(cx, name, marked);
    choose(&mut rig, &state, title);
    let done = text(&rig, &state);
    rig.cx.simulate_keystrokes(UNDO);
    assert_eq!(text(&rig, &state), marked.replacen('|', "", 1), "one undo step");
    done
}

#[gpui_kit::test]
fn python_rewrites_apply(cx: &mut TestAppContext) {
    let done = rewritten(cx, "a.py", "x = |[1, 2]\n", "Convert list to tuple");
    assert_eq!(done, "x = (1, 2)\n");
}

/// Both names of the new function are selected, so typing renames them together.
#[gpui_kit::test]
fn a_lambda_becomes_a_function_that_is_named_by_typing(cx: &mut TestAppContext) {
    let (mut rig, state) = editor(cx, "a.py", "f = run(|lambda a: a + 1)\n");
    choose(&mut rig, &state, "Convert lambda to function");
    rig.cx.simulate_input("inc");
    assert_eq!(text(&rig, &state), "def inc(a):\n    return a + 1\nf = run(inc)\n");
}

#[gpui_kit::test]
fn php_go_and_ruby_rewrites_apply(cx: &mut TestAppContext) {
    let done = rewritten(cx, "a.php", "<?php\n$a = |array(1, 2);\n", "Convert to short array syntax");
    assert_eq!(done, "<?php\n$a = [1, 2];\n");
    let go = "package a\n\ntype T struct {\n\tUserID int `json:\"user|_id\"`\n}\n";
    let done = rewritten(cx, "a.go", go, "Change field name style in tags to 'camelCase'");
    assert_eq!(done, "package a\n\ntype T struct {\n\tUserID int `json:\"userId\"`\n}\n");
    let done = rewritten(cx, "a.rb", "|if !a\n  b\nend\n", "Replace 'if' with 'unless'");
    assert_eq!(done, "unless a\n  b\nend\n");
}

#[gpui_kit::test]
fn explain_shell_asks_before_it_opens_the_browser(cx: &mut TestAppContext) {
    let (mut rig, state) = editor(cx, "a.sh", "ls\ntar -x|zf 'a b.tgz' | grep é+1 # all\n");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    choose(&mut rig, &state, "Explain shell");
    assert_eq!(
        overlay.read_with(&rig.cx, |o, _| o.body().map(str::to_owned)).as_deref(),
        Some("This command will be sent to explainshell.com: tar -xzf 'a b.tgz' | grep é+1")
    );
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert_eq!(rig.cx.opened_url(), None, "Escape sends nothing");

    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    choose(&mut rig, &state, "Explain shell");
    overlay.update_in(&mut rig.cx, |o, window, cx| o.choose("Open in Browser", window, cx));
    rig.cx.run_until_parked();
    assert_eq!(
        rig.cx.opened_url().as_deref(),
        Some("https://explainshell.com/explain?cmd=tar%20-xzf%20%27a%20b.tgz%27%20%7C%20grep%20%C3%A9%2B1")
    );
}

/// The struct in `a.go` and `usage` in `b.go`, with the fake server, which finds usages where a line says `//refs`.
fn layout(cx: &mut TestAppContext, usage: &str) -> (Rig, Entity<EditorState>) {
    let source = "package a\n\ntype T struct { //refs b.go:2:8\n\tA byte\n\tB int32\n\tC byte\n}\n";
    let other = format!("package a\n\n{usage}\n");
    let (mut rig, _) = rig_fake_with(cx, &[("a.go", source.as_bytes()), ("b.go", other.as_bytes())], |root| {
        let base = root.parent().unwrap();
        let script = toml_str(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_ls.py"));
        let log = toml_str(base.join("fake_ls.log").display().to_string());
        std::fs::write(
            base.join("config/languages/go.toml"),
            format!(
                "id = \"go\"\nname = \"Go\"\nextensions = [\"go\"]\ntree-sitter = \"go\"\n\n[[language-servers]]\nname = \"fake-go\"\ncommand = \"python3\"\nargs = [{script}]\nenv = {{ FAKE_LS_LOG = {log} }}\n"
            ),
        )
        .unwrap();
    });
    let state = open(&mut rig, "a.go", source.find("T struct").unwrap());
    rig.until("the server", |_| true);
    (rig, state)
}

const LAYOUT: &str = "Update struct 'T' layout (12 \u{2192} 8 bytes)";

#[gpui_kit::test]
fn a_go_struct_gets_its_better_layout_when_no_literal_depends_on_the_order(cx: &mut TestAppContext) {
    let (mut rig, state) = layout(cx, "var a = T{A: 1}");
    choose(&mut rig, &state, LAYOUT);
    let s = state.clone();
    rig.until("the new order", |cx| {
        s.read_with(cx, |s, _| s.text().to_string().contains("\tB int32\n\tA byte\n\tC byte\n"))
    });
}

#[gpui_kit::test]
fn a_go_struct_created_without_field_names_keeps_its_order(cx: &mut TestAppContext) {
    let (mut rig, state) = layout(cx, "var a = T{1, 2, 3}");
    let before = text(&rig, &state);
    choose(&mut rig, &state, LAYOUT);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the reason", |cx| {
        overlay.read_with(cx, |o, _| {
            o.log().iter().any(|e| e.text == "Cannot reorder the fields of 'T': it is created without field names")
        })
    });
    assert_eq!(text(&rig, &state), before);
}

fn ruby(cx: &mut TestAppContext, on: bool, marked: &str) -> (Rig, Entity<EditorState>) {
    let (caret, text) = (marked.find('|').unwrap(), marked.replacen('|', "", 1));
    let mut rig = rig_prepared(cx, &[("a.rb", text.as_bytes())], false, |root| {
        if on {
            std::fs::create_dir_all(root.join(".openidea")).unwrap();
            let settings = "[editor.smartKeys]\nrubyInterpolationOnHash = true\n";
            std::fs::write(root.join(".openidea/settings.toml"), settings).unwrap();
        }
    });
    let state = open(&mut rig, "a.rb", caret);
    (rig, state)
}

#[gpui_kit::test]
fn a_hash_in_a_ruby_string_starts_an_interpolation(cx: &mut TestAppContext) {
    let (mut rig, state) = ruby(cx, true, "a = \"x |\"\n");
    rig.cx.simulate_input("#");
    rig.cx.run_until_parked();
    rig.cx.simulate_input("n}");
    rig.cx.run_until_parked();
    let (all, caret) = state.read_with(&rig.cx, |s, _| (s.text().to_string(), s.cursor()));
    assert_eq!(all, "a = \"x #{n}\"\n", "the typed brace steps over the one that is there");
    assert_eq!(&all[caret..], "\"\n");

    let (mut rig, state) = ruby(cx, true, "a = \"x |\"\n");
    rig.cx.simulate_input("#");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes(UNDO);
    assert_eq!(text(&rig, &state), "a = \"x #\"\n", "one undo leaves the bare #");

    let (mut rig, state) = ruby(cx, true, "a = 'x |'\n");
    rig.cx.simulate_input("#");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), "a = 'x #'\n");
    let (mut rig, state) = ruby(cx, false, "a = \"x |\"\n");
    rig.cx.simulate_input("#");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), "a = \"x #\"\n", "off by default");
}

const GENERATE: &str = if cfg!(target_os = "macos") { "cmd-n" } else { "alt-insert" };

/// Generate, then the entry `title`.
fn generate(rig: &mut Rig, state: &Entity<EditorState>, title: &str) {
    rig.cx.simulate_keystrokes(GENERATE);
    let at = |s: &EditorState| {
        let menu = s.code_action_menu_state();
        menu.open.then(|| menu.items.iter().position(|i| i.action.title == title)).flatten()
    };
    let s = state.clone();
    // The list waits on a timer until the host has the text.
    rig.until_clocked(title, |cx| s.read_with(cx, |s, _| at(s).is_some()));
    for _ in 0..state.read_with(&rig.cx, |s, _| at(s)).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn php_generate_writes_the_chosen_members(cx: &mut TestAppContext) {
    let class = "<?php\nclass User\n{|\n    private string $name;\n    private int $age;\n}\n";
    let (mut rig, state) = editor(cx, "a.php", class);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let offered = |rig: &Rig| view.read_with(&rig.cx, |v, _| v.offered_fields());

    generate(&mut rig, &state, "Constructor\u{2026}");
    assert_eq!(offered(&rig), Some(vec![("$name".to_owned(), true), ("$age".to_owned(), true)]));
    rig.cx.simulate_keystrokes("down space enter");
    assert_eq!(offered(&rig), None);
    let written = "<?php\nclass User\n{\n    private string $name;\n    private int $age;\n\n    public function __construct(string $name)\n    {\n        $this->name = $name;\n    }\n}\n";
    assert_eq!(text(&rig, &state), written);

    // The methods to implement start unchecked: Enter waits for one, Escape writes nothing.
    generate(&mut rig, &state, "Implement Methods\u{2026}");
    assert_eq!(offered(&rig).unwrap()[0], ("__destruct".to_owned(), false), "the constructor is there");
    rig.cx.simulate_keystrokes("enter");
    assert!(offered(&rig).is_some());
    rig.cx.simulate_keystrokes("escape");
    assert_eq!(offered(&rig), None);
    assert_eq!(text(&rig, &state), written);
    rig.cx.simulate_keystrokes(UNDO);
    assert_eq!(text(&rig, &state), class.replacen('|', "", 1), "one undo step, and the editor has the keyboard");
}

/// Only the question is tested: Share uploads to the real service.
#[gpui_kit::test]
fn the_go_playground_asks_before_it_uploads(cx: &mut TestAppContext) {
    let (mut rig, state) = editor(cx, "a.go", "|package main\n\nfunc main() {}\n");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let body = |rig: &Rig| overlay.read_with(&rig.cx, |o, _| o.body().map(str::to_owned));
    rig.cx.dispatch_action(ide_gpui::goplayground::OpenInGoPlayground);
    rig.cx.run_until_parked();
    let file = "'a.go' will be uploaded to go.dev/play. Anyone with the link can read it.";
    assert_eq!(body(&rig).as_deref(), Some(file));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert_eq!(rig.cx.opened_url(), None);

    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(0..7, cx);
        s.focus(window, cx);
    });
    rig.cx.dispatch_action(ide_gpui::goplayground::OpenInGoPlayground);
    rig.cx.run_until_parked();
    let selection = "The selected code will be uploaded to go.dev/play. Anyone with the link can read it.";
    assert_eq!(body(&rig).as_deref(), Some(selection));
}

const MANIFEST: &str = "[package]\nname = \"app\"\n\n[features]\ntls = []\n\n[dependencies]\nserde = \"1\"\n";

#[gpui_kit::test]
fn a_cargo_dependency_expands_to_a_table_and_back(cx: &mut TestAppContext) {
    let expanded = MANIFEST.replace("\"1\"", "{ version = \"1\" }");
    let marked = MANIFEST.replace("serde", "se|rde");
    assert_eq!(rewritten(cx, "Cargo.toml", &marked, "Expand dependency specification"), expanded);
    let marked = expanded.replace("serde", "se|rde");
    assert_eq!(rewritten(cx, "Cargo.toml", &marked, "Simplify dependency specification"), MANIFEST);
}

/// The gutter checkbox and the context action share the setting of the Cargo tool window.
#[gpui_kit::test]
fn a_cargo_feature_is_turned_on_beside_its_line(cx: &mut TestAppContext) {
    let (mut rig, state) = editor(cx, "Cargo.toml", &MANIFEST.replace("tls", "t|ls"));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let feature = |v: &ide_gpui::editor::DocView| v.decor.marks.feature_at(4);
    assert_eq!(view.read_with(&rig.cx, |v, _| feature(v)), Some(("app/tls".into(), false)));
    choose(&mut rig, &state, "Enable feature 'tls'");
    let v = view.clone();
    rig.until("the feature to be on", |cx| v.read_with(cx, |v, _| feature(v).is_some_and(|(_, on)| on)));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    assert_eq!(backend.effective().languages.rust.features, ["app/tls"]);
    view.update(&mut rig.cx, |v, cx| assert!(ide_gpui::decor::icon_click(v, 4, 0, cx)));
    rig.until("the feature to be off", |cx| v.read_with(cx, |v, _| feature(v).is_some_and(|(_, on)| !on)));
}

/// F1 in Python shows the statement that imports the name, with a button that copies it; Shift+F1 opens its web page.
#[gpui_kit::test]
fn python_documentation_has_the_import_and_the_web_page(cx: &mut TestAppContext) {
    let text = "def total(x):\n    pass\n\ntotal(1) #//def 0:4\nprint(1)\n";
    let (mut rig, _) = rig_fake_with(cx, &[("shop.py", text.as_bytes())], |root| {
        let fake = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/fake_ls.py");
        let dir = root.join(".openidea");
        std::fs::create_dir_all(&dir).unwrap();
        let server = format!(
            "[languageServers.basedpyright]\ncommand = \"python3\"\nargs = [{}]\n",
            toml_str(fake.to_string_lossy())
        );
        std::fs::write(dir.join("settings.toml"), server).unwrap();
    });
    let state = open(&mut rig, "shop.py", text.find("total(1)").unwrap() + 2);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.simulate_keystrokes("f1");
    let v = view.clone();
    rig.until("the import", |cx| v.read_with(cx, |v, _| v.quick_doc_import().is_some()));
    assert_eq!(
        view.read_with(&rig.cx, |v, _| v.quick_doc_import().map(str::to_owned)).unwrap(),
        "from shop import total"
    );
    let shown = view.read_with(&rig.cx, |v, _| v.quick_doc()).unwrap().1;
    assert!(shown.contains("#### Parameters\n\n- `x`: the [`int`](<https://docs.python.org"), "{shown}");
    rig.cx.run_until_parked();
    let copy = rig.cx.debug_bounds("quick-doc-copy-import").expect("the copy button").center();
    rig.cx.simulate_click(copy, gpui_kit::Modifiers::none());
    let copied = rig.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("from shop import total"));

    rig.cx.simulate_keystrokes("escape");
    let print = text.find("print").unwrap();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(print..print, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_keystrokes("shift-f1");
    rig.until("the page", |cx| cx.opened_url().is_some());
    assert_eq!(rig.cx.opened_url().unwrap(), "https://docs.python.org/3/library/functions.html#print");
}

#[gpui_kit::test]
fn csharp_types_nothing_uses_are_greyed_out(cx: &mut TestAppContext) {
    let text = "class Used {} //refs Main.cs:0:8\nclass Lonely {}\nclass Named {}\n";
    let config = b"{ \"type\": \"Named\" }\n";
    let (mut rig, log) = rig_fake_with(cx, &[("Types.cs", text.as_bytes()), ("app.json", config)], |root| {
        let fake = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/common/fake_ls.py");
        let log = root.parent().unwrap().join("fake_ls.log");
        let server = format!(
            "[languageServers.roslyn-language-server]\ncommand = \"python3\"\nargs = [{}]\nenv = {{ FAKE_LS_LOG = {} }}\n",
            toml_str(fake.to_string_lossy()),
            toml_str(log.to_string_lossy()),
        );
        std::fs::create_dir_all(root.join(".openidea")).unwrap();
        std::fs::write(root.join(".openidea/settings.toml"), server).unwrap();
    });
    std::fs::write(log.with_extension("log.refs_empty"), "").unwrap();
    open(&mut rig, "Types.cs", 0);
    let path = rig.project().join("Types.cs");
    let ws = rig.ws.clone();
    let unused = move |cx: &gpui_kit::App| {
        let items = ws.read(cx).intel().read(cx).diagnostics_for(&path);
        let unused = items.iter().filter(|d| d.unnecessary);
        unused.map(|d| (d.message.clone(), d.range.start.line)).collect::<Vec<_>>()
    };
    let u = unused.clone();
    rig.until_clocked("the unused type", |cx| !cx.update(|_, cx| u(cx)).is_empty());
    let found = rig.cx.update(|_, cx| unused(cx));
    assert_eq!(found, [("Class 'Lonely' is never used".to_owned(), 1)]);
}

/// Alt+Enter on a string asks for its language and writes the comment; then the same menu takes it away.
#[gpui_kit::test]
fn a_language_is_injected_from_the_list_and_removed(cx: &mut TestAppContext) {
    let source = "class A {\n  String q = \"sel|ect 1\";\n}\n";
    let plain = source.replacen('|', "", 1);
    let (mut rig, state) = editor(cx, "A.java", source);
    choose(&mut rig, &state, "Inject language…");
    rig.cx.simulate_input("yaml");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), format!("class A {{\n  // language=YAML\n{}", &plain[10..]));
    let caret = state.read_with(&rig.cx, |s, _| s.cursor());
    assert!(text(&rig, &state)[..caret].ends_with("\"sel"), "the caret stays in the string");
    rig.cx.simulate_keystrokes(UNDO);
    assert_eq!(text(&rig, &state), plain, "one undo step");
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-shift-z" } else { "ctrl-y" });

    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    choose(&mut rig, &state, "Uninject language");
    assert_eq!(text(&rig, &state), plain);
}

/// The id after `language=` completes from the known languages.
#[gpui_kit::test]
fn the_language_of_a_comment_completes(cx: &mut TestAppContext) {
    let (mut rig, state) = editor(cx, "a.py", "# language=|\nq = \"\"\n");
    rig.cx.simulate_input("ya");
    let s = state.clone();
    rig.until("the languages", |cx| s.read_with(cx, |s, _| s.completion_menu_state().open));
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(text(&rig, &state), "# language=YAML\nq = \"\"\n");
}

/// Create Link's shortcut in a Markdown file; where no link can go it stays Toggle Case.
#[gpui_kit::test]
fn create_link_uses_the_url_in_the_clipboard(cx: &mut TestAppContext) {
    let keys = if cfg!(target_os = "macos") { "cmd-shift-u" } else { "ctrl-shift-u" };
    let (mut rig, state) = editor(cx, "a.md", "see |docs\n\n```\ncode\n```\n");
    rig.cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("https://a.b/c".into()));
    let select = |rig: &mut Rig, range: std::ops::Range<usize>| {
        state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(range, cx));
    };
    select(&mut rig, 4..8);
    rig.cx.simulate_keystrokes(keys);
    assert_eq!(text(&rig, &state), "see [docs](https://a.b/c)\n\n```\ncode\n```\n");
    assert_eq!(state.read_with(&rig.cx, |s, _| s.selected_range()), 11..24, "the address is selected");
    rig.cx.simulate_keystrokes(UNDO);
    assert_eq!(text(&rig, &state), "see docs\n\n```\ncode\n```\n", "one undo step");
    select(&mut rig, 14..18);
    rig.cx.simulate_keystrokes(keys);
    assert_eq!(text(&rig, &state), "see docs\n\n```\nCODE\n```\n");
}

/// Tools › Export Markdown File to HTML… saves the text of the editor, not that of the disk.
#[gpui_kit::test]
fn a_markdown_file_is_exported_as_a_page(cx: &mut TestAppContext) {
    let (mut rig, state) = editor(cx, "guide.md", "|# Guide\n\n![](gone.png)\n");
    rig.cx.simulate_input("unsaved\n\n");
    rig.cx.simulate_keystrokes("escape");
    assert!(text(&rig, &state).starts_with("unsaved"));
    rig.cx.dispatch_action(ide_gpui::mdexport::ExportMarkdown);
    rig.cx.run_until_parked();
    assert!(rig.cx.did_prompt_for_new_path());
    let target = rig.project().join("guide.html");
    rig.cx.simulate_new_path_selection(|_| Some(target.clone()));
    rig.until("the page", |_| std::fs::read_to_string(&target).is_ok_and(|t| t.ends_with("</html>\n")));
    let html = std::fs::read_to_string(&target).unwrap();
    assert!(html.contains("<p>unsaved</p>") && html.contains("<h1 id=\"guide\">Guide</h1>"), "{html}");
}
