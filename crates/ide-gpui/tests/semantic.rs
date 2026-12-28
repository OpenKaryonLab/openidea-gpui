//! Semantic colours keep their place while the text is edited; the token inspector reads the answers they got.

mod common;

use common::rig_fake;
use gpui_kit::component::input::Position;
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::editor::DocView;
use ide_gpui::tokeninfo::{Applied, InspectSemanticToken, Name, Outcome, Source};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

#[gpui_kit::test]
fn semantic_colours_move_with_the_keys(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let x = 1;\nlet y = 2;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let columns = |rig: &common::Rig| -> Vec<(u32, u32, u32)> {
        state.read_with(&rig.cx, |s, _| {
            s.lsp()
                .semantic_tokens_cache()
                .iter()
                .map(|(r, _)| (r.start.line, r.start.character, r.end.character))
                .collect()
        })
    };
    let s = state.clone();
    rig.until_clocked("the tokens", move |cx| s.read_with(cx, |s, _| s.lsp().semantic_tokens_cache().len() == 2));
    assert_eq!(columns(&rig), vec![(0, 0, 3), (1, 0, 3)]);

    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(Position::new(0, 0), window, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_keystrokes("z z");
    assert_eq!(columns(&rig), vec![(0, 2, 5), (1, 0, 3)]);
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(columns(&rig), vec![(1, 0, 3), (2, 0, 3)]);
}

/// gopls refuses the tokens of a whole file over 100 KB: the lines on screen are asked for instead.
#[gpui_kit::test]
fn a_file_too_large_for_the_server_is_coloured_as_its_lines_come_into_view(cx: &mut TestAppContext) {
    let text = format!("// too large\n{}", "let x = 1;\n".repeat(2000));
    let (mut rig, _) = rig_fake(cx, &[("a.fk", text.as_bytes())]);
    let view = open_file(&mut rig, "a.fk", 1);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let coloured = |cx: &gpui_kit::VisualTestContext, line: u32| {
        state.read_with(cx, |s, _| s.lsp().semantic_tokens_cache().iter().any(|(r, _)| r.start.line == line))
    };
    rig.until_clocked("the first lines", |cx| coloured(cx, 1));
    assert!(!coloured(&rig.cx, 1500), "only what is shown is asked for");
    assert_eq!(rig.asked("textDocument/semanticTokens/range"), 1);

    caret(&mut rig, &view, 1500, 0);
    rig.until_clocked("the lines scrolled to", |cx| coloured(cx, 1500));
    assert!(coloured(&rig.cx, 1), "the first ones keep their colours");
    assert_eq!(rig.asked("textDocument/semanticTokens/full"), 1, "the whole file is not asked for again");
    let asked = rig.asked("textDocument/semanticTokens/range");
    caret(&mut rig, &view, 1501, 0);
    rig.cx.run_until_parked();
    assert_eq!(rig.asked("textDocument/semanticTokens/range"), asked, "nor lines already answered");
}

const SOURCE: &[u8] = b"let x = 1;\n";

fn alt_server(project: &Path) {
    let languages = project.parent().unwrap().join("config/languages");
    let script = common::toml_str(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_ls.py"));
    let log = common::toml_str(project.parent().unwrap().join("fake_ls.log").display().to_string());
    std::fs::write(
        languages.join("alt.toml"),
        format!(
            "id = \"alt\"\nname = \"Alt\"\nextensions = [\"alt\"]\n\n[[language-servers]]\nname = \"alt-ls\"\ncommand = \"python3\"\nargs = [{script}]\nenv = {{ FAKE_LS_LOG = {log}, FAKE_LS_LEGEND = \"variable,keyword\" }}\n"
        ),
    )
    .unwrap();
}

fn open_file(rig: &mut common::Rig, name: &str, tabs: usize) -> Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == tabs));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    view
}

fn caret(rig: &mut common::Rig, view: &Entity<DocView>, line: u32, col: u32) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.set_cursor_position(Position::new(line, col), window, cx));
}

fn outcome(rig: &common::Rig, view: &Entity<DocView>) -> Outcome {
    view.read_with(&rig.cx, |v, cx| v.token_outcome(cx))
}

fn open_panel(rig: &mut common::Rig, view: &Entity<DocView>) {
    rig.cx.dispatch_action(InspectSemanticToken);
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.inspecting_token()));
}

fn token_here(rig: &mut common::Rig, view: &Entity<DocView>) -> ide_gpui::tokeninfo::Found {
    let v = view.clone();
    let mut last = String::new();
    rig.until_clocked("the token", |cx| {
        let now = v.read_with(cx, |v, cx| format!("{:?}", v.token_outcome(cx)));
        if now != last {
            eprintln!("the inspector: {now}");
            last = now;
        }
        v.read_with(cx, |v, cx| matches!(v.token_outcome(cx), Outcome::Token(_)))
    });
    match outcome(rig, view) {
        Outcome::Token(found) => *found,
        other => panic!("no token: {other:?}"),
    }
}

#[gpui_kit::test]
fn the_inspector_explains_the_token_at_the_caret_and_the_action_toggles_it(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", SOURCE)]);
    let view = open_file(&mut rig, "a.fk", 1);
    caret(&mut rig, &view, 0, 1);
    assert!(rig.cx.debug_bounds("token-inspector").is_none());
    open_panel(&mut rig, &view);
    assert!(rig.cx.debug_bounds("token-inspector").is_some());
    let found = token_here(&mut rig, &view);
    assert_eq!(found.text, "let");
    assert_eq!((found.from, found.to), ((1, 1), (1, 4)));
    assert_eq!(found.kind, Name::Legend("keyword".into()));
    assert!(matches!(found.source, Source::Server(Some(_))));
    assert!(matches!(found.applied, Applied::Highlight { name: "keyword", colour: Some(_) }));
    caret(&mut rig, &view, 0, 6);
    assert!(matches!(outcome(&rig, &view), Outcome::NoToken(Some(_))));

    rig.cx.dispatch_action(InspectSemanticToken);
    rig.cx.run_until_parked();
    assert!(!view.read_with(&rig.cx, |v, _| v.inspecting_token()));
    assert!(rig.cx.debug_bounds("token-inspector").is_none());
}

#[gpui_kit::test]
fn the_close_button_and_escape_close_the_inspector(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", SOURCE)]);
    let view = open_file(&mut rig, "a.fk", 1);
    open_panel(&mut rig, &view);
    let close = rig.cx.debug_bounds("token-inspector-close").expect("the close button");
    rig.cx.simulate_click(close.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert!(!view.read_with(&rig.cx, |v, _| v.inspecting_token()));

    open_panel(&mut rig, &view);
    rig.cx.simulate_keystrokes("escape");
    assert!(!view.read_with(&rig.cx, |v, _| v.inspecting_token()));
}

#[gpui_kit::test]
fn escape_in_the_find_bar_leaves_the_inspector_open(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", SOURCE)]);
    let view = open_file(&mut rig, "a.fk", 1);
    open_panel(&mut rig, &view);
    rig.cx.dispatch_action(ide_gpui::find::FindInFile);
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.find.open));
    rig.cx.simulate_keystrokes("escape");
    assert!(!view.read_with(&rig.cx, |v, _| v.find.open));
    assert!(view.read_with(&rig.cx, |v, _| v.inspecting_token()));
    rig.cx.simulate_keystrokes("escape");
    assert!(!view.read_with(&rig.cx, |v, _| v.inspecting_token()));
}

#[gpui_kit::test]
fn the_same_index_is_a_different_type_under_another_servers_legend(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake_with(cx, &[("a.fk", SOURCE), ("b.alt", SOURCE)], alt_server);
    let first = open_file(&mut rig, "a.fk", 1);
    caret(&mut rig, &first, 0, 1);
    open_panel(&mut rig, &first);
    let keyword = token_here(&mut rig, &first);
    assert_eq!(keyword.kind, Name::Legend("keyword".into()));
    assert!(matches!(keyword.applied, Applied::Highlight { name: "keyword", .. }));

    let second = open_file(&mut rig, "b.alt", 2);
    caret(&mut rig, &second, 0, 1);
    open_panel(&mut rig, &second);
    let variable = token_here(&mut rig, &second);
    assert_eq!(variable.kind, Name::Legend("variable".into()));
    assert!(matches!(variable.applied, Applied::Highlight { name: "variable", .. }));
}

#[gpui_kit::test]
fn an_edit_makes_the_inspector_wait_until_the_next_answer(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", SOURCE)]);
    let view = open_file(&mut rig, "a.fk", 1);
    caret(&mut rig, &view, 0, 1);
    open_panel(&mut rig, &view);
    token_here(&mut rig, &view);
    caret(&mut rig, &view, 0, 10);
    rig.cx.simulate_keystrokes("space");
    caret(&mut rig, &view, 0, 1);
    assert_eq!(outcome(&rig, &view), Outcome::Waiting);
    assert_eq!(token_here(&mut rig, &view).text, "let");
}

#[gpui_kit::test]
fn a_file_no_server_serves_says_so(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("notes.txt", b"hello\n")]);
    let view = open_file(&mut rig, "notes.txt", 1);
    open_panel(&mut rig, &view);
    let v = view.clone();
    rig.until_clocked("an answer", move |cx| v.read_with(cx, |v, cx| v.token_outcome(cx) != Outcome::Waiting));
    assert_eq!(outcome(&rig, &view), Outcome::NoServer);
}

fn methods(log: &Path) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for line in std::fs::read_to_string(log).unwrap_or_default().lines() {
        *out.entry(line.split(' ').next().unwrap_or_default().to_owned()).or_default() += 1;
    }
    out
}

/// Until the fake server's log has stayed the same through several rounds of time passing.
fn settle(rig: &mut common::Rig, log: &Path) {
    let (mut seen, mut quiet) = (methods(log), 0);
    rig.until("the server to be quiet", |cx| {
        cx.executor().advance_clock(Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(150));
        let now = methods(log);
        quiet = if now == seen { quiet + 1 } else { 0 };
        seen = now;
        quiet >= 5
    });
}

/// Three edits at the same place, each waited for until the highlighting has asked again.
fn type_rounds(rig: &mut common::Rig, view: &Entity<DocView>, log: &Path) {
    for _ in 0..3 {
        let asked = |log: &Path| methods(log).get("textDocument/semanticTokens/full").copied().unwrap_or(0);
        let before = asked(log);
        caret(rig, view, 0, 10);
        rig.cx.simulate_keystrokes("space");
        let log = log.to_owned();
        rig.until_clocked("the highlighting's request", move |_| asked(&log) > before);
    }
}

fn semantic_requests(log: &Path) -> usize {
    methods(log).get("textDocument/semanticTokens/full").copied().unwrap_or(0)
}

#[gpui_kit::test]
fn the_inspector_asks_the_server_for_nothing(cx: &mut TestAppContext) {
    let (mut rig, log) = rig_fake(cx, &[("a.fk", SOURCE)]);
    let view = open_file(&mut rig, "a.fk", 1);
    token_here_without_panel(&mut rig, &view);
    settle(&mut rig, &log);
    let base = semantic_requests(&log);

    // Opening, showing, moving the caret and closing, with no text change: no request of the highlighting either.
    open_panel(&mut rig, &view);
    token_here(&mut rig, &view);
    for col in [0, 2, 6, 10] {
        caret(&mut rig, &view, 0, col);
        settle(&mut rig, &log);
    }
    rig.cx.dispatch_action(InspectSemanticToken);
    rig.cx.run_until_parked();
    settle(&mut rig, &log);
    assert_eq!(semantic_requests(&log), base);
    assert!(!view.read_with(&rig.cx, |v, _| v.inspecting_token()));
    assert!(rig.cx.debug_bounds("token-inspector").is_none());

    // With the panel open, edits cost the highlighting's one request each.
    open_panel(&mut rig, &view);
    type_rounds(&mut rig, &view, &log);
    settle(&mut rig, &log);
    assert_eq!(semantic_requests(&log), base + 3);
}

fn token_here_without_panel(rig: &mut common::Rig, view: &Entity<DocView>) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until_clocked("the first tokens", move |cx| {
        state.read_with(cx, |s, _| !s.lsp().semantic_tokens_cache().is_empty())
    });
}

#[gpui_kit::test]
fn a_real_rust_analyzer_gives_its_own_type_names(cx: &mut TestAppContext) {
    let installed = std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join("rust-analyzer").is_file()));
    if !installed {
        println!("skipped: rust-analyzer is not on PATH");
        return;
    }
    let manifest: &[u8] = b"[package]\nname = \"tokens\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n";
    let main: &[u8] = b"fn main() {\n    let n = 1;\n    println!(\"{n}\");\n}\n";
    let mut rig = common::rig_with(cx, &[("Cargo.toml", manifest), ("src/main.rs", main)]);
    rig.trust();
    let view = open_file(&mut rig, "src/main.rs", 1);
    caret(&mut rig, &view, 0, 4);
    open_panel(&mut rig, &view);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let mut asked = std::time::Instant::now() - Duration::from_secs(60);
    let v = view.clone();
    rig.until_clocked("the token of rust-analyzer", |cx| {
        if asked.elapsed() > Duration::from_secs(5) {
            state.update_in(cx, |s, window, cx| s.refresh_semantic_tokens(window, cx));
            asked = std::time::Instant::now();
        }
        v.read_with(cx, |v, cx| matches!(v.token_outcome(cx), Outcome::Token(_)))
    });
    let Outcome::Token(found) = outcome(&rig, &view) else { unreachable!() };
    assert_eq!(found.text, "main");
    assert_eq!(found.kind, Name::Legend("function".into()));
    assert!(found.modifiers.contains(&Name::Legend("declaration".into())), "{:?}", found.modifiers);
    assert!(matches!(found.applied, Applied::Highlight { name: "function", .. }));
    assert!(matches!(found.source, Source::Server(Some(_))), "{:?}", found.source);
}

/// No server runs: the query's words have their own colours, not the string's.
#[gpui_kit::test]
fn a_spring_query_is_coloured_as_jpql(cx: &mut TestAppContext) {
    let source = "import org.springframework.data.jpa.repository.Query;\ninterface Repo {\n  @Query(\"select u from User u\")\n  User find();\n}\n";
    let mut rig = common::rig_with(cx, &[("Repo.java", source.as_bytes())]);
    let view = open_file(&mut rig, "Repo.java", 1);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let line = "  @Query(\"";
    rig.until_clocked("the query's keywords", |cx| {
        state.read_with(cx, |s, _| {
            let tokens = s.lsp().semantic_tokens_cache();
            let at = |word: &str| (line.len() + "select u from User u".find(word).unwrap()) as u32;
            let is = |word: &str, kind: &str| {
                tokens.iter().any(|(r, k)| (r.start.line, r.start.character) == (2, at(word)) && k.as_ref() == kind)
            };
            is("select", "keyword") && is("from", "keyword") && is("User", "variable")
        })
    });
}
