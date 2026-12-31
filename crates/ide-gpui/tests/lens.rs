//! Code lens rows above declarations: usages from the fake server, authors from git blame.

mod common;

use common::{Rig, rig_fake, rig_fake_with};
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::editor::DocView;
use ide_gpui::lens::Part;
use ide_gpui::workspace::ToolId;
use std::path::Path;
use std::time::Duration;

fn git(dir: &Path, args: &[&str]) {
    let env = [
        ("GIT_AUTHOR_NAME", "Ann"),
        ("GIT_AUTHOR_EMAIL", "ann@example.com"),
        ("GIT_COMMITTER_NAME", "Ann"),
        ("GIT_COMMITTER_EMAIL", "ann@example.com"),
    ];
    common::git_cli_env(dir, args, &env);
}

fn open(rig: &mut Rig) -> Entity<DocView> {
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

/// The clock runs as fast as the wall clock: a pass waits two seconds of it for the host to take the text.
fn wait(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    rig.until_clocked(what, |cx| {
        cx.update(|window, _| window.refresh());
        done(cx)
    });
}

fn rig_asked(log: &Path) -> usize {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.starts_with("textDocument/references"))
        .count()
}

type Row = (u32, Option<usize>, Option<String>);

fn rows<C: gpui_kit::AppContext>(cx: &C, view: &Entity<DocView>) -> Vec<Row> {
    view.read_with(cx, |v, _| v.lens.rows.borrow().iter().map(|r| (r.anchor, r.usages, r.author.clone())).collect())
}

#[gpui_kit::test]
fn lens_rows_show_usages_and_author_and_a_click_opens_the_usages(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake_with(cx, &[("a.fk", b"fn alpha() {}\n\nfn beta() {}\n")], |project| {
        git(project, &["init", "-q"]);
        git(project, &["add", "."]);
        git(project, &["commit", "-q", "-m", "first"]);
    });
    let view = open(&mut rig);

    let v = view.clone();
    wait(&mut rig, "the lens rows", |cx| rows(cx, &v).len() == 2);
    let found = rows(&rig.cx, &view);
    assert_eq!((found[0].0, found[0].1), (0, Some(1)));
    assert_eq!(found[1].0, 2);
    assert!(found[0].2.as_deref().is_some_and(|a| a.starts_with("Ann ")), "{:?}", found[0].2);

    let v = view.clone();
    wait(&mut rig, "the painted lens", |cx| v.read_with(cx, |v, _| v.lens.hits.borrow().len() == 4));
    let (usages, text) = view.read_with(&rig.cx, |v, cx| {
        let hits = v.lens.hits.borrow();
        (hits[0].bounds, v.state.read(cx).range_to_bounds(&(0..0)).unwrap())
    });
    assert!(usages.bottom() <= text.top() + gpui_kit::px(1.), "the row stands above its declaration");

    let asked = rig.asked("textDocument/references");
    rig.cx.simulate_click(usages.center(), Modifiers::default());
    let ws = rig.ws.clone();
    wait(&mut rig, "the usages", |cx| {
        ws.read_with(cx, |w, _| {
            let (a, b) = w.open_tools();
            a == Some(ToolId::Search) || b == Some(ToolId::Search)
        })
    });
    assert!(rig.asked("textDocument/references") > asked, "the click asks for the usages of the declaration");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn counts_wait_900_ms_after_an_edit_and_cover_only_what_is_in_view(cx: &mut TestAppContext) {
    let text: String = (0..200).map(|i| format!("fn f{i}() {{}}\n")).collect();
    let (mut rig, _) = rig_fake(cx, &[("a.fk", text.as_bytes())]);
    let view = open(&mut rig);
    let v = view.clone();
    wait(&mut rig, "the first pass", |cx| !rows(cx, &v).is_empty());
    let first = rows(&rig.cx, &view).len();
    assert!(first < 100, "{first} rows for 200 declarations");
    assert!(rig.asked("textDocument/references") < 100);

    // The server becoming ready asks for the counts again: that pass is over once nothing is asked for a while.
    let mut asked = 0;
    while asked != rig.asked("textDocument/references") {
        asked = rig.asked("textDocument/references");
        rig.settle(Duration::from_millis(1200));
    }
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(gpui_kit::component::input::Position::new(0, 0), window, cx);
    });
    rig.cx.simulate_keystrokes("x");
    rig.cx.executor().advance_clock(Duration::from_millis(700));
    rig.cx.run_until_parked();
    assert_eq!(rig.asked("textDocument/references"), asked, "nothing is asked before 900 ms");
    let log = rig.dir.path().join("fake_ls.log");
    let count = move || {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with("textDocument/references"))
            .count()
    };
    wait(&mut rig, "the pass after the edit", |_| count() > asked);
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn scrolling_defers_counts_until_the_last_viewport_settles(cx: &mut TestAppContext) {
    let text: String = (0..400).map(|i| format!("fn f{i}() {{}}\n")).collect();
    let (mut rig, _) = rig_fake(cx, &[("a.fk", text.as_bytes())]);
    let view = open(&mut rig);
    wait(&mut rig, "the first counts", |cx| !rows(cx, &view).is_empty());
    let mut before = 0;
    while before != rig.asked("textDocument/references") {
        before = rig.asked("textDocument/references");
        rig.settle(Duration::from_millis(1200));
    }
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    for y in [-2400., -4000., -6400.] {
        state.update_in(&mut rig.cx, |s, _, cx| s.set_scroll_y_f64(y, cx));
        rig.cx.update(|window, cx| window.draw(cx).clear(cx));
        rig.cx.run_until_parked();
        rig.cx.executor().advance_clock(Duration::from_millis(500));
        rig.cx.run_until_parked();
    }
    let last = state.read_with(&rig.cx, |s, _| s.visible_row_range().unwrap());
    assert!(last.start > 100, "{last:?}");
    assert_eq!(rig.asked("textDocument/references"), before);
    wait(&mut rig, "counts for the last viewport", |cx| {
        rows(cx, &view).iter().any(|(row, count, _)| last.contains(&(*row as usize)) && count.is_some())
    });
    assert!(rig.asked("textDocument/references") > before);
}

#[gpui_kit::test]
fn a_lens_scrolled_under_the_top_edge_is_cut_there(cx: &mut TestAppContext) {
    let text: String = (0..60).map(|i| format!("fn f{i}() {{}}\n")).collect();
    let (mut rig, _) = rig_fake(cx, &[("a.fk", text.as_bytes())]);
    let view = open(&mut rig);
    let v = view.clone();
    wait(&mut rig, "the painted lens", |cx| v.read_with(cx, |v, _| !v.lens.hits.borrow().is_empty()));
    let area = view.read_with(&rig.cx, |v, cx| v.state.read(cx).input_bounds());
    for _ in 0..24 {
        rig.cx.simulate_event(gpui_kit::ScrollEvent {
            position: area.center(),
            delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(0.), gpui_kit::px(-5.))),
            ..Default::default()
        });
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        view.read_with(&rig.cx, |v, _| {
            for hit in v.lens.hits.borrow().iter() {
                assert!(hit.bounds.top() >= area.top(), "{:?} above {:?}", hit.bounds, area);
            }
        });
    }
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn the_pinned_lines_painted_in_a_frame_follow_a_scroll_requested_in_it(cx: &mut TestAppContext) {
    let text: String = (0..12)
        .map(|c| format!("class C{c}\n{}", (0..6).map(|f| format!("    fn f{c}_{f}() {{}}\n")).collect::<String>()))
        .collect();
    let (mut rig, _) = rig_fake(cx, &[("a.fk", text.as_bytes())]);
    let view = open(&mut rig);
    let v = view.clone();
    wait(&mut rig, "the lens rows", |cx| !rows(cx, &v).is_empty());
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let painted = |rig: &mut Rig| -> usize {
        ["sticky-number-0", "sticky-number-1"].iter().filter(|s| rig.cx.debug_bounds(s).is_some()).count()
    };
    let mut frames = 0;
    for y in [
        -22. * 5.,
        -22. * 8.,
        -22. * 5.,
        -22. * 8.,
        -22. * 20.,
        -22. * 15.,
        -22. * 20.,
        -22. * 15.,
        -22. * 31.,
        -22. * 33.,
        -22. * 31.,
    ] {
        state.update_in(&mut rig.cx, |s, _, cx| s.set_scroll_y_f64(y, cx));
        rig.cx.update(|window, cx| window.draw(cx).clear(cx));
        let drawn = painted(&mut rig);
        rig.cx.run_until_parked();
        let wanted = view.update(&mut rig.cx, |v, cx| ide_gpui::deco_ui::pinned(v, cx).len());
        assert_eq!(drawn, wanted.min(2), "pinned rows painted at scroll {y}");
        frames += usize::from(drawn > 0);
    }
    assert!(frames >= 4, "scopes were pinned in {frames} frames");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn a_server_becoming_ready_recounts_the_usages(cx: &mut TestAppContext) {
    let (mut rig, log) = rig_fake(cx, &[("a.fk", b"fn alpha() {}\n")]);
    let empty = log.with_extension("log.refs_empty");
    std::fs::write(&empty, "").unwrap();
    let view = open(&mut rig);
    let v = view.clone();
    wait(&mut rig, "the first count", |cx| !rows(cx, &v).is_empty());
    assert_eq!(rows(&rig.cx, &view)[0].1, Some(0), "the server did not know the references yet");

    std::fs::remove_file(&empty).unwrap();
    let before = rig.asked("textDocument/references");
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let ready = ide_core::IdeEvent::LanguageServer {
        server: ide_core::ServerId(7),
        name: "fake-ls".into(),
        label: None,
        status: ide_core::event::ServerStatus::Ready,
        message: None,
    };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(ide_gpui::backend::BackendEvent::Ide(ready))));
    let v = view.clone();
    wait(&mut rig, "the recount", |cx| rows(cx, &v)[0].1 == Some(1));
    assert!(rig.asked("textDocument/references") > before);
}

#[gpui_kit::test]
fn turning_usages_off_takes_the_counts_shown_away(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"fn alpha() {}\n")]);
    let view = open(&mut rig);
    let v = view.clone();
    wait(&mut rig, "the count", |cx| rows(cx, &v).first().is_some_and(|r| r.1 == Some(1)));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::SettingsScope::Global,
        "editor.inlay.codeVisionUsages".into(),
        "false".into(),
    )
    .unwrap();
    let v = view.clone();
    wait(&mut rig, "no counts", |cx| rows(cx, &v).iter().all(|r| r.1.is_none()));
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn an_outline_that_arrives_after_the_first_pass_gets_its_counts(cx: &mut TestAppContext) {
    let (mut rig, log) = rig_fake(cx, &[("a.fk", b"fn alpha() {}\n")]);
    std::fs::write(format!("{}.slow_outline", log.display()), "").unwrap();
    let view = open(&mut rig);
    let v = view.clone();
    wait(&mut rig, "the counts of a late outline", |cx| rows(cx, &v).len() == 1);
    assert_eq!(rows(&rig.cx, &view)[0].1, Some(1));
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn an_unchanged_late_outline_does_not_ask_the_usages_again(cx: &mut TestAppContext) {
    let (mut rig, log) = rig_fake(cx, &[("a.fk", b"fn alpha() {}\n")]);
    let view = open(&mut rig);
    let v = view.clone();
    wait(&mut rig, "the first count", |cx| !rows(cx, &v).is_empty());
    std::fs::write(format!("{}.slow_outline", log.display()), "").unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(gpui_kit::component::input::Position::new(1, 0), window, cx);
    });
    let before = rig.asked("textDocument/references");
    rig.cx.simulate_keystrokes("x");
    wait(&mut rig, "the pass after the edit", |_| rig_asked(&log) > before);
    for _ in 0..40 {
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(rig_asked(&log), before + 1, "the outline of the same declarations starts no second batch");
}

#[gpui_kit::test]
fn a_count_the_server_could_not_give_is_asked_again(cx: &mut TestAppContext) {
    let (mut rig, log) = rig_fake(cx, &[("a.fk", b"fn alpha() {}\n")]);
    std::fs::write(format!("{}.refs_fail", log.display()), "").unwrap();
    let view = open(&mut rig);
    let v = view.clone();
    wait(&mut rig, "the retried count", |cx| rows(cx, &v).len() == 1);
    assert_eq!(rows(&rig.cx, &view)[0].1, Some(1));
    assert!(rig.asked("textDocument/references") >= 2);
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn a_svelte_component_lists_its_usages_from_the_lens_above_it(cx: &mut TestAppContext) {
    let files: [(&str, &[u8]); 2] =
        [("Button.svelte", b"<button>ok</button>\n"), ("App.svelte", b"<Button />\n<p>app</p>\n")];
    let (mut rig, _) = rig_fake_with(cx, &files, |project| {
        // The fake server under the Svelte server's name.
        let languages = project.join("../config/languages");
        let fake = std::fs::read_to_string(languages.join("fake.toml")).unwrap();
        let svelte = fake
            .replace("id = \"fake\"", "id = \"svelte\"")
            .replace("name = \"Fake\"", "name = \"Svelte\"")
            .replace("[\"fk\"]", "[\"svelte\"]")
            .replace("\"fake-ls\"", "\"svelte-language-server\"");
        std::fs::write(languages.join("svelte.toml"), svelte).unwrap();
    });
    let file = rig.project().join("Button.svelte");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let title = "Show component usages";
    wait(&mut rig, "the component's lens", |cx| lens_at(&view, cx, 0, title).is_some());
    let at = lens_at(&view, &rig.cx, 0, title).unwrap();
    rig.cx.simulate_click(at, Modifiers::default());
    let ws = rig.ws.clone();
    wait(&mut rig, "the usages", |cx| {
        ws.read_with(cx, |w, _| {
            let (a, b) = w.open_tools();
            a == Some(ToolId::Search) || b == Some(ToolId::Search)
        })
    });
    assert_eq!(rig.asked("$/getComponentReferences"), 1);
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

const SHAPES: &str = "trait Shape {\n    fn area(&self) -> f64;\n}\n\nstruct Square(f64);\n\nimpl Shape for Square {\n    fn area(&self) -> f64 {\n        self.0 * self.0\n    }\n}\n\nstruct Circle(f64);\n\nimpl Shape for Circle {\n    fn area(&self) -> f64 {\n        3.0 * self.0 * self.0\n    }\n}\n\nfn main() {\n    println!(\"{}\", Square(2.0).area() + Circle(1.0).area());\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        assert_eq!(1 + 1, 2);\n    }\n}\n";

fn server_lenses<C: gpui_kit::AppContext>(cx: &C, view: &Entity<DocView>) -> Vec<(u32, String)> {
    view.read_with(cx, |v, _| {
        v.lens.rows.borrow().iter().flat_map(|r| r.server.iter().map(|l| (l.at.line, l.title.clone()))).collect()
    })
}

/// The painted place of the server lens titled `title` on `line`.
fn lens_at(
    view: &Entity<DocView>,
    cx: &gpui_kit::VisualTestContext,
    line: u32,
    title: &str,
) -> Option<gpui_kit::Point<gpui_kit::Pixels>> {
    view.read_with(cx, |v, _| {
        let rows = v.lens.rows.borrow();
        v.lens.hits.borrow().iter().find_map(|h| {
            let ide_gpui::lens::Part::Server(n) = h.part else { return None };
            let lens = rows.get(h.row)?.server.get(n)?;
            (lens.at.line == line && lens.title == title).then(|| h.bounds.center())
        })
    })
}

#[gpui_kit::test]
fn rust_analyzer_lenses_show_run_debug_and_implementations_and_code_vision_turns_them_off(cx: &mut TestAppContext) {
    let on_path = std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join("rust-analyzer").is_file()));
    if !on_path {
        println!("skipped: rust-analyzer is not on PATH");
        return;
    }
    let manifest: &[u8] = b"[package]\nname = \"shapes\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n";
    let mut rig = common::rig_with(cx, &[("Cargo.toml", manifest), ("src/main.rs", SHAPES.as_bytes())]);
    rig.trust();
    let file = rig.project().join("src/main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();

    let want = [
        (0, "2 implementations"),
        (20, "Run"),
        (20, "Debug"),
        (25, "Run Tests"),
        (25, "Debug"),
        (27, "Run Test"),
        (27, "Debug"),
    ];
    let v = view.clone();
    let mut last = Vec::new();
    wait(&mut rig, "the server's lenses", |cx| {
        let now = server_lenses(cx, &v);
        if now != last {
            println!("server lenses: {now:?}");
            last = now.clone();
        }
        want.iter().all(|(line, title)| now.iter().any(|(l, t)| l == line && t == title))
    });

    // The implementations lens lists both.
    let picked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let p = picked.clone();
    rig.cx.update(|_, cx| {
        cx.subscribe(&intel, move |_, e: &ide_gpui::lsp::IntelEvent, _| {
            if let ide_gpui::lsp::IntelEvent::Pick(title, items) = e {
                p.borrow_mut().push((title.clone(), items.iter().map(|(_, _, pos)| pos.line).collect::<Vec<_>>()));
            }
        })
        .detach()
    });
    let v = view.clone();
    wait(&mut rig, "the painted lenses", |cx| lens_at(&v, cx, 0, "2 implementations").is_some());
    let at = lens_at(&view, &rig.cx, 0, "2 implementations").unwrap();
    rig.cx.simulate_click(at, Modifiers::default());
    wait(&mut rig, "the implementations", |_| !picked.borrow().is_empty());
    let (title, mut lines) = picked.borrow()[0].clone();
    lines.sort();
    assert_eq!((title.as_str(), lines), ("Implementations", vec![6, 14]));

    // Run and Debug start the gutter's configuration of the test.
    let started = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let s = started.clone();
    rig.cx.update(|_, cx| {
        cx.subscribe(&view, move |_, e: &ide_gpui::editor::DocEvent, _| match e {
            ide_gpui::editor::DocEvent::Run(c) => s.borrow_mut().push(("run", c.args.clone())),
            ide_gpui::editor::DocEvent::Debug(c) => s.borrow_mut().push(("debug", c.args.clone())),
            _ => {}
        })
        .detach()
    });
    let test = ["test", "-p", "shapes", "--", "tests::adds", "--exact"].map(String::from).to_vec();
    rig.cx.simulate_keystrokes("escape");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(gpui_kit::component::input::Position::new(29, 0), window, cx);
    });
    let v = view.clone();
    wait(&mut rig, "the test's lenses painted", |cx| lens_at(&v, cx, 27, "Debug").is_some());
    for (title, kind) in [("Run Test", "run"), ("Debug", "debug")] {
        let at = lens_at(&view, &rig.cx, 27, title).expect("the test's lens is painted");
        rig.cx.simulate_click(at, Modifiers::default());
        wait(&mut rig, title, |_| started.borrow().iter().any(|(k, _)| *k == kind));
    }
    let started = started.borrow().clone();
    assert_eq!(started, [("run", test.clone()), ("debug", test)]);

    // View › Code Vision off: the rows go at once, and come back when it is on again.
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_code_vision(cx)));
    let v = view.clone();
    wait(&mut rig, "no lenses", |cx| v.read_with(cx, |v, _| v.lens.rows.borrow().is_empty() && !v.lens.on));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_code_vision(cx)));
    let v = view.clone();
    wait(&mut rig, "the lenses again", |cx| {
        server_lenses(cx, &v).iter().any(|(l, t)| *l == 0 && t == "2 implementations")
    });
}

#[gpui_kit::test]
fn a_class_shows_how_many_extend_it_until_the_part_is_turned_off(cx: &mut TestAppContext) {
    let (mut rig, log) = rig_fake(cx, &[("a.fk", b"class Shape\nclass Square < Shape\nclass Disc < Shape\n")]);
    let view = open(&mut rig);
    let hint = |cx: &mut gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| v.lens.rows.borrow().iter().find_map(|r| r.inheritors.clone()))
    };
    wait(&mut rig, "the hint", |cx| hint(cx).as_deref() == Some("2 inheritors"));
    let picked = |cx: &gpui_kit::VisualTestContext, part| {
        view.read_with(cx, |v, _| v.lens.hits.borrow().iter().find(|h| h.part == part).map(|h| h.bounds.center()))
    };
    wait(&mut rig, "the painted hint", |cx| picked(cx, Part::Inheritors).is_some());
    let at = picked(&rig.cx, Part::Inheritors).unwrap();
    let asked = rig.asked("textDocument/implementation");
    rig.cx.simulate_click(at, Modifiers::default());
    wait(&mut rig, "the implementations", |_| common::asked_in(&log, "textDocument/implementation") > asked);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::SettingsScope::Global,
        "editor.inlay.codeVisionInheritors".into(),
        "false".into(),
    )
    .unwrap();
    wait(&mut rig, "no hint", |cx| hint(cx).is_none());
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}
