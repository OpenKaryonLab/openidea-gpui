//! The workspace in a headless window against a real host in a temp directory.

use gpui_kit::component::input::InputState;
use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, WindowOptions};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::workspace::{CloseTab, NextTab, PrevTab, Save, Workspace};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Rig {
    dir: tempfile::TempDir,
    ws: Entity<Workspace>,
    cx: VisualTestContext,
}

impl Rig {
    fn project(&self) -> PathBuf {
        self.dir.path().join("project")
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&Entity<Workspace>, &mut VisualTestContext) -> bool) {
        let ws = self.ws.clone();
        let end = Instant::now() + Duration::from_secs(20);
        while !done(&ws, &mut self.cx) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn open(&mut self, file: &Path) {
        let file = file.to_path_buf();
        self.cx.update(|window, cx| self.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        self.until("the tab", |ws, cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    }

    fn type_text(&mut self, text: &str) {
        let view = self.ws.read_with(&self.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
        let state = view.read_with(&self.cx, |v, _| v.state.clone());
        self.cx.update(|window, cx| state.update(cx, |s, cx| s.insert(text.to_owned(), window, cx)));
        self.cx.run_until_parked();
    }

    fn tabs(&self) -> usize {
        self.ws.read_with(&self.cx, |w, cx| w.editors().read(cx).tabs().len())
    }

    fn answer(&mut self, label: &'static str) {
        let overlay = self.ws.read_with(&self.cx, |w, _| w.overlay().clone());
        self.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
        self.cx.run_until_parked();
    }

    fn prompt(&self) -> Option<(String, Vec<&'static str>)> {
        let overlay = self.ws.read_with(&self.cx, |w, _| w.overlay().clone());
        overlay.read_with(&self.cx, |o, _| o.title().map(|t| (t.to_owned(), o.labels())))
    }
}

fn rig(cx: &mut TestAppContext, files: &[(&str, &str)]) -> Rig {
    rig_with(cx, files, |_| {})
}

fn rig_with(cx: &mut TestAppContext, files: &[(&str, &str)], prepare: impl FnOnce(&Dirs)) -> Rig {
    cx.executor().allow_parking();
    // On Windows the long form of %TEMP% (it can hold 8.3 names such as RUNNER~1), as the host spells a project.
    let temp = std::env::temp_dir();
    let temp = if cfg!(windows) { dunce::canonicalize(&temp).unwrap_or(temp) } else { temp };
    let dir = tempfile::tempdir_in(temp).unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    for (name, text) in files {
        std::fs::create_dir_all(project.join(name).parent().unwrap()).unwrap();
        std::fs::write(project.join(name), text).unwrap();
    }
    let dirs = Dirs::under(dir.path());
    prepare(&dirs);
    let start = project.clone();
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, dirs).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(start), window, cx))
        })
        .unwrap()
    });
    let mut rig = Rig { dir, ws, cx: VisualTestContext::from_window(handle, cx) };
    rig.until("the project", |ws, cx| ws.read_with(cx, |w, _| w.project().is_some()));
    rig
}

#[gpui_kit::test]
fn open_type_save_writes_the_bytes(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "hello\n")]);
    let file = rig.project().join("a.txt");
    rig.open(&file);
    rig.type_text("Привет 😀 ");
    rig.cx.dispatch_action(Save);
    rig.until("the file on disk", |_, _| std::fs::read(&file).unwrap() == "Привет 😀 hello\n".as_bytes());
    rig.until("a clean tab", |ws, cx| ws.read_with(cx, |w, cx| !w.active_editor(cx).unwrap().read(cx).is_dirty()));
}

#[gpui_kit::test]
fn closing_a_dirty_tab_asks_first(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "hello\n")]);
    let file = rig.project().join("a.txt");
    rig.open(&file);
    rig.type_text("X");
    rig.cx.dispatch_action(CloseTab);
    let (title, labels) = rig.prompt().expect("a prompt");
    assert_eq!(title, "Save changes to a.txt?");
    assert_eq!(labels, ["Save", "Don't Save", "Cancel"]);
    assert_eq!(rig.tabs(), 1);

    rig.answer("Cancel");
    assert!(rig.prompt().is_none());
    assert_eq!(rig.tabs(), 1);

    rig.cx.dispatch_action(CloseTab);
    rig.answer("Don't Save");
    assert_eq!(rig.tabs(), 0);
    assert_eq!(std::fs::read(&file).unwrap(), b"hello\n");
}

#[gpui_kit::test]
fn save_from_the_close_prompt_writes_and_closes(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "hello\n")]);
    let file = rig.project().join("a.txt");
    rig.open(&file);
    rig.type_text("X");
    rig.cx.dispatch_action(CloseTab);
    rig.answer("Save");
    rig.until("the tab to close", |ws, cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().is_empty()));
    assert_eq!(std::fs::read(&file).unwrap(), b"Xhello\n");
}

#[gpui_kit::test]
fn an_untrusted_project_stays_restricted_until_asked(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "x")]);
    assert!(!rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().trusted));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.trust_project(cx)));
    rig.until("trust", |ws, cx| ws.read_with(cx, |w, _| w.project().unwrap().trusted));
}

#[gpui_kit::test]
fn the_tree_lists_the_project_lazily(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", "x"), ("sub/b.txt", "y")], |dirs| {
        ide_gpui::session::ui_store(&dirs.data, "tree", &serde_json::json!({"compact": false}));
    });
    rig.until("the root listing", |ws, cx| ws.read_with(cx, |w, cx| w.tree().read(cx).visible() == ["sub", "a.txt"]));
    let sub = ide_core::real_path::resolve_real(&rig.project().join("sub"));
    assert!(!rig.ws.read_with(&rig.cx, |w, cx| w.tree().read(cx).is_loaded(&sub)));
    rig.cx.update(|window, cx| rig.ws.read(cx).tree().clone().update(cx, |t, cx| t.open_folder(&sub, window, cx)));
    rig.until("the expanded listing", |ws, cx| {
        ws.read_with(cx, |w, cx| w.tree().read(cx).visible() == ["sub", "b.txt", "a.txt"])
    });
}

#[gpui_kit::test]
fn the_compact_tree_prefetches_only_until_the_first_branch(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "x"), ("sub/b.txt", "y"), ("sub/deep/c.txt", "z")]);
    // The tree's own form of the path: real, without the `\\?\` that `canonicalize` adds on Windows.
    let sub = ide_core::real_path::resolve_real(&rig.project().join("sub"));
    // The default Compact Middle Packages option looks ahead for single-child folders.
    rig.until("the compact tree to inspect sub", |ws, cx| ws.read_with(cx, |w, cx| w.tree().read(cx).is_loaded(&sub)));
    assert_eq!(rig.visible(), ["sub", "a.txt"]);
    assert!(!rig.ws.read_with(&rig.cx, |w, cx| { w.tree().read(cx).is_loaded(&sub.join("deep")) }));
}

impl Rig {
    fn type_into_prompt(&mut self, text: &str) {
        let overlay = self.ws.read_with(&self.cx, |w, _| w.overlay().clone());
        let input: Entity<InputState> = overlay.read_with(&self.cx, |o, _| o.input().cloned().expect("a text field"));
        self.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx)));
    }

    fn type_inline(&mut self, text: &str) {
        let tree = self.ws.read_with(&self.cx, |w, _| w.tree().clone());
        let input = tree.read_with(&self.cx, |t, _| t.inline_input().expect("the name editor"));
        self.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx)));
        self.cx.simulate_keystrokes("enter");
        self.cx.run_until_parked();
    }

    fn visible(&self) -> Vec<String> {
        self.ws.read_with(&self.cx, |w, cx| w.tree().read(cx).visible())
    }

    fn text(&self) -> String {
        text_of(&self.ws, &self.cx)
    }
}

fn text_of(ws: &Entity<Workspace>, cx: &impl gpui_kit::AppContext) -> String {
    let view = ws.read_with(cx, |w, cx| w.active_editor(cx)).unwrap();
    view.read_with(cx, |v, cx| v.text(cx))
}

#[gpui_kit::test]
fn the_tree_creates_and_renames_items(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "x")]);
    rig.until("the listing", |ws, cx| ws.read_with(cx, |w, cx| w.tree().read(cx).visible() == ["a.txt"]));

    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.new_item(false, window, cx))));
    rig.type_inline("new.rs");
    rig.until("the new file", |ws, cx| ws.read_with(cx, |w, cx| w.tree().read(cx).visible() == ["a.txt", "new.rs"]));
    assert!(rig.project().join("new.rs").is_file());
    rig.until("its tab", |ws, cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));

    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.new_item(true, window, cx))));
    rig.type_inline("src");
    let src = rig.project().join("src");
    rig.until("the folder", |_, _| src.is_dir());

    let a = rig.project().join("a.txt");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.select(a.clone(), cx))));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.rename_selected(window, cx))));
    rig.type_into_prompt("b.txt");
    rig.answer("Rename");
    let b = rig.project().join("b.txt");
    rig.until("the rename", |_, _| b.is_file() && !a.exists());
}

/// The default disks of macOS and Windows ignore case: README.md is Readme.md itself, not a file in the way.
#[cfg(any(target_os = "macos", windows))]
#[gpui_kit::test]
fn a_rename_that_changes_only_the_case_goes_through(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("Readme.md", "x")]);
    rig.until("the listing", |ws, cx| ws.read_with(cx, |w, cx| w.tree().read(cx).visible() == ["Readme.md"]));
    let from = rig.project().join("Readme.md");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.select(from.clone(), cx))));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.rename_selected(window, cx))));
    rig.type_into_prompt("README.md");
    rig.answer("Rename");
    let dir = rig.project();
    let names = move || -> Vec<String> {
        let names = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned());
        names.filter(|n| n.eq_ignore_ascii_case("readme.md")).collect()
    };
    rig.until("the new case on disk", |_, _| names() == ["README.md"]);
    rig.until("the listing", |ws, cx| ws.read_with(cx, |w, cx| w.tree().read(cx).visible() == ["README.md"]));
}

#[gpui_kit::test]
fn a_renamed_tab_comes_back_when_the_watcher_closed_it_during_the_move(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "x")]);
    rig.until("the listing", |ws, cx| ws.read_with(cx, |w, cx| w.tree().read(cx).visible() == ["a.txt"]));
    let a = rig.project().join("a.txt");
    rig.open(&a);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.select(a.clone(), cx))));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.rename_selected(window, cx))));
    rig.type_into_prompt("b.txt");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    // The move starts, and the file system event about it closes the clean tab before the move reports back.
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Rename", window, cx)));
    rig.cx.update(|window, cx| editors.update(cx, |e, cx| e.forget_under(&a, window, cx)));
    let b = rig.project().join("b.txt");
    rig.until("the tab under the new name", |ws, cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().iter().any(|v| v.read(cx).path == b))
    });
}

#[gpui_kit::test]
fn one_undo_in_the_renamed_tab_takes_back_the_name_and_the_imports(cx: &mut TestAppContext) {
    let main = "import money\n\nprint(money.total())\n";
    let mut rig = rig(cx, &[("money.py", "def total():\n    return 1\n"), ("main.py", main)]);
    rig.until("the listing", |ws, cx| ws.read_with(cx, |w, cx| w.tree().read(cx).visible() == ["main.py", "money.py"]));
    let (money, price, main_py) =
        (rig.project().join("money.py"), rig.project().join("price.py"), rig.project().join("main.py"));
    let read = |p: &Path| std::fs::read_to_string(p).unwrap_or_default();
    rig.open(&money);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.select(money.clone(), cx))));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.rename_selected(window, cx))));
    rig.type_into_prompt("price.py");
    rig.answer("Rename");
    rig.until("the rename and its import", |_, _| price.is_file() && !money.exists() && read(&main_py) != main);
    rig.until("the tab of price.py", |ws, cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == price))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(gpui_kit::base::input::Undo);
    // As the file system event about the move does when it comes before the move reports back.
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|window, cx| editors.update(cx, |e, cx| e.forget_under(&price, window, cx)));
    rig.until("the undo", |_, _| money.is_file() && !price.exists() && read(&main_py) == main);
    rig.until("the tab of money.py", |ws, cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().iter().any(|v| v.read(cx).path == money))
    });
    assert_eq!(rig.tabs(), 1);
}

#[gpui_kit::test]
fn deleting_asks_for_confirmation(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "x")]);
    rig.until("the listing", |ws, cx| ws.read_with(cx, |w, cx| w.tree().read(cx).visible() == ["a.txt"]));
    let a = rig.project().join("a.txt");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.select(a.clone(), cx))));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.delete_selected(window, cx))));
    assert_eq!(rig.prompt().unwrap(), ("Delete a.txt?".to_owned(), vec!["Delete", "Cancel"]));
    rig.answer("Cancel");
    assert!(a.exists());
}

#[gpui_kit::test]
fn tabs_switch_and_close_others(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "A"), ("b.txt", "B")]);
    for name in ["a.txt", "b.txt"] {
        let file = rig.project().join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    }
    rig.until("two tabs", |ws, cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 2));
    rig.until("b active", |ws, cx| text_of(ws, cx) == "B");
    rig.cx.dispatch_action(PrevTab);
    assert_eq!(rig.text(), "A");
    rig.cx.dispatch_action(NextTab);
    assert_eq!(rig.text(), "B");
    let keep = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.editors().update(cx, |a, cx| a.close_others(&keep, window, cx)))
    });
    assert_eq!(rig.tabs(), 1);
    assert_eq!(rig.text(), "B");
    assert!(rig.visible().contains(&"a.txt".to_owned()));
}

#[gpui_kit::test]
fn a_clean_tab_follows_the_file_on_disk(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "one\n")]);
    let file = rig.project().join("a.txt");
    rig.open(&file);
    std::fs::write(&file, "one\ntwo\n").unwrap();
    rig.until("the reloaded text", |ws, cx| text_of(ws, cx) == "one\ntwo\n");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    assert!(!view.read_with(&rig.cx, |v, _| v.is_dirty()));
}

#[gpui_kit::test]
fn a_dirty_tab_keeps_its_text_and_reports_the_conflict(cx: &mut TestAppContext) {
    let mut rig = rig(cx, &[("a.txt", "one\n")]);
    let file = rig.project().join("a.txt");
    rig.open(&file);
    rig.type_text("mine ");
    std::fs::write(&file, "theirs\n").unwrap();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.until("the conflict", |_, cx| view.read_with(cx, |v, _| v.conflict.is_some()));
    assert_eq!(rig.text(), "mine one\n");
    assert!(view.read_with(&rig.cx, |v, _| v.is_dirty()));
}
