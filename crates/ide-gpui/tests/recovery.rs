//! Unsaved text survives a system quit, SIGTERM and a crash: it is written while the user works.

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, WindowOptions};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::recovery::{Entry, Store};
use ide_gpui::workspace::{CloseTab, Quit, Save, Workspace};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

struct Rig {
    ws: Entity<Workspace>,
    cx: VisualTestContext,
    base: PathBuf,
    project: PathBuf,
}

impl Rig {
    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Rig) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !done(self) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            self.cx.executor().advance_clock(Duration::from_millis(100));
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn recovery_dir(&self) -> PathBuf {
        self.base.join("data/recovery")
    }

    fn files(&self) -> Vec<PathBuf> {
        let Ok(dir) = std::fs::read_dir(self.recovery_dir()) else { return Vec::new() };
        dir.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "json")).collect()
    }

    fn entries(&self) -> Vec<Entry> {
        self.files().iter().filter_map(|f| serde_json::from_slice(&std::fs::read(f).ok()?).ok()).collect()
    }

    fn open(&mut self, name: &str) {
        let file = self.project.join(name);
        self.cx.update(|window, cx| self.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        self.until("the tab", |r| r.tabs() > 0);
    }

    fn tabs(&self) -> usize {
        self.ws.read_with(&self.cx, |w, cx| w.editors().read(cx).tabs().len())
    }

    fn type_text(&mut self, text: &str) {
        let view = self.ws.read_with(&self.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
        let state = view.read_with(&self.cx, |v, _| v.state.clone());
        self.cx.update(|window, cx| state.update(cx, |s, cx| s.insert(text.to_owned(), window, cx)));
        self.cx.run_until_parked();
    }

    fn text(&self) -> String {
        let view = self.ws.read_with(&self.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
        view.read_with(&self.cx, |v, cx| v.text(cx))
    }

    fn dirty(&self) -> bool {
        let view = self.ws.read_with(&self.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
        view.read_with(&self.cx, |v, _| v.is_dirty())
    }

    fn conflict(&self) -> Option<bool> {
        let view = self.ws.read_with(&self.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
        view.read_with(&self.cx, |v, _| v.conflict)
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

    fn store(&mut self) -> Arc<Store> {
        self.cx.update(|_, cx| Backend::store(cx))
    }

    fn crash(&mut self) {
        self.store().stop();
    }
}

use std::sync::Arc;

fn rig(cx: &mut TestAppContext, base: &Path, files: &[(&str, &str)]) -> Rig {
    cx.executor().allow_parking();
    let project = base.join("project");
    std::fs::create_dir_all(&project).unwrap();
    for (name, text) in files {
        if !project.join(name).exists() {
            std::fs::write(project.join(name), text).unwrap();
        }
    }
    // As the host spells the project: `std` gives a `\\?\` path on Windows.
    let project = dunce::canonicalize(project).unwrap();
    let (start, dirs) = (project.clone(), Dirs::under(base));
    ide_gpui::trust::record_restricted(&Dirs::under(base).data, &project);
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, dirs).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(start), window, cx))
        })
        .unwrap()
    });
    let mut rig = Rig { ws, cx: VisualTestContext::from_window(handle, cx), base: base.to_path_buf(), project };
    rig.until("the project", |r| r.ws.read_with(&r.cx, |w, _| w.project().is_some()));
    rig
}

fn typed(cx: &mut TestAppContext, base: &Path) -> Rig {
    let mut rig = rig(cx, base, &[("a.txt", "hello\n")]);
    rig.open("a.txt");
    rig.type_text("X");
    rig.until("the recovery file", |r| !r.files().is_empty());
    rig
}

#[gpui_kit::test]
fn typed_text_survives_the_end_of_the_process(first: &mut TestAppContext, second: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut a = typed(first, dir.path());
    let entry = a.entries().pop().unwrap();
    assert_eq!(entry.text, "Xhello\n");
    assert_eq!(entry.path, a.project.join("a.txt"));
    #[cfg(unix)]
    {
        let mode = std::fs::metadata(&a.files()[0]).unwrap().permissions();
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777, 0o600);
    }
    a.crash();

    let mut b = rig(second, dir.path(), &[("a.txt", "hello\n")]);
    b.until("the question", |r| r.prompt().is_some());
    assert_eq!(b.prompt().unwrap(), "Unsaved changes of 1 file was recovered");
    b.answer("Restore");
    b.until("the tab", |r| r.tabs() == 1);
    b.until("the text", |r| r.text() == "Xhello\n");
    assert!(b.dirty());
    assert_eq!(std::fs::read(b.project.join("a.txt")).unwrap(), b"hello\n");
    b.cx.dispatch_action(Save);
    b.until("the file", |r| std::fs::read(r.project.join("a.txt")).unwrap() == b"Xhello\n");
    b.until("the recovery file to go", |r| r.files().is_empty());
}

/// A file that is one of the project's external libraries by the next start (installed meanwhile, or unlocked and
/// typed into before): the recovered text is the only copy of those edits, so Restore opens it writable with them.
#[gpui_kit::test]
fn recovered_text_of_a_library_file_is_restored_into_a_writable_tab(
    first: &mut TestAppContext,
    second: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("project/node_modules/lib")).unwrap();
    let files = [
        ("package.json", "{}\n"),
        ("node_modules/lib/index.d.ts", "export {};\n"),
        ("node_modules/lib/other.d.ts", "export {};\n"),
    ];
    let mut a = rig(first, dir.path(), &files);
    a.open("node_modules/lib/index.d.ts");
    a.type_text("X");
    a.until("the recovery file", |r| !r.files().is_empty());
    a.crash();

    std::fs::write(dir.path().join("project/package.json"), "{\"dependencies\":{\"lib\":\"1.0.0\"}}\n").unwrap();
    let mut b = rig(second, dir.path(), &files);
    let view = |r: &Rig, name: &str| {
        let path = r.project.join(name);
        r.ws.read_with(&r.cx, |w, cx| w.editors().read(cx).views().into_iter().find(|v| v.read(cx).path == path))
    };
    b.until("the question", |r| r.prompt().is_some());
    // Another file of the package opens read-only once the libraries are known.
    b.open("node_modules/lib/other.d.ts");
    b.until("the libraries", |r| {
        view(r, "node_modules/lib/other.d.ts").is_some_and(|v| v.read_with(&r.cx, |v, _| v.read_only))
    });
    b.answer("Restore");
    b.until("the recovered text", |r| {
        view(r, "node_modules/lib/index.d.ts")
            .is_some_and(|v| v.read_with(&r.cx, |v, cx| v.text(cx) == "Xexport {};\n"))
    });
    let restored = view(&b, "node_modules/lib/index.d.ts").unwrap();
    assert!(restored.read_with(&b.cx, |v, _| !v.read_only && v.is_dirty()));
    assert_eq!(b.files().len(), 1, "the recovered text is kept until it is saved");
}

#[gpui_kit::test]
fn saving_deletes_the_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = typed(cx, dir.path());
    rig.cx.dispatch_action(Save);
    rig.until("the recovery file to go", |r| r.files().is_empty());
}

#[gpui_kit::test]
fn undo_to_the_disk_text_deletes_the_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = typed(cx, dir.path());
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });
    rig.until("the text undone", |r| r.text() == "hello\n");
    rig.until("the recovery file to go", |r| r.files().is_empty());
}

#[gpui_kit::test]
fn dont_save_on_a_tab_deletes_the_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = typed(cx, dir.path());
    rig.cx.dispatch_action(CloseTab);
    rig.answer("Don't Save");
    rig.until("the recovery file to go", |r| r.files().is_empty());
}

#[gpui_kit::test]
fn dont_save_on_quit_deletes_the_file_and_the_quit_flush_leaves_it_so(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    let quit = Rc::new(std::cell::Cell::new(false));
    let flag = quit.clone();
    rig.cx.update(|_, cx| Workspace::on_quit(cx, move |_| flag.set(true)));
    rig.open("a.txt");
    rig.type_text("X");
    rig.cx.dispatch_action(Quit);
    rig.until("the question", |r| r.prompt().is_some());
    rig.answer("Don't Save");
    rig.until("the quit", |_| quit.get());
    rig.cx.update(|_, cx| Workspace::flush_recovery(cx));
    let end = Instant::now() + Duration::from_millis(1800);
    rig.until("a quiet period", |_| Instant::now() > end);
    assert!(rig.files().is_empty());
}

#[gpui_kit::test]
fn quit_writes_what_still_waits(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = rig(cx, dir.path(), &[("a.txt", "hello\n")]);
    rig.open("a.txt");
    rig.type_text("X");
    assert!(rig.files().is_empty());
    rig.cx.update(|_, cx| Workspace::flush_recovery(cx));
    rig.until("the file", |r| r.entries().iter().any(|e| e.text == "Xhello\n"));
}

#[gpui_kit::test]
fn a_changed_disk_shows_the_conflict_bar(first: &mut TestAppContext, second: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut a = typed(first, dir.path());
    a.crash();
    std::fs::write(a.project.join("a.txt"), "changed\n").unwrap();
    let mut b = rig(second, dir.path(), &[]);
    b.until("the question", |r| r.prompt().is_some());
    b.answer("Restore");
    b.until("the text", |r| r.tabs() == 1 && r.text() == "Xhello\n");
    assert_eq!(b.conflict(), Some(false));
    assert_eq!(std::fs::read(b.project.join("a.txt")).unwrap(), b"changed\n");
}

/// A gone file's text as a save writes it: as a new file, with the system line separator.
const WRITTEN_BACK: &[u8] = if cfg!(windows) { b"Xhello\r\n" } else { b"Xhello\n" };

fn gone(first: &mut TestAppContext, second: &mut TestAppContext, dir: &Path) -> Rig {
    let mut a = typed(first, dir);
    a.crash();
    std::fs::remove_file(a.project.join("a.txt")).unwrap();
    std::fs::write(a.project.join("b.txt"), "b\n").unwrap();
    let mut b = rig(second, dir, &[]);
    b.until("the question", |r| r.prompt().is_some());
    b.answer("Restore");
    b.until("the tab", |r| r.tabs() == 1);
    b.until("the text", |r| r.text() == "Xhello\n");
    b
}

fn gone_view(rig: &Rig) -> Entity<ide_gpui::editor::DocView> {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
}

#[gpui_kit::test]
fn a_gone_file_is_restored_into_a_tab_that_says_it_no_longer_exists(
    first: &mut TestAppContext,
    second: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut b = gone(first, second, dir.path());
    let view = gone_view(&b);
    assert!(view.read_with(&b.cx, |v, _| v.gone && v.path == b.project.join("a.txt")));
    assert!(b.dirty());
    assert!(b.cx.debug_bounds("recovered-gone").is_some(), "the bar says the file is gone");
    assert!(!b.project.join("a.txt").exists(), "restoring does not write the file");
    let end = Instant::now() + Duration::from_millis(1500);
    b.until("the autosave period", |_| Instant::now() > end);
    assert!(!b.project.join("a.txt").exists(), "nor does an automatic save");
    assert_eq!(b.files().len(), 1, "the text stays recoverable");
    b.cx.dispatch_action(Save);
    b.until("the file", |r| std::fs::read(r.project.join("a.txt")).is_ok_and(|t| t == WRITTEN_BACK));
    b.until("the bar to go", |r| gone_view(r).read_with(&r.cx, |v, _| !v.gone));
    b.until("the recovery file to go", |r| r.files().is_empty());
}

#[gpui_kit::test]
fn a_gone_file_that_returns_on_disk_asks_instead_of_offering_save(
    first: &mut TestAppContext,
    second: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut b = gone(first, second, dir.path());
    let view = gone_view(&b);
    let doc = view.read_with(&b.cx, |v, _| v.doc);
    let path = b.project.join("a.txt");
    std::fs::write(&path, "generated\n").unwrap();
    let events = b.ws.read_with(&b.cx, |w, _| w.backend().events.clone());
    let conflict = ide_core::IdeEvent::DocDiskConflict { doc, path: path.display().to_string(), deleted: false };
    b.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(ide_gpui::backend::BackendEvent::Ide(conflict))));
    b.until("the conflict", |r| r.conflict() == Some(false));
    assert!(view.read_with(&b.cx, |v, _| !v.gone), "the missing-file Save bar must not overwrite the returned file");
}

#[gpui_kit::test]
fn save_as_on_a_gone_file_writes_the_text_and_moves_the_tab(first: &mut TestAppContext, second: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut b = gone(first, second, dir.path());
    let view = gone_view(&b);
    let target = b.project.join("moved/c.txt");
    b.cx.update(|_, cx| view.update(cx, |v, cx| v.write_as(target.clone(), cx)));
    // The gone tab closes before the new one opens.
    b.until("the new tab", |r| {
        r.ws.read_with(&r.cx, |w, cx| w.active_editor(cx)).is_some_and(|v| v.read_with(&r.cx, |v, _| v.path == target))
    });
    assert_eq!(std::fs::read(&target).unwrap(), WRITTEN_BACK);
    assert_eq!(b.tabs(), 1);
    assert!(!b.dirty());
    assert!(!b.project.join("a.txt").exists());
    b.until("the recovery file to go", |r| r.files().is_empty());
}

/// The host's threads outlive the app for a moment: what they raise by then has no app to go to.
#[gpui_kit::test]
fn an_event_raised_after_the_app_quit_goes_nowhere(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    cx.executor().allow_parking();
    let app = cx.new_app();
    // As the test macro holds them for each of its apps: the window's events can still be found then.
    let counts = app.update(|cx| cx.ref_counts_drop_handle());
    let backend = app.update(|cx| {
        Backend::init(cx, Dirs::under(dir.path())).unwrap();
        Backend::for_window(cx)
    });
    cx.run_until_parked();
    app.quit();
    backend.emit(ide_core::IdeEvent::AskpassDone { id: 1 });
    drop(app);
    cx.run_until_parked();
    drop((backend, counts));
}

#[gpui_kit::test]
fn text_typed_while_save_as_writes_keeps_the_tab_and_its_text(first: &mut TestAppContext, second: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut b = gone(first, second, dir.path());
    let view = gone_view(&b);
    let target = b.project.join("moved/c.txt");
    let state = view.read_with(&b.cx, |v, _| v.state.clone());
    b.cx.update(|window, cx| {
        view.update(cx, |v, cx| v.write_as(target.clone(), cx));
        state.update(cx, |s, cx| s.insert("Z".to_owned(), window, cx));
    });
    b.until("the destination", |_| target.exists());
    b.cx.run_until_parked();
    assert_eq!(b.tabs(), 1);
    assert!(view.read_with(&b.cx, |v, _| v.path == b.project.join("a.txt")));
    assert!(b.text().contains('Z'));
    assert!(b.dirty());
}

#[gpui_kit::test]
fn damaged_files_are_skipped_and_closing_the_question_keeps_the_rest(
    first: &mut TestAppContext,
    second: &mut TestAppContext,
    third: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut a = typed(first, dir.path());
    a.crash();
    std::fs::write(a.recovery_dir().join("0000000000000000.json"), "{ not json").unwrap();
    let mut b = rig(second, dir.path(), &[]);
    b.until("the question", |r| r.prompt().is_some());
    assert_eq!(b.prompt().unwrap(), "Unsaved changes of 1 file was recovered");
    b.answer("Cancel");
    assert!(b.tabs() == 0 || !b.dirty(), "the saved session reopens the file, not the recovered text");
    assert_eq!(b.files().len(), 2);
    b.crash();
    let mut c = rig(third, dir.path(), &[]);
    c.until("the question again", |r| r.prompt().is_some());
    c.answer("Discard");
    c.until("the valid file to go", |r| r.entries().is_empty());
}

#[gpui_kit::test]
fn a_live_editors_files_are_not_offered(first: &mut TestAppContext, second: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let a = typed(first, dir.path());
    let mut b = rig(second, dir.path(), &[]);
    let end = Instant::now() + Duration::from_secs(1);
    b.until("a quiet period", |_| Instant::now() > end);
    assert!(b.prompt().is_none());
    assert_eq!(a.files().len(), 1);
}

#[test]
fn a_delete_is_not_overtaken_by_a_write_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("recovery"));
    let (root, file) = (dir.path().join("p"), dir.path().join("p/a.txt"));
    for i in 0..200 {
        store.write(&root, &file, None, format!("text {i}\n").repeat(2000));
    }
    store.delete(&root, &file);
    assert!(store.sync(Duration::from_secs(10)));
    let left = std::fs::read_dir(dir.path().join("recovery")).unwrap().flatten();
    assert!(left.into_iter().all(|e| e.path().extension().is_some_and(|x| x == "lock")));
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_live_store_is_not_offered_and_a_stopped_one_is() {
    let dir = tempfile::tempdir().unwrap();
    let recovery = dir.path().join("recovery");
    let (root, file) = (dir.path().join("p"), dir.path().join("p/a.txt"));
    let live = Store::new(recovery.clone());
    live.write(&root, &file, None, "text".into());
    assert!(live.sync(Duration::from_secs(5)));
    let reader = Store::new(recovery.clone());
    assert!(reader.scan(&root).is_empty());
    live.stop();
    let found = reader.scan(&root);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].entry.text, "text");
}

#[test]
fn a_leftover_lock_file_nobody_holds_is_dead_and_removed_when_unreferenced() {
    let dir = tempfile::tempdir().unwrap();
    let recovery = dir.path().join("recovery");
    std::fs::create_dir_all(&recovery).unwrap();
    let root = dir.path().join("p");
    std::fs::write(recovery.join("old.lock"), "").unwrap();
    std::fs::write(recovery.join("unused.lock"), "").unwrap();
    let entry = Entry {
        root: root.clone(),
        path: root.join("a.txt"),
        base: None,
        text: "t".into(),
        lock: "old.lock".into(),
        mode: None,
    };
    std::fs::write(recovery.join("1.json"), serde_json::to_vec(&entry).unwrap()).unwrap();
    // The older format: a pid and an owner, no lock.
    std::fs::write(
        recovery.join("2.json"),
        format!(r#"{{"root":{:?},"path":{:?},"base":null,"text":"old","pid":1,"owner":1}}"#, root, root.join("b.txt")),
    )
    .unwrap();
    let store = Store::new(recovery.clone());
    assert_eq!(store.scan(&root).len(), 2);
    assert!(recovery.join("old.lock").exists(), "referenced by an entry");
    assert!(!recovery.join("unused.lock").exists());
}

#[test]
fn holder_process() {
    let Some(dir) = std::env::var_os("OPENIDEA_RECOVERY_HOLDER") else { return };
    let dir = PathBuf::from(dir);
    let store = Store::new(dir.join("recovery"));
    store.write(&dir.join("p"), &dir.join("p/a.txt"), None, "from the child".into());
    assert!(store.sync(Duration::from_secs(5)));
    std::thread::sleep(Duration::from_secs(120));
}

#[test]
fn a_killed_process_leaves_files_that_are_offered() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["holder_process", "--exact", "--nocapture"])
        .env("OPENIDEA_RECOVERY_HOLDER", dir.path())
        .spawn()
        .unwrap();
    let recovery = dir.path().join("recovery");
    let has_json = || {
        std::fs::read_dir(&recovery)
            .map(|d| d.flatten().any(|e| e.path().extension().is_some_and(|x| x == "json")))
            .unwrap_or(false)
    };
    wait_for("the child's file", has_json);
    let reader = Store::new(recovery.clone());
    let root = dir.path().join("p");
    assert!(reader.scan(&root).is_empty(), "the child is alive");
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(reader.scan(&root).len(), 1);
}

#[gpui_kit::test]
fn emptied_text_of_a_gone_file_is_restored_unsaved_and_saves_an_empty_file(
    first: &mut TestAppContext,
    second: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut a = rig(first, dir.path(), &[("a.txt", "hello\n")]);
    a.open("a.txt");
    let view = a.ws.read_with(&a.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    let state = view.read_with(&a.cx, |v, _| v.state.clone());
    a.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_selected_range(0..s.text().len(), cx);
            s.replace(String::new(), window, cx);
        })
    });
    a.until("the recovery file", |r| !r.files().is_empty());
    a.crash();
    let path = a.project.join("a.txt");
    std::fs::remove_file(&path).unwrap();
    std::fs::write(a.project.join("b.txt"), "b\n").unwrap();
    let mut b = rig(second, dir.path(), &[]);
    b.until("the question", |r| r.prompt().is_some());
    b.answer("Restore");
    b.until("the tab", |r| r.tabs() == 1);
    assert!(gone_view(&b).read_with(&b.cx, |v, _| v.gone), "the tab says the file is gone");
    assert!(b.dirty(), "the empty text is unsaved, not the same as the missing file");
    assert_eq!(b.files().len(), 1, "the text stays recoverable");
    b.cx.dispatch_action(Save);
    b.until("the empty file", |_| std::fs::read(&path).is_ok_and(|t| t.is_empty()));
}

#[gpui_kit::test]
fn an_operation_that_saves_first_leaves_a_gone_file_to_the_user(
    first: &mut TestAppContext,
    second: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut b = gone(first, second, dir.path());
    let editors = b.ws.read_with(&b.cx, |w, _| w.editors().clone());
    assert!(editors.read_with(&b.cx, |a, cx| a.to_save(cx).is_empty()), "nothing for an operation to save");
    // Another unsaved file is saved before the operation runs; the gone one is not.
    std::fs::write(b.project.join("c.txt"), "c\n").unwrap();
    let c = b.project.join("c.txt");
    b.cx.update(|window, cx| b.ws.update(cx, |w, cx| w.open_file(c, None, window, cx)));
    b.until("the second tab", |r| r.tabs() == 2 && r.text() == "c\n");
    b.type_text("Y");
    let ran = Rc::new(std::cell::Cell::new(false));
    let flag = ran.clone();
    b.cx.update(|_, cx| editors.update(cx, |a, cx| a.save_all_then(move |_, _| flag.set(true), cx)));
    b.until("the operation", |_| ran.get());
    assert_eq!(std::fs::read(b.project.join("c.txt")).unwrap(), b"Yc\n");
    assert!(!b.project.join("a.txt").exists(), "the gone file is not recreated");
    assert_eq!(b.files().len(), 1, "its text stays recoverable");
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_private_gone_file_comes_back_private(first: &mut TestAppContext, second: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let mut a = rig(first, dir.path(), &[("a.txt", "hello\n")]);
    let path = a.project.join("a.txt");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    a.open("a.txt");
    a.type_text("X");
    a.until("the recovery file", |r| !r.files().is_empty());
    assert_eq!(a.entries()[0].mode, Some(0o600));
    a.crash();
    std::fs::remove_file(&path).unwrap();
    std::fs::write(a.project.join("b.txt"), "b\n").unwrap();
    let mut b = rig(second, dir.path(), &[]);
    b.until("the question", |r| r.prompt().is_some());
    b.answer("Restore");
    b.until("the text", |r| r.tabs() == 1 && r.text() == "Xhello\n");
    b.cx.dispatch_action(Save);
    b.until("the file", |_| std::fs::read(&path).is_ok_and(|t| t == b"Xhello\n"));
    assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
}
