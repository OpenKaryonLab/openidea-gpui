//! Data-safety fixes: each goes through the real path (keys, clicks, a real host) and fails without its fix.

mod common;

use common::{Rig, rig_with};
use gpui_kit::component::input::{Paste, Position};
use gpui_kit::{AppContext as _, ClipboardItem, Entity, EntityInputHandler as _, TestAppContext};
use ide_core::{DocId, IdeResult, Pos, Range, TextEdit};
use ide_gpui::editor::{DocView, apply_format};
use ide_gpui::quick::OpenFile;
use ide_gpui::search::SearchPanel;
use ide_gpui::workspace::{CloseTab, Save};
use ide_host::{Host, ops};
use std::cell::Cell;
use std::future::Future;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

fn call<T: Send + 'static, F: Future<Output = IdeResult<T>> + Send + 'static>(
    rig: &mut Rig,
    f: impl FnOnce(Arc<Host>, Arc<str>) -> F + Send + 'static,
) -> T {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task = rig.cx.update(|_, cx| backend.call(cx, f));
    let (tx, rx) = std::sync::mpsc::channel();
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(tx.send(task.await))).detach());
    let mut out = None;
    rig.until("a host call", |_| {
        out = rx.try_recv().ok();
        out.is_some()
    });
    out.unwrap().unwrap()
}

fn wait_a_while(rig: &mut Rig, ms: u64) {
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    rig.until("the time to pass", |_| std::time::Instant::now() >= end);
}

fn open(rig: &mut Rig, name: &str, tabs: usize) {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == tabs));
}

fn view(rig: &Rig) -> Entity<DocView> {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
}

fn text(rig: &Rig) -> String {
    view(rig).read_with(&rig.cx, |v, cx| v.text(cx))
}

fn insert(rig: &mut Rig, text: &str) {
    insert_now(rig, text);
    rig.cx.run_until_parked();
}

fn insert_now(rig: &mut Rig, text: &str) {
    let state = view(rig).read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert(text.to_owned(), window, cx)));
}

fn doc(rig: &Rig) -> DocId {
    view(rig).read_with(&rig.cx, |v, _| v.doc)
}

fn host_text(rig: &mut Rig) -> (String, u32) {
    let doc = doc(rig);
    let info = call(rig, move |host, w| async move { ops::doc::doc_snapshot(&host, &w, doc).await });
    (info.text, info.version)
}

fn synced(rig: &mut Rig) {
    let view = view(rig);
    rig.until("the host to hold the text", |cx| {
        view.read_with(cx, |v, cx| v.sync_state(v.text(cx).len()) == Some(true))
    });
}

fn notice(rig: &Rig) -> Option<String> {
    rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).notice().map(|n| n.1.clone()))
}

fn rig_notice(cx: &mut gpui_kit::VisualTestContext, ws: &Entity<ide_gpui::workspace::Workspace>) -> bool {
    ws.read_with(cx, |w, cx| w.overlay().read(cx).notice().is_some_and(|n| n.1.starts_with("Not saved")))
}

fn answer(rig: &mut Rig, label: &'static str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
}

fn files(files: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static [u8])> {
    files.iter().map(|(n, t)| (*n, t.as_bytes())).collect()
}

#[gpui_kit::test]
fn replace_in_files_refuses_a_list_the_fields_no_longer_match(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "foobar\n"), ("b.txt", "foo\n")]));
    rig.trust();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let (backend, intel) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone()));
    let panel = rig.cx.update(|window, cx| cx.new(|cx| SearchPanel::new(overlay.clone(), backend, intel, window, cx)));
    let set = |rig: &mut Rig, input: Entity<gpui_kit::component::input::InputState>, text: &'static str| {
        rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value(text, window, cx)));
    };
    let (query, with) = panel.read_with(&rig.cx, |p, _| (p.query_input().clone(), p.replace_input().clone()));
    set(&mut rig, query.clone(), "foobar");
    set(&mut rig, with, "X");
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.start(window, cx)));
    let p = panel.clone();
    rig.until("the results", |cx| p.read_with(cx, |p, _| !p.is_running() && !p.groups().is_empty()));

    set(&mut rig, query, "foo");
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.replace_all(window, cx)));
    assert!(notice(&rig).is_some_and(|n| n.contains("Search again")), "{:?}", notice(&rig));
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).title().is_none()));
    wait_a_while(&mut rig, 200);
    assert_eq!(std::fs::read_to_string(rig.project().join("b.txt")).unwrap(), "foo\n");
    assert_eq!(std::fs::read_to_string(rig.project().join("a.txt")).unwrap(), "foobar\n");

    let include = panel.read_with(&rig.cx, |p, _| p.include_input().clone());
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.start(window, cx)));
    let p = panel.clone();
    rig.until("the second list", |cx| p.read_with(cx, |p, _| !p.is_running() && !p.groups().is_empty()));
    set(&mut rig, include, "*.md");
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.replace_all(window, cx)));
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).title().is_none()));
}

#[gpui_kit::test]
fn a_format_made_for_an_older_text_is_refused(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    open(&mut rig, "a.txt", 1);
    let (_, old) = host_text(&mut rig);
    insert(&mut rig, "X");
    synced(&mut rig);
    let path = rig.project().join("a.txt");
    let edit = TextEdit { range: Range::new(Pos::new(0, 0), Pos::new(0, 0)), new_text: "Y".into() };
    let (p, e) = (path.clone(), vec![edit.clone()]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task =
        rig.cx.update(|_, cx| backend.call(cx, move |host, w| async move { apply_format(&host, &w, p, e, old).await }));
    let (tx, rx) = std::sync::mpsc::channel();
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(tx.send(task.await))).detach());
    let mut out = None;
    rig.until("the refusal", |_| {
        out = rx.try_recv().ok();
        out.is_some()
    });
    let err = out.unwrap().unwrap_err();
    assert_eq!(err.message, "The file changed while formatting, try again");
    assert_eq!(text(&rig), "Xhello\n");
    let (_, now) = host_text(&mut rig);
    call(&mut rig, move |host, w| async move { apply_format(&host, &w, path, vec![edit], now).await });
    let v = view(&rig);
    rig.until("the format", |cx| v.read_with(cx, |v, cx| v.text(cx) == "YXhello\n"));
}

#[gpui_kit::test]
fn pasting_crlf_with_two_cursors_keeps_the_text(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "0123456789\nabcdef\n")]));
    open(&mut rig, "a.txt", 1);
    let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_selected_range(0..0, cx);
            s.add_selection(13..13, cx);
        });
        cx.write_to_clipboard(ClipboardItem::new_string("a\r\nb\r\nc".into()));
        let _ = window;
    });
    rig.cx.dispatch_action(Paste);
    rig.cx.run_until_parked();
    let expected = "a\nb\nc0123456789\naba\nb\nccdef\n";
    assert_eq!(text(&rig), expected);
    synced(&mut rig);
    assert_eq!(host_text(&mut rig).0, expected);
}

#[cfg(unix)]
#[gpui_kit::test]
fn opening_a_file_twice_shows_the_tab_and_leaks_no_reference(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("real.txt", "ab\ncdef\n")]));
    std::os::unix::fs::symlink(rig.project().join("real.txt"), rig.project().join("link.txt")).unwrap();
    open(&mut rig, "real.txt", 1);
    let link = rig.project().join("link.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(link, Some(Pos::new(1, 2)), window, cx)));
    wait_a_while(&mut rig, 500);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().len()), 1);
    assert_eq!(view(&rig).read_with(&rig.cx, |v, cx| v.cursor(cx)), Position { line: 1, character: 2 });
    insert(&mut rig, "X");
    rig.cx.dispatch_action(CloseTab);
    answer(&mut rig, "Don't Save");
    rig.cx.run_until_parked();
    open(&mut rig, "real.txt", 1);
    assert_eq!(text(&rig), "ab\ncdef\n");
}

#[gpui_kit::test]
fn text_typed_while_another_project_loads_is_kept(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    open(&mut rig, "a.txt", 1);
    let other = rig.dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("x.txt"), "x").unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_project(other.clone(), None, window, cx)));
    insert_now(&mut rig, "X");
    let ws = rig.ws.clone();
    rig.until("the other project", |cx| {
        ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("other")))
    });
    rig.cx.run_until_parked();
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().len()), 1);
    assert_eq!(text(&rig), "Xhello\n");
}

#[gpui_kit::test]
fn a_document_the_host_lost_ends_in_failed_not_in_a_loop(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    open(&mut rig, "a.txt", 1);
    let doc = doc(&rig);
    call(&mut rig, move |host, w| async move { ops::doc::doc_close(&host, &w, doc).await });
    insert(&mut rig, "X");
    let (v, ws) = (view(&rig), rig.ws.clone());
    rig.until("the failure", |cx| v.read_with(cx, |v, _| v.sync_failure().is_some()));
    rig.cx.dispatch_action(Save);
    rig.until("the notice", |cx| rig_notice(cx, &ws));
    assert!(notice(&rig).is_some_and(|n| n.starts_with("Not saved")), "{:?}", notice(&rig));
}

#[gpui_kit::test]
fn an_external_change_in_two_places_is_not_sent_back(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "one\ntwo\nthree\nfour\n")]));
    open(&mut rig, "a.txt", 1);
    let (_, before) = host_text(&mut rig);
    std::fs::write(rig.project().join("a.txt"), "ONE\ntwo\nthree\nFOUR\n").unwrap();
    let v = view(&rig);
    rig.until("the reload", |cx| v.read_with(cx, |v, cx| v.text(cx) == "ONE\ntwo\nthree\nFOUR\n"));
    wait_a_while(&mut rig, 400);
    let (host, after) = host_text(&mut rig);
    assert_eq!(host, "ONE\ntwo\nthree\nFOUR\n");
    assert_eq!(after, before + 1, "the editor sent edits of its own");
    assert!(!v.read_with(&rig.cx, |v, _| v.is_dirty()));
}

#[gpui_kit::test]
fn typing_and_multi_change_patches_converge_through_the_editor(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "alpha\nbeta\ngamma\ndelta\nepsilon\n")]));
    open(&mut rig, "a.txt", 1);
    let doc = doc(&rig);
    let mut seed = 0x2545F4914F6CDD1Du64;
    let mut below = move |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for step in 0..40 {
        if below(2) == 0 {
            let line = below(5) as u32;
            let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
            rig.cx.update(|window, cx| {
                state.update(cx, |s, cx| s.set_cursor_position(Position { line, character: 1 }, window, cx))
            });
            insert_now(&mut rig, ["q", "\u{1F600}", "Ж"][below(3)]);
        } else {
            let (text, _) = host_text(&mut rig);
            let lines = text.lines().count().max(2) as u32;
            let (a, b) = (below(lines as usize / 2) as u32, lines / 2 + below((lines - lines / 2) as usize) as u32);
            let edits: Vec<TextEdit> = [a, b]
                .into_iter()
                .map(|l| TextEdit { range: Range::new(Pos::new(l, 0), Pos::new(l, 0)), new_text: format!("<{step}>") })
                .collect();
            let project = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.project(&w.backend().window).unwrap());
            project.documents.apply_edits(doc, &edits).unwrap();
        }
        if below(3) == 0 {
            rig.cx.run_until_parked();
        }
    }
    synced(&mut rig);
    wait_a_while(&mut rig, 300);
    synced(&mut rig);
    assert_eq!(host_text(&mut rig).0, text(&rig));
}

#[gpui_kit::test]
fn a_patch_during_composition_waits_for_its_end(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    open(&mut rig, "a.txt", 1);
    let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_cursor_position(Position { line: 0, character: 0 }, window, cx);
            s.replace_and_mark_text_in_range(None, "\u{306B}", None, window, cx);
        })
    });
    std::fs::write(rig.project().join("a.txt"), "hello\nworld\n").unwrap();
    wait_a_while(&mut rig, 600);
    assert_eq!(text(&rig), "\u{306B}hello\n", "the patch must wait");
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| s.replace_text_in_range(None, "\u{306B}", window, cx));
    });
    let v = view(&rig);
    rig.until("the patch", |cx| v.read_with(cx, |v, cx| v.text(cx) == "\u{306B}hello\nworld\n"));
    synced(&mut rig);
    assert_eq!(host_text(&mut rig).0, "\u{306B}hello\nworld\n");
}

#[gpui_kit::test]
fn save_all_then_is_dropped_when_typing_went_on(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    open(&mut rig, "a.txt", 1);
    insert(&mut rig, "X");
    synced(&mut rig);
    let ran = Rc::new(Cell::new(false));
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    let flag = ran.clone();
    rig.cx.update(|_, cx| editors.update(cx, |a, cx| a.save_all_then(move |_, _| flag.set(true), cx)));
    insert_now(&mut rig, "Y");
    let v = view(&rig);
    rig.until("the first save", |cx| {
        std::fs::read_to_string(v.read_with(cx, |v, _| v.path.clone())).unwrap().starts_with('X')
    });
    wait_a_while(&mut rig, 300);
    rig.cx.dispatch_action(Save);
    rig.until("a clean tab", |cx| v.read_with(cx, |v, _| !v.is_dirty()));
    wait_a_while(&mut rig, 200);
    assert!(!ran.get(), "the old request ran after a later save");
}

#[gpui_kit::test]
fn a_rename_keeps_a_tab_typed_in_after_the_check(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    open(&mut rig, "a.txt", 1);
    let a = rig.project().join("a.txt");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let ws = rig.ws.clone();
    rig.until("the listing", |cx| ws.read_with(cx, |w, cx| w.tree().read(cx).visible() == ["a.txt"]));
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(a.clone(), cx);
            t.rename_selected(window, cx)
        })
    });
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned().unwrap());
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value("b.txt".to_owned(), window, cx)));
    answer(&mut rig, "Rename");
    insert_now(&mut rig, "X");
    let b = rig.project().join("b.txt");
    rig.until("the rename", |_| b.is_file());
    rig.cx.run_until_parked();
    wait_a_while(&mut rig, 300);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().len()), 1);
    assert_eq!(text(&rig), "Xhello\n");
}

#[gpui_kit::test]
fn a_reopened_file_does_not_attach_to_the_discarded_buffer(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    for _ in 0..5 {
        open(&mut rig, "a.txt", 1);
        insert(&mut rig, "X");
        rig.cx.dispatch_action(CloseTab);
        answer(&mut rig, "Don't Save");
        let file = rig.project().join("a.txt");
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
        assert_eq!(text(&rig), "hello\n");
        rig.cx.dispatch_action(CloseTab);
        rig.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn closing_the_last_tab_keeps_the_shortcuts_working(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.txt", 1);
    rig.cx.dispatch_action(CloseTab);
    rig.cx.run_until_parked();
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().len()), 0);
    assert!(rig.cx.update(|window, cx| window.is_action_available(&OpenFile, cx)));
    rig.cx.simulate_keystrokes("cmd-shift-o");
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    assert!(quick.read_with(&rig.cx, |q, _| q.is_open()));
    rig.cx.simulate_keystrokes("escape");
    assert!(rig.cx.update(|window, cx| window.is_action_available(&OpenFile, cx)));
}

fn git_cli(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn init_repo(rig: &Rig) -> PathBuf {
    let dir = rig.project();
    git_cli(&dir, &["init", "-q", "-b", "main"]);
    for args in
        [["config", "user.name", "T"], ["config", "user.email", "t@example.com"], ["config", "commit.gpgsign", "false"]]
    {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "first"]);
    dir
}

fn git_model(rig: &Rig) -> Entity<ide_gpui::git::Git> {
    rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone())
}

#[gpui_kit::test]
fn git_saves_unsaved_tabs_first_and_stops_when_that_fails(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n"), ("b.txt", "bee\n")]));
    rig.trust();
    let dir = init_repo(&rig);
    let git = git_model(&rig);
    let g = git.clone();
    rig.until("the repository", |cx| {
        g.read_with(cx, |g, _| g.repo == ide_gpui::git::RepoState::Repo && g.busy.is_none())
    });
    open(&mut rig, "a.txt", 1);
    insert(&mut rig, "X");
    synced(&mut rig);
    let a = dir.join("a.txt");
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.stage(vec![a], cx)));
    rig.until("the staged text", |_| git_cli(&dir, &["diff", "--cached", "--stat"]).contains("a.txt"));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "Xhello\n");
    let g = git.clone();
    rig.until("the model shows it staged", |cx| g.read_with(cx, |g, _| g.busy.is_none() && !g.staged().is_empty()));

    open(&mut rig, "b.txt", 2);
    let doc = doc(&rig);
    call(&mut rig, move |host, w| async move { ops::doc::doc_close(&host, &w, doc).await });
    insert(&mut rig, "Z");
    let (v, ws) = (view(&rig), rig.ws.clone());
    rig.until("the failure", |cx| v.read_with(cx, |v, _| v.sync_failure().is_some()));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.commit("second".into(), false, cx)));
    rig.until("the notice", |cx| overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text.starts_with("Not saved"))));
    wait_a_while(&mut rig, 300);
    assert_eq!(git_cli(&dir, &["rev-list", "--count", "HEAD"]).trim(), "1");
}

#[gpui_kit::test]
fn a_click_outside_closes_quick_open(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.simulate_keystrokes("cmd-shift-o");
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    assert!(quick.read_with(&rig.cx, |q, _| q.is_open()));
    rig.cx.simulate_click(gpui_kit::point(gpui_kit::px(900.), gpui_kit::px(650.)), gpui_kit::Modifiers::none());
    assert!(!quick.read_with(&rig.cx, |q, _| q.is_open()));
}

#[gpui_kit::test]
fn the_active_tab_stays_in_view_with_many_tabs(cx: &mut TestAppContext) {
    let names: Vec<String> = (0..25).map(|i| format!("a-long-file-name-{i}.txt")).collect();
    let owned: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
    let mut rig = rig_with(cx, &owned);
    for (i, name) in names.iter().enumerate() {
        open(&mut rig, name, i + 1);
    }
    rig.cx.run_until_parked();
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.until("the active tab in view", |cx| {
        editors.update(cx, |_, cx| cx.notify());
        editors.read_with(cx, |a, _| a.active_tab_visible())
    });
    rig.cx.update(|_, cx| editors.update(cx, |a, cx| a.activate(0, cx)));
    rig.until("the first tab in view", |cx| {
        editors.update(cx, |_, cx| cx.notify());
        editors.read_with(cx, |a, _| a.active_tab_visible())
    });
}

#[gpui_kit::test]
fn a_binary_file_says_why_it_is_empty(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("pic.bin", &[0u8, 159, 146, 150, 0, 1, 2, 0][..])]);
    open(&mut rig, "pic.bin", 1);
    assert_eq!(
        view(&rig).read_with(&rig.cx, |v, _| v.note()),
        Some("This file appears to be binary and is shown read-only.")
    );
}

#[gpui_kit::test]
fn a_blocked_checkout_raises_a_notice(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "one\n")]));
    rig.trust();
    let dir = init_repo(&rig);
    git_cli(&dir, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(dir.join("a.txt"), "two\n").unwrap();
    git_cli(&dir, &["commit", "-q", "-am", "two"]);
    git_cli(&dir, &["checkout", "-q", "main"]);
    std::fs::write(dir.join("a.txt"), "three\n").unwrap();
    let git = git_model(&rig);
    let g = git.clone();
    rig.until("the repository", |cx| {
        g.read_with(cx, |g, _| g.repo == ide_gpui::git::RepoState::Repo && g.busy.is_none())
    });
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.checkout("feature".into(), cx)));
    let ws = rig.ws.clone();
    rig.until("the notice", |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).notice().is_some_and(|n| n.1.starts_with("Checkout blocked")))
    });
}

#[gpui_kit::test]
fn terminal_input_arrives_in_order(cx: &mut TestAppContext) {
    use ide_gpui::term::TermPanel;
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let weak = rig.ws.downgrade();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let panel = rig.cx.update(|window, cx| {
        let panel = cx.new(|cx| TermPanel::new(weak, backend, cx));
        panel.update(cx, |p, cx| p.new_tab(common::test_shell(), window, cx));
        panel
    });
    let p = panel.clone();
    rig.until("the shell", |cx| p.read_with(cx, |p, _| p.terminal_id(0).is_some()));
    let view = panel.read_with(&rig.cx, |p, _| p.active_view().unwrap().clone());
    let line: String = (0..400).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
    let read = if cfg!(windows) { "$a = Read-Host 'ASK'; \"GOT=$a\"\r" } else { "read a; echo GOT=$a\r" };
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.write(read.into(), cx)));
    // Keys typed before PowerShell's Read-Host starts reading do not reach it: type once it asks.
    if cfg!(windows) {
        let v = view.clone();
        rig.until("the question", |cx| v.read_with(cx, |v, _| v.text().contains("ASK:")));
    }
    rig.cx.update(|_, cx| {
        for c in line.chars() {
            view.update(cx, |v, cx| v.write(c.to_string(), cx));
        }
        view.update(cx, |v, cx| v.write("\r".into(), cx));
    });
    let want = format!("GOT={line}");
    let v = view.clone();
    rig.until("the echo", |cx| v.read_with(cx, |v, _| v.text().replace('\n', "").contains(&want)));
}
