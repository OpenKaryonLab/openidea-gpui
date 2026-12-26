//! Several project windows in one process: nothing of one shows in the other, closing and quitting go window by window.

use gpui_kit::component::input::EditorState;
use gpui_kit::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, VisualTestContext, WindowOptions};
use ide_core::event::DebugEvent;
use ide_core::{DebugSessionId, Diagnostic, IdeEvent, Pos, Range, Severity};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::quick::{Mode, QuickOpen};
use ide_gpui::run::Run;
use ide_gpui::term::TermPanel;
use ide_gpui::workspace::{Quit, Save, Workspace};
use ide_run::RunConfig;
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

struct Win {
    handle: AnyWindowHandle,
    ws: Entity<Workspace>,
    cx: VisualTestContext,
    root: PathBuf,
}

struct Two {
    dir: tempfile::TempDir,
    a: Win,
    b: Win,
}

impl Two {
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Two) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !done(self) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            self.a.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Win {
    fn open(&mut self, name: &str) {
        let file = self.root.join(name);
        let before = self.tabs();
        self.cx.update(|window, cx| self.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        for _ in 0..4000 {
            self.cx.run_until_parked();
            if self.tabs() > before {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no tab for {name}");
    }

    fn tabs(&self) -> usize {
        self.ws.read_with(&self.cx, |w, cx| w.editors().read(cx).tabs().len())
    }

    fn editor(&self) -> Entity<EditorState> {
        let view = self.ws.read_with(&self.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
        view.read_with(&self.cx, |v, _| v.state.clone())
    }

    fn type_text(&mut self, text: &str) {
        let state = self.editor();
        self.cx.update(|window, cx| state.update(cx, |s, cx| s.insert(text.to_owned(), window, cx)));
        self.cx.run_until_parked();
    }

    fn text(&self) -> String {
        self.editor().read_with(&self.cx, |s, _| s.text().to_string())
    }

    fn backend(&self) -> Backend {
        self.ws.read_with(&self.cx, |w, _| w.backend().clone())
    }

    fn trust(&mut self) {
        self.cx.update(|_, cx| self.ws.update(cx, |w, cx| w.trust_project(cx)));
        for _ in 0..4000 {
            self.cx.run_until_parked();
            if self.ws.read_with(&self.cx, |w, _| w.project().is_some_and(|p| p.trusted)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("not trusted");
    }

    fn prompt(&self) -> Option<String> {
        let overlay = self.ws.read_with(&self.cx, |w, _| w.overlay().clone());
        overlay.read_with(&self.cx, |o, _| o.title().map(str::to_owned))
    }

    fn answer(&mut self, label: &'static str) {
        let overlay = self.ws.read_with(&self.cx, |w, _| w.overlay().clone());
        self.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
        self.cx.run_until_parked();
    }
}

fn project(dir: &Path, name: &str, only: &str) -> PathBuf {
    let root = dir.join(name);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("same.txt"), format!("{name}\n")).unwrap();
    std::fs::write(root.join(only), "x\n").unwrap();
    dunce::canonicalize(&root).unwrap()
}

fn setup(cx: &mut TestAppContext) -> (tempfile::TempDir, PathBuf, PathBuf) {
    #[cfg(unix)]
    ide_core::process::restore_interrupts();
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (project(dir.path(), "pa", "only_a.txt"), project(dir.path(), "pb", "only_b.txt"));
    let base = dir.path().to_path_buf();
    cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
    });
    (dir, a, b)
}

fn window(cx: &mut TestAppContext, root: &Path) -> Win {
    let start = root.to_path_buf();
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(start), window, cx))
        })
        .unwrap()
    });
    Win { handle, ws, cx: VisualTestContext::from_window(handle, cx), root: root.to_path_buf() }
}

fn two(cx: &mut TestAppContext) -> Two {
    let (dir, pa, pb) = setup(cx);
    let (a, b) = (window(cx, &pa), window(cx, &pb));
    let mut two = Two { dir, a, b };
    two.until("both projects", |t| {
        let loaded = |w: &Win| w.ws.read_with(&w.cx, |w, _| w.project().is_some());
        loaded(&t.a) && loaded(&t.b)
    });
    two
}

fn sh(script: &str) -> RunConfig {
    RunConfig {
        id: "test:sh".into(),
        name: "sh".into(),
        kind: "shell".into(),
        command: "sh".into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

fn alive(pid: &str) -> bool {
    ide_core::process::process_alive(pid.trim().parse().unwrap())
}

#[gpui_kit::test]
fn nothing_of_one_project_shows_in_the_other(cx: &mut TestAppContext) {
    let mut t = two(cx);
    t.a.trust();
    let (fa, fb) = (t.a.root.join("only_a.txt"), t.b.root.join("only_b.txt"));

    // File lists.
    t.until("the trees", |t| {
        let tree = |w: &Win| w.ws.read_with(&w.cx, |w, _| w.tree().clone()).read_with(&w.cx, |t, _| t.visible());
        let (a, b) = (tree(&t.a), tree(&t.b));
        a.iter().any(|n| n.contains("only_a")) && b.iter().any(|n| n.contains("only_b"))
    });
    let tree = |w: &Win| w.ws.read_with(&w.cx, |w, _| w.tree().clone()).read_with(&w.cx, |t, _| t.visible());
    assert!(!tree(&t.a).iter().any(|n| n.contains("only_b")));
    assert!(!tree(&t.b).iter().any(|n| n.contains("only_a")));

    // Diagnostics (and with them the problems list).
    let item = Diagnostic {
        range: Range::new(Pos::new(0, 0), Pos::new(0, 1)),
        severity: Severity::Error,
        message: "bad".into(),
        source: None,
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    t.a.backend().emit(IdeEvent::Diagnostics { path: fa.clone().into(), source: "test".into(), items: vec![item] });
    t.until("the diagnostic", |t| t.a.ws.read_with(&t.a.cx, |w, cx| w.intel().read(cx).counts().0) == 1);
    t.a.cx.run_until_parked();
    assert_eq!(t.b.ws.read_with(&t.b.cx, |w, cx| w.intel().read(cx).counts()), (0, 0));

    // Breakpoints.
    let bps = t.a.ws.read_with(&t.a.cx, |w, _| w.breakpoints().clone());
    t.a.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&fa, 2, cx)));
    assert_eq!(bps.read_with(&t.a.cx, |b, _| b.all().count()), 1);
    assert_eq!(t.b.ws.read_with(&t.b.cx, |w, cx| w.breakpoints().read(cx).all().count()), 0);

    // Git state.
    let git = t.a.ws.read_with(&t.a.cx, |w, cx| w.git(cx));
    t.a.cx.update(|_, cx| git.update(cx, |g, cx| g.init_repository(cx)));
    t.until("the repository", |t| t.a.ws.read_with(&t.a.cx, |w, cx| w.in_repo(cx)));
    assert!(!t.b.ws.read_with(&t.b.cx, |w, cx| w.in_repo(cx)));

    // Recent files of the quick open.
    t.a.open("only_a.txt");
    let quick = |t: &mut Two, b: bool| {
        let (backend, intel) = if b {
            t.b.ws.read_with(&t.b.cx, |w, _| (w.backend().clone(), w.intel().clone()))
        } else {
            t.a.ws.read_with(&t.a.cx, |w, _| (w.backend().clone(), w.intel().clone()))
        };
        let win = if b { &mut t.b } else { &mut t.a };
        let quick = win.cx.update(|window, cx| cx.new(|cx| QuickOpen::new(backend, intel, window, cx)));
        win.cx.update(|window, cx| quick.update(cx, |q, cx| q.show(Mode::Files, None, window, cx)));
        quick
    };
    let (qa, qb) = (quick(&mut t, false), quick(&mut t, true));
    t.until("recent files", |t| qa.read_with(&t.a.cx, |q, _| !q.items().is_empty()));
    assert!(qa.read_with(&t.a.cx, |q, _| q.items().iter().all(|i| i.path == fa)));
    t.a.cx.run_until_parked();
    assert!(qb.read_with(&t.b.cx, |q, _| q.items().is_empty()));

    // Run output.
    let run = |w: &Win| w.ws.read_with(&w.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let run_a: Entity<Run> = run(&t.a);
    t.a.cx.update(|_, cx| run_a.update(cx, |r, cx| r.start(sh("echo from-a"), cx)));
    t.until("the output", |t| {
        run_a.read_with(&t.a.cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains("from-a")))
    });
    assert_eq!(run(&t.b).read_with(&t.b.cx, |r, _| r.tab_count()), 0);

    // Debugger state.
    let session = DebugSessionId::next();
    let backend = t.a.backend();
    backend.emit(IdeEvent::Debug {
        session,
        event: DebugEvent::Started { name: "a".into(), adapter: "x".into(), parent: None },
    });
    backend.emit(IdeEvent::Debug {
        session,
        event: DebugEvent::Output { category: "stdout".into(), output: "hello-a".into() },
    });
    let dbg = |w: &Win| w.ws.read_with(&w.cx, |w, _| w.debugger().clone());
    let (da, db) = (dbg(&t.a), dbg(&t.b));
    t.until("the debug output", |t| da.read_with(&t.a.cx, |d, _| d.console_text().contains("hello-a")));
    assert_eq!(db.read_with(&t.b.cx, |d, _| (d.sessions().len(), d.console_text())), (0, String::new()));
    let _ = fb;
}

#[gpui_kit::test]
fn the_same_relative_file_is_edited_and_saved_independently(cx: &mut TestAppContext) {
    let mut t = two(cx);
    t.a.open("same.txt");
    t.b.open("same.txt");
    t.a.type_text("A:");
    t.b.type_text("B:");
    assert_eq!((t.a.text().as_str(), t.b.text().as_str()), ("A:pa\n", "B:pb\n"));
    t.a.cx.dispatch_action(Save);
    t.b.cx.dispatch_action(Save);
    let (fa, fb) = (t.a.root.join("same.txt"), t.b.root.join("same.txt"));
    t.until("both files", |_| std::fs::read(&fa).unwrap() == b"A:pa\n" && std::fs::read(&fb).unwrap() == b"B:pb\n");
}

#[gpui_kit::test]
fn the_breakpoints_of_both_windows_survive_in_the_file(cx: &mut TestAppContext) {
    let mut t = two(cx);
    let (fa, fb) = (t.a.root.join("same.txt"), t.b.root.join("same.txt"));
    let (ba, bb) = (
        t.a.ws.read_with(&t.a.cx, |w, _| w.breakpoints().clone()),
        t.b.ws.read_with(&t.b.cx, |w, _| w.breakpoints().clone()),
    );
    // Each window loaded the (then empty) file before the other wrote: the write must merge.
    t.until("the projects in the breakpoints", |t| {
        ba.read_with(&t.a.cx, |_, _| true) && {
            t.a.cx.run_until_parked();
            true
        }
    });
    t.a.cx.update(|_, cx| ba.update(cx, |b, cx| b.toggle(&fa, 0, cx)));
    t.b.cx.update(|_, cx| bb.update(cx, |b, cx| b.toggle(&fb, 0, cx)));
    t.a.cx.update(|_, cx| ba.update(cx, |b, cx| b.toggle(&fa, 1, cx)));
    let store = t.dir.path().join("config/breakpoints.json");
    let lines = |root: &Path, file: &Path| -> Vec<u32> {
        ide_gpui::breakpoints::load(&store, root)
            .get(file)
            .map(|l| l.iter().map(|b| b.line).collect())
            .unwrap_or_default()
    };
    assert_eq!(lines(&t.a.root, &fa), [0, 1]);
    assert_eq!(lines(&t.b.root, &fb), [0]);
}

#[gpui_kit::test]
fn closing_a_window_stops_its_project_and_keeps_the_other(cx: &mut TestAppContext) {
    let mut t = two(cx);
    t.a.trust();
    t.b.trust();
    let shell = |t: &mut Two, b: bool| {
        let (weak, backend) = {
            let w = if b { &t.b } else { &t.a };
            (w.ws.downgrade(), w.backend())
        };
        let win = if b { &mut t.b } else { &mut t.a };
        win.cx.update(|window, cx| {
            let panel = cx.new(|cx| TermPanel::new(weak, backend, cx));
            // A POSIX sh; on Windows the PowerShell the host starts by default.
            let shell = (!cfg!(windows)).then(|| "/bin/sh".to_owned());
            panel.update(cx, |p, cx| p.new_tab(shell, window, cx));
            panel
        })
    };
    let (pa, pb) = (shell(&mut t, false), shell(&mut t, true));
    t.until("both shells", |t| {
        pa.read_with(&t.a.cx, |p, _| p.terminal_id(0).is_some())
            && pb.read_with(&t.b.cx, |p, _| p.terminal_id(0).is_some())
    });
    let pid = |t: &mut Two, b: bool| -> String {
        let (panel, win) = if b { (&pb, &mut t.b) } else { (&pa, &mut t.a) };
        let view = panel.read_with(&win.cx, |p, _| p.active_view().unwrap().clone());
        // If stdin arrives before the login prompt, the prompt and the first output share a line.
        // Delimit both ends of the PID, including when a terminal event only contains part of it.
        let line = if cfg!(windows) { "\"`nPID=$PID.\"\r" } else { "printf '\\nPID=%s.\\n' \"$$\"\r" };
        win.cx.update(|_, cx| {
            view.update(cx, |v, cx| v.write(line.into(), cx));
        });
        for _ in 0..4000 {
            win.cx.run_until_parked();
            let text = view.read_with(&win.cx, |v, _| v.text());
            if let Some(pid) = text.lines().find_map(|l| l.strip_prefix("PID=")?.strip_suffix('.'))
                && pid.parse::<u32>().is_ok_and(|n| n > 0)
            {
                return pid.to_owned();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no PID printed in the terminal: {:?}", view.read_with(&win.cx, |v, _| v.text()));
    };
    let (ida, idb) = (pid(&mut t, false), pid(&mut t, true));
    assert_ne!(ida, idb);
    assert!(alive(&ida) && alive(&idb));
    t.a.cx.update(|window, _| window.remove_window());
    let Two { a: Win { ws, cx: vcx, .. }, mut b, .. } = t;
    drop((ws, vcx));
    wait(cx, "the closed window's shell to die", || !alive(&ida));
    std::thread::sleep(Duration::from_millis(300));
    assert!(alive(&idb), "the other window's shell must keep running");
    assert!(b.ws.read_with(&b.cx, |w, _| w.project().is_some()));
    b.cx.update(|window, _| window.remove_window());
    let Win { ws, cx: vcx, .. } = b;
    drop((ws, vcx));
    wait(cx, "the last shell to die", || !alive(&idb));
}

fn wait(cx: &mut TestAppContext, what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        cx.run_until_parked();
        cx.update(|_| ());
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn quit_flag(cx: &mut TestAppContext) -> Rc<Cell<u32>> {
    let quits = Rc::new(Cell::new(0));
    let seen = quits.clone();
    cx.update(|cx| Workspace::on_quit(cx, move |_| seen.set(seen.get() + 1)));
    quits
}

#[gpui_kit::test]
fn quit_asks_window_by_window_and_cancel_keeps_everything(cx: &mut TestAppContext) {
    let mut t = two(cx);
    let quits = quit_flag(cx);
    t.a.open("same.txt");
    t.b.open("same.txt");
    t.a.type_text("A:");
    t.b.type_text("B:");

    t.a.cx.dispatch_action(Quit);
    t.a.cx.dispatch_action(Quit);
    t.a.cx.run_until_parked();
    assert_eq!(t.a.prompt().as_deref(), Some("1 file with unsaved changes"));
    assert_eq!(t.b.prompt(), None, "windows are asked one after the other");
    t.a.answer("Don't Save");
    t.b.cx.run_until_parked();
    assert_eq!(t.b.prompt().as_deref(), Some("1 file with unsaved changes"));
    assert_eq!(t.a.prompt(), None);
    t.b.answer("Cancel");
    t.b.cx.run_until_parked();
    assert_eq!(quits.get(), 0, "Cancel stops the quit");
    assert_eq!(cx.update(|cx| cx.windows().len()), 2);
    assert_eq!((t.a.text().as_str(), t.b.text().as_str()), ("A:pa\n", "B:pb\n"));
}

#[gpui_kit::test]
fn quit_with_save_all_writes_both_and_quits_once(cx: &mut TestAppContext) {
    let mut t = two(cx);
    let quits = quit_flag(cx);
    t.a.open("same.txt");
    t.b.open("same.txt");
    t.a.type_text("A:");
    t.b.type_text("B:");
    t.a.cx.dispatch_action(Quit);
    t.a.cx.run_until_parked();
    t.a.answer("Save All");
    t.until("the second prompt", |t| t.b.prompt().is_some());
    t.b.answer("Save All");
    t.until("the quit", |_| quits.get() > 0);
    assert_eq!(quits.get(), 1);
    assert_eq!(std::fs::read(t.a.root.join("same.txt")).unwrap(), b"A:pa\n");
    assert_eq!(std::fs::read(t.b.root.join("same.txt")).unwrap(), b"B:pb\n");
}

#[gpui_kit::test]
fn a_folder_that_is_open_elsewhere_is_activated_not_opened_twice(cx: &mut TestAppContext) {
    let mut t = two(cx);
    let (pa, pb) = (t.a.root.clone(), t.b.root.clone());
    t.b.cx.update(|window, _| window.activate_window());
    assert_eq!(cx.update(|cx| cx.active_window()), Some(t.b.handle));
    let same = cx.update(|cx| Workspace::open_target(pa.clone(), cx));
    assert_eq!(same.map(|w| w.entity_id()), Some(t.a.ws.entity_id()));
    assert_eq!(
        cx.update(|cx| cx.active_window()),
        Some(t.a.handle),
        "the window that has the folder comes to the front"
    );
    assert_eq!(cx.update(|cx| cx.windows().len()), 2);

    // Open Folder in the other window does the same and leaves its own project alone.
    let target = pa.clone();
    t.b.cx.update(|window, cx| t.b.ws.update(cx, |w, cx| w.open_project(target, None, window, cx)));
    t.b.cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.windows().len()), 2);
    assert_eq!(t.b.ws.read_with(&t.b.cx, |w, _| w.project().unwrap().root.clone()), pb);

    // A new folder gets a window, a second request for it does not.
    let extra = project(t.dir.path(), "pc", "only_c.txt");
    let first = cx.update(|cx| Workspace::open_target(extra.clone(), cx));
    let second = cx.update(|cx| Workspace::open_target(extra.clone(), cx));
    assert_eq!(first.map(|w| w.entity_id()), second.map(|w| w.entity_id()));
    assert_eq!(cx.update(|cx| cx.windows().len()), 3);
}

#[gpui_kit::test]
fn arguments_open_one_window_per_folder_and_files_as_tabs(cx: &mut TestAppContext) {
    let (dir, pa, pb) = setup(cx);
    let outside = project(dir.path(), "pc", "only_c.txt");
    let args = vec![pa.clone(), pa.clone(), pb.clone(), pa.join("only_a.txt"), outside.join("only_c.txt")];
    cx.update(|cx| ide_gpui::commands::open_arguments(args, cx));
    let mut waited = 0;
    let shown = loop {
        cx.run_until_parked();
        let all = cx.update(|cx| Workspace::open_windows(cx));
        let shown: Vec<(PathBuf, usize)> = all
            .iter()
            .filter_map(|w| {
                w.read_with(cx, |w, cx| w.project().map(|p| (p.root.clone(), w.editors().read(cx).tabs().len())))
                    .ok()
                    .flatten()
            })
            .collect();
        if all.len() == 3 && shown.len() == 3 && shown.iter().map(|s| s.1).sum::<usize>() >= 2 {
            break shown;
        }
        waited += 1;
        assert!(waited < 4000, "windows: {} {shown:?}", all.len());
        std::thread::sleep(Duration::from_millis(5));
    };
    let tabs = |root: &Path| shown.iter().find(|s| s.0 == root).map(|s| s.1);
    assert_eq!(tabs(&pa), Some(1), "the file inside the folder is a tab of its window");
    assert_eq!(tabs(&pb), Some(0));
    assert_eq!(tabs(&outside), Some(1), "the outside file gets a window with its folder");
}

#[gpui_kit::test]
fn closed_windows_free_their_entities(cx: &mut TestAppContext) {
    let mut t = two(cx);
    t.a.open("same.txt");
    let (intel, debugger, breakpoints) =
        t.a.ws
            .read_with(&t.a.cx, |w, _| (w.intel().downgrade(), w.debugger().downgrade(), w.breakpoints().downgrade()));
    let view = t.a.ws.read_with(&t.a.cx, |w, cx| w.active_editor(cx)).unwrap().downgrade();
    let (tree, editors, overlay, run_bar, git_bar, state) = t.a.ws.read_with(&t.a.cx, |w, cx| {
        (
            w.tree().downgrade(),
            w.editors().downgrade(),
            w.overlay().downgrade(),
            w.run_bar().downgrade(),
            w.git_bar().downgrade(),
            w.active_editor(cx).unwrap().read(cx).state.downgrade(),
        )
    });
    t.a.cx.update(|window, _| window.remove_window());
    let Two { a: Win { ws, cx: vcx, .. }, .. } = t;
    let weak = ws.downgrade();
    drop((ws, vcx));
    // The kit's semantic-token refresh holds its editor until its timers ran; the test clock only moves when told.
    cx.executor().advance_clock(Duration::from_secs(2));
    for _ in 0..100 {
        cx.update(|_| ());
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    let leaked: Vec<&str> = [
        ("Workspace", weak.upgrade().is_some()),
        ("Intel", intel.upgrade().is_some()),
        ("Debugger", debugger.upgrade().is_some()),
        ("Breakpoints", breakpoints.upgrade().is_some()),
        ("DocView", view.upgrade().is_some()),
        ("Tree", tree.upgrade().is_some()),
        ("Editors", editors.upgrade().is_some()),
        ("Overlay", overlay.upgrade().is_some()),
        ("RunBar", run_bar.upgrade().is_some()),
        ("GitBar", git_bar.upgrade().is_some()),
        ("EditorState", state.upgrade().is_some()),
    ]
    .into_iter()
    .filter_map(|(name, held)| held.then_some(name))
    .collect();
    assert!(leaked.is_empty(), "leaked: {leaked:?}");
}

#[gpui_kit::test]
fn events_raised_before_the_window_exists_are_not_lost(cx: &mut TestAppContext) {
    let (_dir, _, _) = setup(cx);
    let seen = Rc::new(Cell::new(0));
    let backend = cx.update(|cx| {
        let backend = Backend::for_window(cx);
        let sink = seen.clone();
        // The backend also reports changes to settings and available tools while starting up.
        cx.subscribe(&backend.events, move |_, event: &ide_gpui::backend::BackendEvent, _| {
            if let ide_gpui::backend::BackendEvent::Ide(IdeEvent::IndexState { .. }) = event {
                sink.set(sink.get() + 1);
            }
        })
        .detach();
        backend
    });
    backend.emit(IdeEvent::IndexState { indexing: true, files: 0, symbols: 0 });
    for _ in 0..200 {
        cx.run_until_parked();
        if seen.get() > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(seen.get(), 1);
    let other = cx.update(Backend::for_window);
    assert_ne!(other.window, backend.window);
    cx.update(|cx| backend.close_window(cx));
    backend.emit(IdeEvent::IndexState { indexing: false, files: 0, symbols: 0 });
    cx.run_until_parked();
    std::thread::sleep(Duration::from_millis(50));
    cx.run_until_parked();
    assert_eq!(seen.get(), 1, "a closed window gets nothing");
}

#[gpui_kit::test]
fn a_window_closed_while_its_project_loads_leaves_nothing_open_in_the_host(cx: &mut TestAppContext) {
    let (_dir, a, _) = setup(cx);
    let win = window(cx, &a);
    let backend = win.backend();
    let (ws, root) = (win.ws.clone(), a.clone());
    let mut cx = win.cx;
    cx.update(|window, cx| {
        ws.update(cx, |w, cx| w.load_project(root, None, window, cx));
        window.remove_window();
    });
    let end = Instant::now() + Duration::from_secs(3);
    while Instant::now() < end {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(backend.host.project(&backend.window).is_err(), "the host still has a project for a closed window");
}

#[gpui_kit::test]
fn a_menu_of_one_window_does_not_take_the_keys_of_another(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton};
    let mut t = two(cx);
    // Dismiss the first-open dialogs that would otherwise intercept the mouse and keyboard.
    t.until("both trust questions", |t| {
        [&t.a, &t.b].into_iter().all(|w| w.ws.read_with(&w.cx, |w, _| w.trust_question().is_some()))
    });
    for w in [&mut t.a, &mut t.b] {
        w.cx.simulate_keystrokes("escape");
        assert!(w.ws.read_with(&w.cx, |w, _| w.trust_question().is_none()));
    }
    t.until("the listing in window A", |t| {
        t.a.ws.read_with(&t.a.cx, |w, cx| w.tree().read(cx).visible() == ["only_a.txt", "same.txt"])
    });
    t.b.open("same.txt");
    t.a.cx.run_until_parked();
    t.a.cx.update(|window, _| window.refresh());
    t.a.cx.run_until_parked();
    let at = t.a.cx.debug_bounds("tree-row-1").expect("the listing").center();
    t.a.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    t.a.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    t.a.cx.run_until_parked();
    assert!(t.a.cx.debug_bounds("tree-menu-10").is_some(), "the menu is open in window A");
    t.b.cx.simulate_keystrokes("z");
    t.b.cx.run_until_parked();
    assert!(t.b.text().starts_with('z'), "a letter typed in window B reaches its editor: {:?}", t.b.text());
}

/// What a second launch of the binary hands over: (root, tab count) of every window once `count` windows show.
fn forwarded(cx: &mut TestAppContext, args: Vec<PathBuf>, count: usize, tabs: usize) -> Vec<(PathBuf, usize)> {
    cx.update(|cx| ide_gpui::commands::open_forwarded(args, cx));
    let mut waited = 0;
    loop {
        cx.run_until_parked();
        let all = cx.update(|cx| Workspace::open_windows(cx));
        let shown: Vec<(PathBuf, usize)> = all
            .iter()
            .filter_map(|w| {
                w.read_with(cx, |w, cx| w.project().map(|p| (p.root.clone(), w.editors().read(cx).tabs().len())))
                    .ok()
                    .flatten()
            })
            .collect();
        if all.len() == count && shown.len() == count && shown.iter().map(|s| s.1).sum::<usize>() >= tabs {
            return shown;
        }
        waited += 1;
        assert!(waited < 4000, "windows: {} {shown:?}", all.len());
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn a_second_launch_opens_its_folder_as_a_window_and_its_file_in_the_window_that_has_it(cx: &mut TestAppContext) {
    let (_dir, pa, pb) = setup(cx);
    cx.update(|cx| ide_gpui::commands::open_arguments(vec![pa.clone()], cx));
    forwarded(cx, vec![], 1, 0);
    let shown = forwarded(cx, vec![pb.clone()], 2, 0);
    assert!(shown.iter().any(|s| s.0 == pb), "{shown:?}");
    let shown = forwarded(cx, vec![pa.join("only_a.txt")], 2, 1);
    let tabs = |root: &Path| shown.iter().find(|s| s.0 == root).map(|s| s.1);
    assert_eq!(tabs(&pa), Some(1), "the file opens in the window of its folder: {shown:?}");
    assert_eq!(tabs(&pb), Some(0));
    forwarded(cx, vec![pb.clone()], 2, 1);
}

#[gpui_kit::test]
fn a_second_launch_puts_a_file_in_the_folder_asked_for_with_it_not_the_window_around_it(cx: &mut TestAppContext) {
    let (_dir, pa, _pb) = setup(cx);
    let sub = pa.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("a.txt"), "a\n").unwrap();
    cx.update(|cx| ide_gpui::commands::open_arguments(vec![pa.clone()], cx));
    forwarded(cx, vec![], 1, 0);
    let shown = forwarded(cx, vec![sub.clone(), sub.join("a.txt")], 2, 1);
    let tabs = |root: &Path| shown.iter().find(|s| s.0 == root).map(|s| s.1);
    assert_eq!(tabs(&sub), Some(1), "the file opens in the window of the folder asked for: {shown:?}");
    assert_eq!(tabs(&pa), Some(0), "{shown:?}");
}

#[gpui_kit::test]
fn new_window_opens_a_file_beside_the_window_of_its_project(cx: &mut TestAppContext) {
    let mut t = two(cx);
    let args = |files: &[PathBuf]| {
        let line = std::iter::once(PathBuf::from("--new-window")).chain(files.iter().cloned());
        ide_gpui::commands::arguments(line)
    };
    let file = t.a.root.join("only_a.txt");
    // The folder is open already: its window comes to the front, no other one opens.
    cx.update(|cx| ide_gpui::commands::open_forwarded(args(&[t.a.root.clone()]), cx));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.windows().len()), 2);
    cx.update(|cx| ide_gpui::commands::open_forwarded(args(std::slice::from_ref(&file)), cx));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.windows().len()), 3, "the file has a window of its own");
    assert_eq!(t.a.tabs(), 0);
    // Without the flag the file is a tab of the window that holds it.
    let before = cx.update(|cx| cx.windows().len());
    cx.update(|cx| ide_gpui::commands::open_forwarded(vec![file], cx));
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.windows().len()), before);
    t.until("nothing left to do", |_| true);
}
