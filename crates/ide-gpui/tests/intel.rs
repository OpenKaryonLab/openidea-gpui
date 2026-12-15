//! Code intelligence, search and quick open against a real host in a temp directory.

use gpui_kit::component::input::{GoToDefinition, Position};
use gpui_kit::{AppContext as _, Entity, Focusable as _, TestAppContext, VisualTestContext, WindowOptions};
use ide_core::{Diagnostic, IdeEvent, Pos, Range, Severity};
use ide_gpui::backend::{Backend, BackendEvent, Dirs};
use ide_gpui::lsp::IntelEvent;
use ide_gpui::quick::{Mode, QuickOpen};
use ide_gpui::search::SearchPanel;
use ide_gpui::workspace::{PrevTab, Workspace};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

type Opened = Rc<RefCell<Vec<(PathBuf, Option<Pos>)>>>;

struct Rig {
    _dir: tempfile::TempDir,
    project: PathBuf,
    ws: Entity<Workspace>,
    cx: VisualTestContext,
}

impl Rig {
    fn project(&self) -> PathBuf {
        self.project.clone()
    }

    fn until_for(&mut self, secs: u64, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
        let end = Instant::now() + Duration::from_secs(secs);
        while !done(&mut self.cx) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn until(&mut self, what: &str, done: impl FnMut(&mut VisualTestContext) -> bool) {
        self.until_for(20, what, done);
    }

    fn open(&mut self, file: &Path, tabs: usize) {
        let file = file.to_path_buf();
        self.cx.update(|window, cx| self.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        let ws = self.ws.clone();
        self.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == tabs));
    }

    fn view(&self) -> Entity<ide_gpui::editor::DocView> {
        self.ws.read_with(&self.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
    }

    fn focused(&mut self) -> bool {
        let state = self.view().read_with(&self.cx, |v, _| v.state.clone());
        self.cx.update(|window, cx| state.read(cx).focus_handle(cx).is_focused(window))
    }

    fn events(&mut self) -> Opened {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sink = seen.clone();
        let intel = self.ws.read_with(&self.cx, |w, _| w.intel().clone());
        self.cx.update(|_, cx| {
            cx.subscribe(&intel, move |_, event: &IntelEvent, _| {
                if let IntelEvent::Open(path, pos) = event {
                    sink.borrow_mut().push((path.clone(), *pos));
                }
            })
            .detach()
        });
        seen
    }
}

fn rig(cx: &mut TestAppContext, files: &[(&str, &str)]) -> Rig {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    for (name, text) in files {
        std::fs::create_dir_all(project.join(name).parent().unwrap()).unwrap();
        std::fs::write(project.join(name), text).unwrap();
    }
    // The host reports canonical paths (/private/var on macOS), on Windows without the `\\?\` prefix.
    let start_dir = dunce::canonicalize(&project).unwrap();
    let (base, start) = (dir.path().to_path_buf(), project.clone());
    ide_gpui::trust::record_restricted(&Dirs::under(&base).data, &project);
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(start), window, cx))
        })
        .unwrap()
    });
    let mut rig = Rig { project: start_dir, _dir: dir, ws, cx: VisualTestContext::from_window(handle, cx) };
    let ws = rig.ws.clone();
    rig.until("the project", move |cx| ws.read_with(cx, |w, _| w.project().is_some()));
    rig
}

#[gpui_kit::test]
fn opening_and_switching_tabs_focus_the_editor(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "A"), ("b.txt", "B")]);
    let a = rig.project().join("a.txt");
    rig.open(&a, 1);
    rig.cx.run_until_parked();
    assert!(rig.focused());
    let b = rig.project().join("b.txt");
    rig.open(&b, 2);
    rig.cx.run_until_parked();
    assert!(rig.focused());
    // Move the focus away, then switch tabs: the caret goes back to the editor.
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|window, cx| window.focus(&tree.read(cx).focus_handle(cx), cx));
    assert!(!rig.focused());
    rig.cx.dispatch_action(PrevTab);
    rig.cx.run_until_parked();
    assert!(rig.focused());
}

fn fake_diagnostic(rig: &mut Rig, path: &Path, start: Pos, end: Pos) {
    fake_from(rig, path, start, end, "test", Severity::Error);
}

fn fake_from(rig: &mut Rig, path: &Path, start: Pos, end: Pos, source: &str, severity: Severity) {
    let item = Diagnostic {
        range: Range::new(start, end),
        severity,
        message: "bad".into(),
        source: None,
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event = IdeEvent::Diagnostics { path: path.to_path_buf().into(), source: source.into(), items: vec![item] };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn diagnostics_reach_the_editor_and_follow_edits(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "let x = bad;\n")]);
    let file = rig.project().join("a.txt");
    rig.open(&file, 1);
    fake_diagnostic(&mut rig, &file, Pos::new(0, 8), Pos::new(0, 11));
    let view = rig.view();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.diagnostics_shown(cx)), 1);
    let (errors, _) = rig.ws.read_with(&rig.cx, |w, cx| w.intel().read(cx).counts());
    assert_eq!(errors, 1);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let range =
        |rig: &Rig| state.read_with(&rig.cx, |s, _| s.diagnostics().unwrap().iter().next().map(|d| d.range.clone()));
    assert_eq!(range(&rig), Some(8..11));
    // Typing in front moves the squiggle with the text; it is not lost with the editor's own reset.
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(Position::new(0, 0), window, cx);
        s.insert("\u{1F600} ".to_owned(), window, cx);
    });
    rig.cx.run_until_parked();
    assert_eq!(range(&rig), Some(13..16));
    assert_eq!(state.read_with(&rig.cx, |s, _| s.text().to_string()), "\u{1F600} let x = bad;\n");
}

#[gpui_kit::test]
fn the_same_warning_from_the_build_and_the_server_counts_once(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "let x = bad;\n")]);
    let file = rig.project().join("a.txt");
    for source in ["build", "rust-analyzer"] {
        fake_from(&mut rig, &file, Pos::new(0, 8), Pos::new(0, 11), source, Severity::Warning);
    }
    let (intel, shown) = rig.ws.read_with(&rig.cx, |w, cx| {
        let i = w.intel().read(cx);
        (i.counts(), i.diagnostics_for(&file).len())
    });
    assert_eq!((intel, shown), ((0, 1), 1));
}

#[gpui_kit::test]
fn search_streams_highlights_and_replaces(cx: &mut TestAppContext) {
    let mut rig = rig(
        cx,
        &[("a.txt", "one needle\n\u{1F600} needle needle\n"), ("sub/b.txt", "needle\nhay\n"), ("c.md", "needle\n")],
    );
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let (backend, intel) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone()));
    let panel = rig.cx.update(|window, cx| cx.new(|cx| SearchPanel::new(overlay.clone(), backend, intel, window, cx)));
    let type_in = |rig: &mut Rig, input: Entity<gpui_kit::component::input::InputState>, text: &str| {
        let text = text.to_owned();
        rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value(text, window, cx)));
    };
    let query = panel.read_with(&rig.cx, |p, _| p.query_input().clone());
    type_in(&mut rig, query, "needle");
    let include = panel.read_with(&rig.cx, |p, _| p.include_input().clone());
    type_in(&mut rig, include, "*.txt");
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.start(window, cx)));
    let p = panel.clone();
    rig.until("the results", move |cx| p.read_with(cx, |p, _| !p.is_running() && !p.groups().is_empty()));
    let found = panel.read_with(&rig.cx, |p, _| {
        let mut files: Vec<_> = p
            .groups()
            .iter()
            .map(|g| (g.rel.clone(), g.hits.iter().map(|h| (h.line, h.ranges.clone())).collect::<Vec<_>>()))
            .collect();
        files.sort();
        files
    });
    assert_eq!(
        found,
        vec![
            ("a.txt".to_owned(), vec![(0, vec![(4, 10)]), (1, vec![(3, 9), (10, 16)])]),
            ("sub/b.txt".to_owned(), vec![(0, vec![(0, 6)])]),
        ]
    );
    assert!(panel.read_with(&rig.cx, |p, _| p.status().contains("4 in 2 files")));

    let opened = rig.events();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.open_selected(cx)));
    assert_eq!(opened.borrow().len(), 1);
    assert_eq!(opened.borrow()[0].1, Some(Pos::new(0, 4)));

    // Replace asks first, with the count; nothing changes until it is confirmed.
    let with = panel.read_with(&rig.cx, |p, _| p.replace_input().clone());
    type_in(&mut rig, with, "pin");
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.replace_all(window, cx)));
    let prompt = rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).title().map(str::to_owned));
    assert_eq!(prompt.as_deref(), Some("Replace in files?"));
    assert_eq!(std::fs::read_to_string(rig.project().join("sub/b.txt")).unwrap(), "needle\nhay\n");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.trust_project(cx)));
    let ws = rig.ws.clone();
    rig.until("trust", move |cx| ws.read_with(cx, |w, _| w.project().unwrap().trusted));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Replace", window, cx)));
    let file = rig.project().join("sub/b.txt");
    rig.until("the replacement", move |_| std::fs::read_to_string(&file).unwrap() == "pin\nhay\n");
    assert_eq!(std::fs::read_to_string(rig.project().join("c.md")).unwrap(), "needle\n");
    assert_eq!(std::fs::read_to_string(rig.project().join("a.txt")).unwrap(), "one pin\n\u{1F600} pin pin\n");
}

#[gpui_kit::test]
fn a_new_search_cancels_the_old_one_and_the_list_is_capped(cx: &mut TestAppContext) {
    let big: String = "x\n".repeat(3000);
    let mut rig = rig(cx, &[("big.txt", &big)]);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let (backend, intel) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone()));
    let panel = rig.cx.update(|window, cx| cx.new(|cx| SearchPanel::new(overlay, backend, intel, window, cx)));
    let query = panel.read_with(&rig.cx, |p, _| p.query_input().clone());
    rig.cx.update(|window, cx| query.update(cx, |s, cx| s.set_value("x", window, cx)));
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.start(window, cx)));
    rig.cx.update(|window, cx| query.update(cx, |s, cx| s.set_value("nothing-here", window, cx)));
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.start(window, cx)));
    let p = panel.clone();
    rig.until("the second search", move |cx| p.read_with(cx, |p, _| !p.is_running()));
    assert!(panel.read_with(&rig.cx, |p, _| p.groups().is_empty()));

    rig.cx.update(|window, cx| query.update(cx, |s, cx| s.set_value("x", window, cx)));
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.start(window, cx)));
    let p = panel.clone();
    rig.until("the capped search", move |cx| p.read_with(cx, |p, _| !p.is_running() && p.limit_hit()));
    let status = panel.read_with(&rig.cx, |p, _| p.status());
    assert!(status.contains("only the first 1000"), "{status}");
}

#[gpui_kit::test]
fn quick_open_finds_files_symbols_and_lines(cx: &mut TestAppContext) {
    let mut rig =
        rig(cx, &[("src/main.rs", "fn main() {}\nstruct Widget;\n"), ("src/util.rs", "pub fn helper() {}\n")]);
    let (backend, intel) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone()));
    let quick = rig.cx.update(|window, cx| cx.new(|cx| QuickOpen::new(backend, intel, window, cx)));
    let opened = rig.events();
    let main = rig.project().join("src/main.rs");

    rig.cx.update(|window, cx| quick.update(cx, |q, cx| q.show(Mode::Files, None, window, cx)));
    let input = quick.read_with(&rig.cx, |q, _| q.input().clone());
    rig.cx.update(|window, cx| {
        input.update(cx, |s, cx| s.set_value("main.rs:2", window, cx));
        quick.update(cx, |q, cx| q.refresh(window, cx));
    });
    let q = quick.clone();
    rig.until_for(60, "the file", move |cx| q.read_with(cx, |q, _| !q.items().is_empty()));
    assert_eq!(quick.read_with(&rig.cx, |q, _| q.items()[0].path.clone()), main);
    rig.cx.update(|window, cx| quick.update(cx, |q, cx| q.choose(0, window, cx)));
    assert_eq!(opened.borrow().last(), Some(&(main.clone(), Some(Pos::new(1, 0)))));
    assert!(!quick.read_with(&rig.cx, |q, _| q.is_open()));

    rig.cx.update(|window, cx| quick.update(cx, |q, cx| q.show(Mode::Line, Some(main.clone()), window, cx)));
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value("2:3", window, cx)));
    rig.cx.update(|window, cx| quick.update(cx, |q, cx| q.choose(0, window, cx)));
    assert_eq!(opened.borrow().last(), Some(&(main.clone(), Some(Pos::new(1, 2)))));

    rig.cx.update(|window, cx| quick.update(cx, |q, cx| q.show(Mode::Symbols, None, window, cx)));
    rig.cx.update(|window, cx| {
        input.update(cx, |s, cx| s.set_value("Widget", window, cx));
        quick.update(cx, |q, cx| q.refresh(window, cx));
    });
    let q = quick.clone();
    rig.until_for(60, "the symbol", move |cx| q.read_with(cx, |q, _| q.items().iter().any(|i| i.label == "Widget")));
}

fn rust_analyzer_present() -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join("rust-analyzer").is_file()))
}

#[gpui_kit::test]
fn rust_analyzer_drives_diagnostics_completion_and_definition(cx: &mut TestAppContext) {
    if !rust_analyzer_present() {
        println!("skipped: rust-analyzer is not on PATH");
        return;
    }
    let main = "mod shapes;\nuse shapes::Point;\n\nfn main() {\n    let p = Point { alpha: 1 };\n    let n: i32 = \"text\";\n    p.al\n}\n";
    let shapes = "pub struct Point {\n    pub alpha: i32,\n}\n";
    let manifest = "[package]\nname = \"tiny\"\nversion = \"0.1.0\"\nedition = \"2021\"\n";
    let mut rig = rig(cx, &[("Cargo.toml", manifest), ("src/main.rs", main), ("src/shapes.rs", shapes)]);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.trust_project(cx)));
    let ws = rig.ws.clone();
    rig.until("trust", move |cx| ws.read_with(cx, |w, _| w.project().unwrap().trusted));
    let file = rig.project().join("src/main.rs");
    rig.open(&file, 1);
    let view = rig.view();

    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let (i, f) = (intel.clone(), file.clone());
    let mut last = String::new();
    rig.until_for(180, "the type error", move |cx| {
        let now = i.read_with(cx, |i, _| format!("{} / {:?}", i.status_text(), i.files().len()));
        if now != last {
            println!("intel: {now}");
            last = now;
        }
        i.read_with(cx, |i, _| {
            i.diagnostics_for(&f).iter().any(|d| d.severity == Severity::Error && d.message.contains("mismatched"))
        })
    });
    assert!(view.read_with(&rig.cx, |v, cx| v.diagnostics_shown(cx)) > 0);
    assert!(rig.cx.update(|_, cx| intel.read(cx).status_text()).contains("rust-analyzer"));

    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let end = state.read_with(&rig.cx, |s, _| s.text().to_string().find("p.al").unwrap() + 4);
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(end..end, cx);
        s.focus(window, cx);
    });
    let end_at = end;
    let state2 = state.clone();
    let (mut asked, mut found) = (Instant::now() - Duration::from_secs(60), 0);
    rig.until_for(120, "the completion", move |cx| {
        if asked.elapsed() > Duration::from_secs(8) {
            state.update_in(cx, |s, window, cx| {
                s.dismiss_lsp_overlays(cx);
                s.show_completions(window, cx)
            });
            asked = Instant::now();
        }
        let n = state.read_with(cx, |s, _| s.completion_menu_state().items.len());
        if n != found {
            println!("completion items: {n}");
            found = n;
        }
        state.read_with(cx, |s, _| s.completion_menu_state().items.iter().any(|i| i.label.starts_with("alpha")))
    });
    let state = state2;
    let item = state.read_with(&rig.cx, |s, _| {
        s.completion_menu_state().items.iter().find(|i| i.label.starts_with("alpha")).cloned().unwrap()
    });
    state.update_in(&mut rig.cx, |s, window, cx| s.insert_completion(&item, end_at..end_at, window, cx));
    rig.cx.run_until_parked();
    let editor_text = state.read_with(&rig.cx, |s, _| s.text().to_string());
    assert!(editor_text.contains("p.alpha\n"), "{editor_text}");
    let at = editor_text.find("Point {").unwrap() + 1;
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let host = backend.host.clone();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rig.until("the backend text", move |_| {
        let snapshot = runtime.block_on(ide_host::ops::doc::doc_snapshot(&host, &backend.window, doc));
        snapshot.is_ok_and(|i| i.text == editor_text)
    });

    // Go to definition of `Point` in `use shapes::Point;` crosses into shapes.rs.
    let opened = rig.events();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(at..at, cx);
        s.focus(window, cx);
    });
    let want = rig.project().join("src/shapes.rs");
    let o = opened.clone();
    rig.until_for(60, "the definition", move |cx| {
        cx.dispatch_action(GoToDefinition);
        std::thread::sleep(Duration::from_millis(300));
        o.borrow().iter().any(|(p, _)| *p == want)
    });
}

#[gpui_kit::test]
fn rust_analyzer_hints_and_ranked_completion_for_a_file_opened_before_the_server_is_ready(cx: &mut TestAppContext) {
    if !rust_analyzer_present() {
        println!("skipped: rust-analyzer is not on PATH");
        return;
    }
    let main = "mod shapes;\nuse shapes::Point;\n\nfn main() {\n    let mut total = 0;\n    for i in 0..5 {\n        let p = Point { alpha: i, beta: i * 2 };\n        total += p.sum();\n    }\n}\n\nfn helper() -> i32 {\n    42\n}\n";
    let shapes = "#[derive(Debug)]\npub struct Point {\n    pub alpha: i32,\n    pub beta: i32,\n}\n\nimpl Point {\n    pub fn sum(&self) -> i32 {\n        self.alpha + self.beta\n    }\n}\n";
    let manifest = "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n";
    let mut rig = rig(cx, &[("Cargo.toml", manifest), ("src/main.rs", main), ("src/shapes.rs", shapes)]);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.trust_project(cx)));
    let ws = rig.ws.clone();
    rig.until("trust", move |cx| ws.read_with(cx, |w, _| w.project().unwrap().trusted));
    let file = rig.project().join("src/main.rs");
    rig.open(&file, 1);
    let state = rig.view().read_with(&rig.cx, |v, _| v.state.clone());
    let s = state.clone();
    let mut last = 0;
    rig.until_for(240, "the inlay hints", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        let n = s.read_with(cx, |s, _| s.inlay_hints().len());
        if n != last {
            println!("inlay hints: {n}");
            last = n;
        }
        n >= 3
    });

    let end = state.read_with(&rig.cx, |s, _| s.text().len());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(end..end, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_input("fn extra() { let q = hel");
    let ok = |l: &[String]| l.first().is_some_and(|f| f.starts_with("helper")) && !l.iter().any(|i| i == "None");
    let mut asked = Instant::now();
    let s = state.clone();
    let mut now = Vec::new();
    rig.until_for(120, "helper first", |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        now = s.read_with(cx, |s, _| s.completion_menu_state().items.iter().map(|i| i.label.clone()).collect());
        if ok(&now) {
            return true;
        }
        if asked.elapsed() > Duration::from_secs(8) {
            s.update_in(cx, |s, window, cx| {
                s.dismiss_lsp_overlays(cx);
                s.show_completions(window, cx)
            });
            asked = Instant::now();
        }
        false
    });
    assert!(ok(&now), "{now:?}");
    rig.cx.simulate_input("p");
    let s = state.clone();
    rig.until_for(60, "helper first after p", |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        let l: Vec<String> =
            s.read_with(cx, |s, _| s.completion_menu_state().items.iter().map(|i| i.label.clone()).collect());
        ok(&l) && s.read_with(cx, |s, _| s.completion_menu_state().query.ends_with("help"))
    });
}
