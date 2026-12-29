//! The project tree: header buttons, follow the editor, multiple selection, keys and speed search, context menu, new item.

mod common;

use gpui_kit::{
    AppContext as _, Bounds, Entity, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, WindowOptions,
    point, px,
};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::tree::Tree;
use ide_gpui::workspace::Workspace;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Rig {
    ws: Entity<Workspace>,
    cx: VisualTestContext,
    project: PathBuf,
    _dir: tempfile::TempDir,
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

    fn tree(&self) -> Entity<Tree> {
        self.ws.read_with(&self.cx, |w, _| w.tree().clone())
    }

    fn visible(&self) -> Vec<String> {
        self.tree().read_with(&self.cx, |t, _| t.visible())
    }

    fn selection(&self) -> Vec<String> {
        let names = |p: Vec<PathBuf>| p.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        self.tree().read_with(&self.cx, |t, _| names(t.selection()))
    }

    fn focus_tree(&mut self) {
        let tree = self.tree();
        self.cx.update(|window, cx| {
            let handle = gpui_kit::Focusable::focus_handle(tree.read(cx), cx);
            window.focus(&handle, cx)
        });
        self.cx.run_until_parked();
    }

    fn bounds(&mut self, selector: &'static str) -> Bounds<Pixels> {
        self.cx.run_until_parked();
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
        self.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no element {selector}"))
    }

    fn click_with(&mut self, selector: &'static str, modifiers: Modifiers) {
        let at = self.bounds(selector).center();
        self.cx.simulate_click(at, modifiers);
        self.cx.run_until_parked();
    }

    fn click(&mut self, selector: &'static str) {
        self.click_with(selector, Modifiers::none());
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

fn rig(cx: &mut TestAppContext) -> Rig {
    rig_with(cx, |_| {})
}

fn rig_with(cx: &mut TestAppContext, layout: impl FnOnce(&std::path::Path)) -> Rig {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(project.join("sub")).unwrap();
    std::fs::create_dir_all(project.join(".git")).unwrap();
    for name in ["a.txt", "b.txt", "bee.txt", "sub/c.txt"] {
        std::fs::write(project.join(name), name).unwrap();
    }
    std::fs::write(project.join("sub/job.py"), "if __name__ == \"__main__\":\n    pass\n").unwrap();
    layout(&project);
    // As the host spells it: `std` gives `\\?\` paths on Windows.
    let project = dunce::canonicalize(&project).unwrap();
    let (start, base) = (project.clone(), dir.path().to_path_buf());
    ide_gpui::trust::record_restricted(&Dirs::under(&base).data, &project);
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        ide_gpui::keymap::bind(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(start), window, cx))
        })
        .unwrap()
    });
    let mut rig = Rig { ws, cx: VisualTestContext::from_window(handle, cx), project, _dir: dir };
    rig.until("the listing", |r| r.visible().iter().any(|n| n == "bee.txt"));
    let base: Vec<String> =
        rig.visible().into_iter().filter(|n| ["sub", "a.txt", "b.txt", "bee.txt"].contains(&n.as_str())).collect();
    assert_eq!(base, ["sub", "a.txt", "b.txt", "bee.txt"]);
    rig
}

#[gpui_kit::test]
fn the_header_collapses_and_the_tree_follows_the_editor(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.click("tree-row-0");
    rig.until("sub open", |r| r.visible().contains(&"c.txt".to_owned()));
    rig.click("tree-collapse");
    assert_eq!(rig.visible(), ["sub", "a.txt", "b.txt", "bee.txt"]);

    rig.click("tree-options-button");
    rig.click("tree-options-20");
    assert!(rig.tree().read_with(&rig.cx, |t, _| t.autoscroll()));
    assert!(rig.cx.debug_bounds("tree-locate").is_none(), "Select Opened File hides while the tree follows");
    let file = rig.project.join("sub/c.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("the file selected in the tree", |r| {
        r.selection() == ["c.txt"] && r.visible().contains(&"c.txt".to_owned())
    });
}

#[gpui_kit::test]
fn several_rows_are_selected_and_deleted_together(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.click("tree-row-1");
    rig.click_with("tree-row-3", Modifiers::shift());
    assert_eq!(rig.selection(), ["a.txt", "b.txt", "bee.txt"]);
    rig.click_with("tree-row-2", Modifiers::command());
    assert_eq!(rig.selection(), ["a.txt", "bee.txt"]);
    rig.focus_tree();
    rig.cx.simulate_keystrokes("delete");
    assert_eq!(rig.prompt().as_deref(), Some("Delete 2 items?"));
    rig.answer("Delete");
    rig.until("the files to go", |r| !r.project.join("a.txt").exists() && !r.project.join("bee.txt").exists());
    assert!(rig.project.join("b.txt").exists());
}

#[gpui_kit::test]
fn arrow_keys_and_speed_search_move_the_selection(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    run_command(&mut rig, ide_gpui::tree::cmd::PREVIEW_TAB);
    rig.click("tree-row-1");
    rig.until("the preview", |r| r.ws.read_with(&r.cx, |w, cx| w.editors().read(cx).active().is_some()));
    rig.focus_tree();
    rig.cx.simulate_keystrokes("down");
    assert_eq!(rig.selection(), ["b.txt"]);
    rig.cx.simulate_keystrokes("home right");
    rig.until("sub open", |r| r.visible().contains(&"c.txt".to_owned()));
    rig.cx.simulate_keystrokes("right");
    assert_eq!(rig.selection(), ["c.txt"]);
    rig.cx.simulate_keystrokes("left left");
    assert!(!rig.visible().contains(&"c.txt".to_owned()));
    rig.cx.simulate_keystrokes("b e");
    assert_eq!(rig.tree().read_with(&rig.cx, |t, _| t.query().to_owned()), "be");
    assert_eq!(rig.selection(), ["bee.txt"]);
    rig.cx.simulate_keystrokes("backspace backspace escape");
    assert!(rig.tree().read_with(&rig.cx, |t, _| t.query().is_empty()));
    assert!(rig.project.join("bee.txt").exists(), "Backspace edited the search, it deleted nothing");
}

#[gpui_kit::test]
fn speed_search_text_is_dropped_when_the_tree_loses_focus(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.click("tree-row-1");
    rig.focus_tree();
    rig.cx.simulate_keystrokes("b e");
    assert_eq!(rig.tree().read_with(&rig.cx, |t, _| t.query().to_owned()), "be");
    let rig_ws = rig.ws.clone();
    rig.cx.update(|window, cx| {
        let other = gpui_kit::Focusable::focus_handle(rig_ws.read(cx), cx);
        window.focus(&other, cx)
    });
    rig.cx.simulate_mouse_move(point(px(1.), px(1.)), None, Modifiers::none());
    rig.cx.run_until_parked();
    let tree = rig.tree();
    let on = rig.cx.update(|window, cx| gpui_kit::Focusable::focus_handle(tree.read(cx), cx).is_focused(window));
    assert!(!on, "tree still focused");
    assert!(rig.tree().read_with(&rig.cx, |t, _| t.query().is_empty()));
}

#[gpui_kit::test]
fn the_context_menu_and_the_new_popup_work(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let at = rig.bounds("tree-row-2").center();
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(rig.selection(), ["b.txt"]);
    rig.click("tree-menu-10");
    assert_eq!(rig.prompt().as_deref(), Some("Delete b.txt?"));
    rig.answer("Cancel");

    rig.focus_tree();
    rig.cx.simulate_keystrokes("ctrl-enter");
    rig.click("tree-new-0");
    let input = rig.tree().read_with(&rig.cx, |t, _| t.inline_input()).expect("the name editor");
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value("made.txt".to_owned(), window, cx)));
    rig.cx.simulate_keystrokes("enter");
    rig.until("the new file", |r| r.project.join("made.txt").is_file());
}

#[gpui_kit::test]
fn an_item_of_a_submenu_runs_and_a_click_outside_closes_the_menu(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let file = rig.project.join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("the tab", |r| r.ws.read_with(&r.cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    right_click(&mut rig, "tree-row-0");
    let new = rig.bounds("tree-menu-sub-0").center();
    rig.cx.simulate_mouse_move(new, None, Modifiers::none());
    rig.cx.run_until_parked();
    rig.click("tree-menu-0-0");
    for _ in 0..40 {
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    rig.cx.simulate_input("made.txt");
    rig.cx.simulate_keystrokes("enter");
    rig.until("the new file", |r| r.project.join("sub/made.txt").is_file());

    right_click(&mut rig, "tree-row-2");
    assert!(rig.cx.debug_bounds("tree-menu-10").is_some());
    let outside = point(px(1400.), px(500.));
    rig.cx.simulate_click(outside, Modifiers::none());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("tree-menu-10").is_none(), "a click outside closes the menu");
}

#[gpui_kit::test]
fn from_template_in_the_new_menu_offers_every_template_even_without_its_build_file(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let name = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let rust = ide_gpui::newfile::TEMPLATES.iter().position(|t| t.name == "Rust File").unwrap();
    let kinds = ide_gpui::newfile::TEMPLATES[rust].kinds;
    let structure = kinds.iter().position(|k| k.label == "Struct").unwrap();
    assert!(!rig.project.join("Cargo.toml").exists());
    right_click(&mut rig, "tree-row-0");
    let hover = |rig: &mut Rig, selector: &'static str| {
        let at = rig.bounds(selector).center();
        rig.cx.simulate_mouse_move(at, None, Modifiers::none());
        rig.cx.run_until_parked();
    };
    hover(&mut rig, "tree-menu-sub-0");
    let from = (2..40)
        .rfind(|m| rig.cx.debug_bounds(name(format!("tree-menu-0-sub-{m}"))).is_some())
        .expect("the From Template submenu");
    hover(&mut rig, name(format!("tree-menu-0-sub-{from}")));
    hover(&mut rig, name(format!("tree-menu-0-{from}-sub-{rust}")));
    rig.click(name(format!("tree-menu-0-{from}-{rust}-{}", 1000 + rust * 16 + structure)));
    for _ in 0..40 {
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    rig.cx.simulate_input("made");
    rig.cx.simulate_keystrokes("enter");
    rig.until("the new file", |r| std::fs::metadata(r.project.join("sub/made.rs")).is_ok_and(|m| m.len() > 0));
    assert!(std::fs::read_to_string(rig.project.join("sub/made.rs")).unwrap().contains("pub struct"));
}

#[gpui_kit::test]
fn a_new_rust_module_is_declared_in_the_parent_the_user_picks(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, |project| {
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/lib.rs"), "").unwrap();
        std::fs::write(project.join("src/main.rs"), "fn main() {}").unwrap();
    });
    let rust = ide_gpui::newfile::TEMPLATES.iter().position(|t| t.name == "Rust File").unwrap();
    let make = |rig: &mut Rig, kind: usize, name: &str| {
        let tree = rig.tree();
        rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.new_from_template(rust, kind, window, cx)));
        rig.cx.run_until_parked();
        rig.cx.simulate_input(name);
        rig.cx.simulate_keystrokes("enter");
    };
    let read = |rig: &Rig, file: &str| std::fs::read_to_string(rig.project.join(file)).unwrap_or_default();
    make(&mut rig, 0, "src/net");
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.until("the parents", |r| chooser.read_with(&r.cx, |c, _| c.is_open()));
    assert!(!rig.project.join("src/net.rs").exists(), "nothing is made before the choice");
    rig.cx.simulate_keystrokes("down enter");
    rig.until("the module", |r| r.project.join("src/net.rs").is_file());
    rig.until("the declaration", |r| read(r, "src/main.rs") == "fn main() {}\nmod net;\n");
    assert_eq!(read(&rig, "src/lib.rs"), "");

    // One parent is no choice; a folder module sits in the folder of its name.
    rig.until("the module's tab", |r| active_is(r, "net.rs"));
    make(&mut rig, 1, "src/net/http");
    rig.until("the nested module", |r| r.project.join("src/net/http/mod.rs").is_file());
    rig.until("its declaration", |r| read(r, "src/net.rs").trim_end().ends_with("mod http;"));
}

#[gpui_kit::test]
fn a_resource_bundle_is_made_with_a_file_per_locale_and_keeps_existing_files(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, |project| {
        std::fs::create_dir_all(project.join("res")).unwrap();
        std::fs::write(project.join("res/messages.properties"), "a=1\n").unwrap();
    });
    let dir = rig.project.join("res");
    let ws = rig.ws.clone();
    let dialog =
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| ide_gpui::resbundle::open(w, dir.clone(), window, cx)));
    let fill = |rig: &mut Rig, name: &str, locales: &str| {
        rig.cx.update(|window, cx| {
            dialog.update(cx, |d, cx| {
                d.name.update(cx, |i, cx| i.set_value(name.to_owned(), window, cx));
                d.locales.update(cx, |i, cx| i.set_value(locales.to_owned(), window, cx));
                d.submit(window, cx);
            })
        });
        rig.cx.run_until_parked();
    };
    fill(&mut rig, "messages", "de, nowhere");
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.error.clone()).as_deref(), Some("Not a locale: nowhere"));
    assert!(!dir.join("messages_de.properties").exists());
    fill(&mut rig, "messages", "de, pt-br");
    rig.until("the files", |r| {
        let dir = r.project.join("res");
        dir.join("messages_de.properties").is_file() && dir.join("messages_pt_BR.properties").is_file()
    });
    assert_eq!(std::fs::read_to_string(dir.join("messages.properties")).unwrap(), "a=1\n");
}

#[gpui_kit::test]
fn clicking_a_submenu_row_opens_it_and_kotlin_class_creates_a_file(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let name = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let kotlin = ide_gpui::newfile::TEMPLATES.iter().position(|t| t.name == "Kotlin Class/File").unwrap();
    // The class template includes "File Header", which the user's file template settings fill.
    let config = Dirs::under(rig._dir.path()).config;
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join(ide_gpui::newfile::SETTINGS_FILE),
        r#"{"includes": {"File Header": "/** $NAME$ of $PROJECT_NAME$ */"}}"#,
    )
    .unwrap();
    right_click(&mut rig, "tree-row-0");
    rig.click("tree-menu-sub-0");
    let from = (2..40)
        .rfind(|m| rig.cx.debug_bounds(name(format!("tree-menu-0-sub-{m}"))).is_some())
        .expect("a click opens the New submenu");
    rig.click(name(format!("tree-menu-0-sub-{from}")));
    rig.click(name(format!("tree-menu-0-{from}-sub-{kotlin}")));
    rig.click(name(format!("tree-menu-0-{from}-{kotlin}-{}", 1000 + kotlin * 16)));
    for _ in 0..40 {
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
    rig.cx.simulate_input("Thing");
    rig.cx.simulate_keystrokes("enter");
    rig.until("the new file", |r| std::fs::metadata(r.project.join("sub/Thing.kt")).is_ok_and(|m| m.len() > 0));
    let text = std::fs::read_to_string(rig.project.join("sub/Thing.kt")).unwrap();
    assert!(text.contains("/** Thing of project */\nclass Thing"), "{text}");
}

fn right_click(rig: &mut Rig, selector: &'static str) {
    let at = rig.bounds(selector).center();
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    rig.cx.run_until_parked();
}

fn run_command(rig: &mut Rig, command: usize) {
    let tree = rig.tree();
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.run_command(command, window, cx)));
    rig.cx.run_until_parked();
}

fn type_destination(rig: &mut Rig, text: &str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned()).expect("the destination field");
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx)));
}

#[gpui_kit::test]
fn move_and_copy_ask_for_the_target_directory(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    right_click(&mut rig, "tree-row-3");
    assert_eq!(rig.selection(), ["bee.txt"]);
    run_command(&mut rig, 16);
    assert_eq!(rig.prompt().as_deref(), Some("Move file 'bee.txt'"));
    type_destination(&mut rig, "sub");
    rig.answer("Refactor");
    rig.until("the move", |r| r.project.join("sub/bee.txt").is_file() && !r.project.join("bee.txt").exists());

    right_click(&mut rig, "tree-row-1");
    run_command(&mut rig, 17);
    assert_eq!(rig.prompt().as_deref(), Some("Copy file 'a.txt'"));
    type_destination(&mut rig, "sub");
    rig.answer("OK");
    rig.until("the copy", |r| r.project.join("sub/a.txt").is_file() && r.project.join("a.txt").is_file());
}

#[gpui_kit::test]
fn f6_and_f5_open_the_move_and_copy_dialogs_of_the_tree(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    right_click(&mut rig, "tree-row-3");
    rig.cx.simulate_keystrokes("escape");
    rig.focus_tree();
    rig.cx.simulate_keystrokes("f6");
    assert_eq!(rig.prompt().as_deref(), Some("Move file 'bee.txt'"));
    rig.answer("Cancel");
    rig.focus_tree();
    rig.cx.simulate_keystrokes("f5");
    assert_eq!(rig.prompt().as_deref(), Some("Copy file 'bee.txt'"));
}

#[gpui_kit::test]
fn the_context_menu_of_a_file_with_main_runs_it_and_a_folder_opens_a_terminal(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.trust_project(cx)));
    let ws = rig.ws.clone();
    rig.until("trust", |r| ws.read_with(&r.cx, |w, _| w.project().is_some_and(|p| p.trusted)));
    right_click(&mut rig, "tree-row-0");
    assert!(rig.cx.debug_bounds("tree-menu-14").is_none(), "a folder has nothing to run");
    run_command(&mut rig, 13);
    let term = rig.ws.read_with(&rig.cx, |w, _| w.terminal().clone());
    rig.until("the terminal tab", |r| term.read_with(&r.cx, |t, _| t.tab_count() == 1));

    let tree = rig.tree();
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.expand_selected(window, cx)));
    rig.until("the folder", |r| r.visible().contains(&"job.py".to_owned()));
    let row = rig.visible().iter().position(|n| n == "job.py").unwrap();
    let selector: &'static str = Box::leak(format!("tree-row-{row}").into_boxed_str());
    right_click(&mut rig, selector);
    rig.click("tree-menu-14");
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the run tab", |r| run.read_with(&r.cx, |run, _| run.tab_count() == 1));
}

#[gpui_kit::test]
fn rows_and_the_name_editor_are_as_wide_as_the_tree(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let row = rig.bounds("tree-row-1");
    assert!(row.size.width > px(180.), "a row fills the panel, not only its text: {row:?}");
    right_click(&mut rig, "tree-row-1");
    run_command(&mut rig, 0);
    let editor = rig.bounds("tree-inline");
    assert!(editor.size.width > px(120.), "the name editor has room for a name: {editor:?}");
}

#[gpui_kit::test]
fn the_root_row_names_the_project_and_the_vcs_folder_is_hidden(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    assert!(!rig.visible().contains(&".git".to_owned()));
    let (name, path) = rig.tree().read_with(&rig.cx, |t, _| t.root_label().expect("a root"));
    assert_eq!(name, "project");
    assert!(path.ends_with("project"));
    rig.click("tree-root");
    rig.until("collapsed", |r| r.visible().is_empty());
    rig.click("tree-root");
    rig.until("open again", |r| r.visible() == ["sub", "a.txt", "b.txt", "bee.txt"]);
}

#[gpui_kit::test]
fn moving_a_python_file_updates_the_imports_of_the_files_that_use_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    std::fs::write(rig.project.join("zutil.py"), "x = 1\n").unwrap();
    std::fs::write(rig.project.join("zmain.py"), "import zutil\nprint(zutil.x)\n").unwrap();
    rig.until("the files", |r| r.visible().contains(&"zutil.py".to_owned()));
    let row = rig.visible().iter().position(|n| n == "zutil.py").unwrap();
    let selector: &'static str = Box::leak(format!("tree-row-{row}").into_boxed_str());
    right_click(&mut rig, selector);
    assert!(rig.cx.debug_bounds("tree-menu-26").is_some(), "Find Usages is in the menu of a file");
    run_command(&mut rig, 16);
    type_destination(&mut rig, "sub");
    rig.answer("Refactor");
    rig.until("the move", |r| r.project.join("sub/zutil.py").is_file() && !r.project.join("zutil.py").exists());
    rig.until("the import", |r| {
        std::fs::read_to_string(r.project.join("zmain.py"))
            .is_ok_and(|t| t.contains("sub") && !t.contains("import zutil"))
    });
}

#[gpui_kit::test]
fn moving_two_python_files_together_both_arrive(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    std::fs::write(rig.project.join("zutil.py"), "x = 1\n").unwrap();
    std::fs::write(rig.project.join("zmain.py"), "import zutil\nprint(zutil.x)\n").unwrap();
    rig.until("the files", |r| r.visible().contains(&"zutil.py".to_owned()));
    let at = |rig: &Rig, name: &str| {
        let row = rig.visible().iter().position(|n| n == name).unwrap();
        let selector: &'static str = Box::leak(format!("tree-row-{row}").into_boxed_str());
        selector
    };
    let (main, util) = (at(&rig, "zmain.py"), at(&rig, "zutil.py"));
    rig.click(main);
    rig.click_with(util, Modifiers::shift());
    assert_eq!(rig.selection(), ["zmain.py", "zutil.py"]);
    right_click(&mut rig, util);
    run_command(&mut rig, 16);
    type_destination(&mut rig, "sub");
    rig.answer("Refactor");
    rig.until("the move", |r| r.project.join("sub/zutil.py").is_file() && r.project.join("sub/zmain.py").is_file());
    assert!(!rig.project.join("zmain.py").exists() && !rig.project.join("zutil.py").exists());
}

#[gpui_kit::test]
fn the_tool_buttons_stand_in_the_window_header_next_to_the_title_chevron(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let island = rig.cx.debug_bounds("island-Project").expect("the Project window");
    let header = island.top()..island.top() + ide_gpui::theme::metrics::header();
    for id in ["tree-locate", "tree-expand", "tree-collapse", "tree-options-button"] {
        let at = rig.cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}")).center();
        assert!(header.contains(&at.y), "{id} stands in the header");
    }
    rig.click("tree-title");
    assert!(rig.cx.debug_bounds("tree-options-20").is_some(), "the title chevron opens the options");
}

#[gpui_kit::test]
fn the_options_menu_shows_hidden_files_and_opens_with_a_single_click(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    assert!(!rig.visible().contains(&".git".to_owned()));
    rig.click("tree-options-button");
    rig.click("tree-options-27");
    assert!(rig.visible().contains(&".git".to_owned()));
    rig.click("tree-options-button");
    rig.click("tree-options-29");
    let name = rig.visible().iter().position(|n| n == "a.txt").unwrap();
    rig.click(["tree-row-0", "tree-row-1", "tree-row-2", "tree-row-3", "tree-row-4"][name]);
    let ws = rig.ws.clone();
    rig.until("the file opened by one click", |r| {
        ws.read_with(&r.cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with("a.txt")))
    });
}

#[gpui_kit::test]
fn the_options_are_kept(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.click("tree-options-button");
    rig.click("tree-options-29");
    rig.click("tree-options-button");
    rig.click("tree-options-31");
    let kept = kept_options(&rig);
    assert_eq!(kept["single_click_open"], true);
    assert_eq!(kept["preview_tab"], false);
    assert_eq!(kept["show_root_paths"], false);
    assert!(rig.cx.debug_bounds("tree-root").is_some());
}

fn kept_options(rig: &Rig) -> serde_json::Value {
    let data = Dirs::under(rig._dir.path()).data;
    ide_gpui::session::ui_load(&data, "tree").expect("the options file")
}

fn click_file(rig: &mut Rig, name: &str) {
    let at = rig.visible().iter().position(|n| n == name).unwrap();
    rig.click(["tree-row-0", "tree-row-1", "tree-row-2", "tree-row-3", "tree-row-4"][at]);
}

fn active_is(rig: &Rig, name: &str) -> bool {
    rig.ws.read_with(&rig.cx, |w, cx| {
        w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.file_name().is_some_and(|n| n == name))
    })
}

fn preview_is(rig: &Rig, name: &str) -> bool {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).preview_path(cx)).is_some_and(|p| p.ends_with(name))
}

/// The options file of an earlier version, there before the window opens.
fn save_options(root: &std::path::Path, options: &serde_json::Value) {
    let data = Dirs::under(root.parent().unwrap()).data;
    std::fs::create_dir_all(&data).unwrap();
    ide_gpui::session::ui_store(&data, "tree", options);
}

#[gpui_kit::test]
fn a_saved_autoscroll_to_source_becomes_open_files_with_a_single_click(cx: &mut TestAppContext) {
    let saved = serde_json::json!({"autoscroll_to_source": true, "single_click_open": false, "preview_tab": false});
    let mut rig = rig_with(cx, |root| save_options(root, &saved));
    click_file(&mut rig, "a.txt");
    rig.until("the file shown by one click", |r| active_is(r, "a.txt"));
    assert!(!preview_is(&rig, "a.txt"), "a tab of its own");
    rig.click("tree-options-button");
    assert!(rig.cx.debug_bounds("tree-options-30").is_none(), "one option is left");
    rig.click("tree-options-29");
    let kept = kept_options(&rig);
    assert_eq!(kept["single_click_open"], false);
    assert!(kept.get("autoscroll_to_source").is_none(), "switching it off is not undone at the next start");
}

#[gpui_kit::test]
fn a_saved_preview_tab_stays_on(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, |root| save_options(root, &serde_json::json!({"preview_tab": true})));
    click_file(&mut rig, "a.txt");
    rig.until("the preview", |r| preview_is(r, "a.txt"));
}

#[gpui_kit::test]
fn a_row_dragged_onto_a_folder_asks_and_then_moves_into_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let from = rig.bounds("tree-row-1").center();
    let to = rig.bounds("tree-row-0").center();
    rig.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for step in 1..=4 {
        let at = point(from.x, from.y + (to.y - from.y) * (step as f32 / 4.));
        rig.cx.simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
    }
    rig.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(rig.prompt().as_deref(), Some("Move file 'a.txt'"));
    assert!(rig.project.join("a.txt").is_file(), "nothing moves before the dialog is confirmed");
    rig.answer("Refactor");
    rig.until("the file inside sub", |r| r.project.join("sub/a.txt").is_file() && !r.project.join("a.txt").exists());
}

#[gpui_kit::test]
fn a_row_dropped_onto_a_folder_with_alt_held_asks_to_copy_and_keeps_the_original(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let from = rig.bounds("tree-row-1").center();
    let to = rig.bounds("tree-row-0").center();
    let alt = Modifiers { alt: true, ..Default::default() };
    rig.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for step in 1..=4 {
        let at = point(from.x, from.y + (to.y - from.y) * (step as f32 / 4.));
        rig.cx.simulate_mouse_move(at, MouseButton::Left, if step == 4 { alt } else { Modifiers::none() });
    }
    rig.cx.simulate_modifiers_change(alt);
    rig.cx.simulate_mouse_up(to, MouseButton::Left, alt);
    rig.cx.run_until_parked();
    rig.cx.simulate_modifiers_change(Modifiers::none());
    assert_eq!(rig.prompt().as_deref(), Some("Copy file 'a.txt'"));
    rig.answer("OK");
    rig.until("the copy inside sub", |r| r.project.join("sub/a.txt").is_file());
    assert!(rig.project.join("a.txt").is_file(), "the original stays");
}

#[gpui_kit::test]
fn a_python_package_makes_a_folder_and_an_init_file_in_each_new_level(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| {
            w.tree().update(cx, |t, cx| t.new_package(ide_gpui::tree::PackageKind::Python, window, cx))
        })
    });
    let input = rig.tree().read_with(&rig.cx, |t, _| t.inline_input()).expect("the name editor");
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value("pkg.inner".to_owned(), window, cx)));
    rig.cx.simulate_keystrokes("enter");
    rig.until("an init file in each level", |r| {
        ["pkg/__init__.py", "pkg/inner/__init__.py"].iter().all(|f| r.project.join(f).is_file())
    });
}

#[gpui_kit::test]
fn the_new_popup_offers_file_templates_and_creates_the_file_from_one(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let json = ide_gpui::newfile::TEMPLATES.iter().position(|t| t.name == "JSON File").unwrap();
    rig.focus_tree();
    rig.cx.simulate_keystrokes("ctrl-enter");
    let selector: &'static str = Box::leak(format!("tree-new-{}", 1000 + json * 16).into_boxed_str());
    rig.click(selector);
    let input = rig.tree().read_with(&rig.cx, |t, _| t.inline_input()).expect("the name editor");
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value("settings".to_owned(), window, cx)));
    rig.cx.simulate_keystrokes("enter");
    rig.until("the new file", |r| std::fs::metadata(r.project.join("settings.json")).is_ok_and(|m| m.len() > 0));
    assert_eq!(std::fs::read_to_string(rig.project.join("settings.json")).unwrap(), "{\n  \n}\n");
}

#[gpui_kit::test]
fn a_kotlin_class_in_a_gradle_project_is_made_with_its_package_folders(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    std::fs::create_dir_all(rig.project.join("src/main/kotlin")).unwrap();
    std::fs::write(rig.project.join("build.gradle.kts"), "").unwrap();
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.tree().update(cx, |t, cx| t.new_from_template(0, 0, window, cx)))
    });
    let input = rig.tree().read_with(&rig.cx, |t, _| t.inline_input()).expect("the name editor");
    rig.cx.update(|window, cx| {
        input.update(cx, |s, cx| s.set_value("src.main.kotlin.com.acme.Greeter".to_owned(), window, cx))
    });
    rig.cx.simulate_keystrokes("enter");
    let file = rig.project.join("src/main/kotlin/com/acme/Greeter.kt");
    rig.until("the class", |_| std::fs::metadata(&file).is_ok_and(|m| m.len() > 0));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "package com.acme\n\nclass Greeter {\n    \n}\n");
}

fn compact_layout(project: &std::path::Path) {
    std::fs::create_dir_all(project.join("pkg/a/b")).unwrap();
    std::fs::write(project.join("pkg/a/b/d.txt"), "d").unwrap();
    std::fs::create_dir_all(project.join("src/main/kotlin/com/acme/orders")).unwrap();
    std::fs::write(project.join("src/main/kotlin/com/acme/orders/Order.kt"), "").unwrap();
}

#[gpui_kit::test]
fn flatten_packages_lists_each_package_of_a_source_root_by_its_qualified_name(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, |project| {
        std::fs::write(project.join("pom.xml"), "<project/>").unwrap();
        let java = project.join("src/main/java");
        for dir in ["com/acme/orders/api", "com/acme/META-INF"] {
            std::fs::create_dir_all(java.join(dir)).unwrap();
        }
        for file in ["Main.java", "com/acme/App.java", "com/acme/META-INF/x.txt", "com/acme/orders/api/Api.java"] {
            std::fs::write(java.join(file), "").unwrap();
        }
    });
    let has = |r: &Rig, names: &[&str]| names.iter().all(|n| r.visible().iter().any(|v| v == n));
    rig.until("the source root", |r| r.visible().contains(&"src/main/java".to_owned()));
    let row = rig.visible().iter().position(|n| n == "src/main/java").unwrap();
    rig.click(Box::leak(format!("tree-row-{row}").into_boxed_str()));
    run_command(&mut rig, 86);
    rig.until("the packages", |r| has(r, &["com.acme", "com.acme.orders.api", "Main.java"]));
    assert!(!has(&rig, &["com.acme.orders"]), "a package that only holds packages is left out");

    let row = rig.visible().iter().position(|n| n == "com.acme").unwrap();
    rig.click(Box::leak(format!("tree-row-{row}").into_boxed_str()));
    rig.until("the content of the package", |r| has(r, &["App.java", "META-INF"]));
    assert!(!has(&rig, &["orders"]), "its packages have rows of their own");

    run_command(&mut rig, 41);
    rig.until("the middle packages", |r| has(r, &["com", "com.acme.orders"]));
    let api = rig.project.join("src/main/java/com/acme/orders/api");
    let orders = api.parent().unwrap().to_path_buf();
    rig.tree().read_with(&rig.cx, |t, _| {
        assert_eq!(t.visible_depth(&api), t.visible_depth(&orders));
        assert!(t.reads_empty(&orders), "nothing to open below it");
    });
    run_command(&mut rig, 86);
    rig.until("the folders again", |r| has(r, &["orders"]) && !has(r, &["com.acme"]));
}

#[gpui_kit::test]
fn single_child_folders_show_as_one_row_that_opens_and_closes_as_one(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, compact_layout);
    rig.until("the chain", |r| r.visible().contains(&"pkg/a/b".to_owned()));
    rig.until("the source chain", |r| r.visible().contains(&"src/main/kotlin".to_owned()));
    let row = rig.visible().iter().position(|n| n == "pkg/a/b").unwrap();
    rig.click(Box::leak(format!("tree-row-{row}").into_boxed_str()));
    rig.until("the file of the opened chain", |r| r.visible().contains(&"d.txt".to_owned()));
    rig.click(Box::leak(format!("tree-row-{row}").into_boxed_str()));
    assert!(!rig.visible().contains(&"d.txt".to_owned()));

    let row = rig.visible().iter().position(|n| n == "src/main/kotlin").unwrap();
    rig.click(Box::leak(format!("tree-row-{row}").into_boxed_str()));
    rig.until("the package chain", |r| r.visible().contains(&"com.acme.orders".to_owned()));

    run_command(&mut rig, 41);
    rig.until("the plain folders", |r| {
        r.visible().contains(&"pkg".to_owned()) && r.visible().contains(&"src".to_owned())
    });
}

#[gpui_kit::test]
fn a_new_item_in_an_opened_chain_row_draws_its_name_editor_and_turning_compact_off_keeps_the_chain_open(
    cx: &mut TestAppContext,
) {
    let mut rig = rig_with(cx, compact_layout);
    rig.until("the source chain", |r| r.visible().contains(&"src/main/kotlin".to_owned()));
    let row = rig.visible().iter().position(|n| n == "src/main/kotlin").unwrap();
    rig.click(Box::leak(format!("tree-row-{row}").into_boxed_str()));
    rig.until("the package chain", |r| r.visible().contains(&"com.acme.orders".to_owned()));
    let row = rig.visible().iter().position(|n| n == "com.acme.orders").unwrap();
    rig.click(Box::leak(format!("tree-row-{row}").into_boxed_str()));
    rig.until("the chain open", |r| r.visible().contains(&"Order.kt".to_owned()));

    let kotlin = ide_gpui::newfile::TEMPLATES.iter().position(|t| t.name == "Kotlin Class/File").unwrap();
    let tree = rig.tree();
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.new_from_template(kotlin, 0, window, cx)));
    rig.cx.run_until_parked();
    rig.bounds("tree-inline");
    assert!(rig.visible().contains(&"Order.kt".to_owned()), "the folders stay open: {:?}", rig.visible());

    rig.cx.simulate_keystrokes("escape");
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.run_command(41, window, cx)));
    rig.cx.run_until_parked();
    assert!(rig.visible().contains(&"orders".to_owned()), "the plain folders stay open: {:?}", rig.visible());
    assert!(rig.visible().contains(&"Order.kt".to_owned()));
}

#[gpui_kit::test]
fn a_single_click_opens_a_normal_tab_when_files_open_with_a_single_click(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.click("tree-options-button");
    rig.click("tree-options-29");
    let a = rig.visible().iter().position(|n| n == "a.txt").unwrap();
    rig.click(["tree-row-0", "tree-row-1", "tree-row-2", "tree-row-3", "tree-row-4"][a]);
    rig.until("the tab", |r| {
        r.ws.read_with(&r.cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with("a.txt")))
    });
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).preview_path(cx)).is_none());
}

#[gpui_kit::test]
fn a_file_inside_a_compacted_chain_is_revealed_and_selected(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, compact_layout);
    rig.until("the chain", |r| r.visible().contains(&"pkg/a/b".to_owned()));
    let file = rig.project.join("pkg/a/b/d.txt");
    let tree = rig.tree();
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.select_opened(&file, window, cx)));
    rig.until("the file selected", |r| r.selection() == ["d.txt"]);
    assert!(rig.visible().contains(&"pkg/a/b".to_owned()));
}

#[gpui_kit::test]
fn files_dropped_from_the_finder_onto_a_folder_are_copied_in(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let outside = rig._dir.path().join("outside.txt");
    std::fs::write(&outside, "from finder").unwrap();
    let at = rig.bounds("tree-row-0").center();
    rig.cx.simulate_event(gpui_kit::FileDropEvent::Entered {
        position: at,
        paths: gpui_kit::ExternalPaths(vec![outside.clone()].into()),
    });
    rig.cx.simulate_event(gpui_kit::FileDropEvent::Submit { position: at });
    rig.cx.run_until_parked();
    rig.until("the copy", |r| r.project.join("sub/outside.txt").is_file());
    assert!(outside.is_file());
}

#[test]
fn a_drop_on_a_file_lands_in_its_folder() {
    let file = PathBuf::from("/p/sub/a.txt");
    assert_eq!(ide_gpui::tree::drop_dir(&file, false), Some(PathBuf::from("/p/sub")));
    assert_eq!(ide_gpui::tree::drop_dir(&file, true), Some(file));
}

#[gpui_kit::test]
fn a_workspace_member_outside_the_project_and_the_scratches_are_extra_roots(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, |project| {
        std::fs::write(project.join("Cargo.toml"), "[workspace]\nmembers = [\"../shared\", \"inner\"]\n").unwrap();
        std::fs::create_dir_all(project.join("../shared")).unwrap();
        std::fs::write(project.join("../shared/lib.rs"), "").unwrap();
    });
    rig.until("the extra roots", |r| {
        let extras = r.tree().read_with(&r.cx, |t, _| t.extra_roots());
        extras.len() == 3
    });
    let extras = rig.tree().read_with(&rig.cx, |t, _| t.extra_roots());
    assert_eq!(extras[0].0, "shared");
    let tail = format!("{}shared", std::path::MAIN_SEPARATOR);
    assert!(extras[0].1.as_deref().is_some_and(|p| p.ends_with(&tail)), "the path hint: {:?}", extras[0]);
    assert_eq!(extras[1], ("External Libraries".to_owned(), None));
    assert_eq!(extras[2], ("Scratches and Consoles".to_owned(), None));
    rig.click(Box::leak(format!("tree-row-{}", rig.visible().len()).into_boxed_str()));
    rig.until("the member opened", |r| {
        r.tree().read_with(&r.cx, |t, _| t.is_loaded(&r.project.parent().unwrap().join("shared")))
    });
}

#[gpui_kit::test]
fn the_external_libraries_node_lists_go_modules_when_opened(cx: &mut TestAppContext) {
    let cache = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(cache.path().join("example.com/lib@v1.0.0")).unwrap();
    std::fs::write(cache.path().join("example.com/lib@v1.0.0/lib.go"), "package lib\n").unwrap();
    let mut rig = rig_with(cx, |project| {
        std::fs::write(project.join("go.sum"), "example.com/lib v1.0.0 h1:x=\nexample.com/lib v1.0.0/go.mod h1:y=\n")
            .unwrap();
    });
    let go_mod_cache = Some(cache.path().to_path_buf());
    rig.tree()
        .update(&mut rig.cx, |t, _| t.set_caches(ide_gpui::modules::Caches { go_mod_cache, ..Default::default() }));
    rig.until("the libraries node", |r| r.tree().read_with(&r.cx, |t, _| !t.extra_roots().is_empty()));
    let at = rig.visible().len();
    let row: &'static str = Box::leak(format!("tree-row-{at}").into_boxed_str());
    assert_eq!(rig.tree().read_with(&rig.cx, |t, _| t.extra_roots()[0].0.clone()), "External Libraries");
    rig.click(row);
    rig.until("the module", |r| r.visible().contains(&"lib@v1.0.0".to_owned()));

    let module = rig.visible().iter().position(|n| n == "lib@v1.0.0").unwrap();
    rig.click(Box::leak(format!("tree-row-{module}").into_boxed_str()));
    let tree = rig.tree();
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.new_from_template(0, 0, window, cx)));
    rig.cx.run_until_parked();
    assert!(rig.tree().read_with(&rig.cx, |t, _| t.inline_input()).is_none(), "no name editor in a library");
}

/// `fixtures/ts-app` after `npm install`: each package it depends on is in `node_modules`, and External Libraries
/// lists Node.js Core (`@types/node`) and the direct dependencies.
#[gpui_kit::test]
fn the_external_libraries_node_lists_the_node_packages_of_ts_app(cx: &mut TestAppContext) {
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ts-app/package.json");
    let manifest = std::fs::read_to_string(fixture).unwrap();
    let json: serde_json::Value = serde_json::from_str(&manifest).unwrap();
    let mut rig = rig_with(cx, |project| {
        std::fs::write(project.join("package.json"), &manifest).unwrap();
        for kind in ["dependencies", "devDependencies"] {
            for name in json[kind].as_object().into_iter().flat_map(|o| o.keys()) {
                let dir = project.join("node_modules").join(name);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join("package.json"), format!("{{\"name\":\"{name}\"}}")).unwrap();
            }
        }
    });
    rig.until("the libraries node", |r| r.tree().read_with(&r.cx, |t, _| !t.extra_roots().is_empty()));
    let at = rig.visible().len();
    rig.click(Box::leak(format!("tree-row-{at}").into_boxed_str()));
    rig.until("the node libraries", |r| r.visible().contains(&"vitest".to_owned()));
    let rows = rig.visible();
    assert_eq!(rows[at..], ["Node.js Core", "typescript", "vitest"], "{rows:?}");
}

#[gpui_kit::test]
fn a_single_click_only_selects_until_the_preview_tab_is_on(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let nothing_open = |r: &Rig| r.ws.read_with(&r.cx, |w, cx| w.editors().read(cx).active().is_none());
    click_file(&mut rig, "a.txt");
    rig.cx.simulate_keystrokes("down");
    rig.cx.run_until_parked();
    assert_eq!(rig.selection(), ["b.txt"]);
    assert!(nothing_open(&rig), "the preview tab is off by default");

    rig.click("tree-options-button");
    rig.click("tree-options-42");
    assert_eq!(kept_options(&rig)["preview_tab"], true);
    click_file(&mut rig, "a.txt");
    rig.until("the preview", |r| preview_is(r, "a.txt"));
    rig.cx.simulate_keystrokes("down");
    rig.until("the preview follows the arrows", |r| preview_is(r, "b.txt"));

    // With both options on, one click still opens the preview.
    rig.click("tree-options-button");
    rig.click("tree-options-29");
    click_file(&mut rig, "bee.txt");
    rig.until("the preview of the other file", |r| preview_is(r, "bee.txt"));
}

#[gpui_kit::test]
fn a_file_preview_keeps_typing_in_tree_search_and_arrows_cycle_only_matches(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    run_command(&mut rig, ide_gpui::tree::cmd::PREVIEW_TAB);
    rig.click("tree-row-1");
    rig.until("preview loaded", |r| r.ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("b");
    assert_eq!(rig.tree().read_with(&rig.cx, |t, _| t.query().to_owned()), "b");
    assert_eq!(rig.selection(), ["b.txt"]);
    rig.cx.simulate_keystrokes("up");
    assert_eq!(rig.selection(), ["sub"], "skip a.txt, which does not match");
    rig.cx.simulate_keystrokes("down");
    assert_eq!(rig.selection(), ["b.txt"]);
    rig.cx.simulate_keystrokes("down");
    assert_eq!(rig.selection(), ["bee.txt"]);
    rig.cx.simulate_keystrokes("up");
    assert_eq!(rig.selection(), ["b.txt"]);
    rig.cx.simulate_keystrokes("e enter");
    rig.until("the selected file", |r| {
        r.ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("bee.txt")))
    });
}

#[gpui_kit::test]
fn file_nesting_tracks_new_and_removed_parents_and_reveal_selects_the_real_child(cx: &mut TestAppContext) {
    use ide_gpui::tree::cmd::FILE_NESTING;
    let mut rig = rig_with(cx, |root| std::fs::write(root.join("app.js.map"), "unchanged").unwrap());
    let child = rig.project.join("app.js.map");
    let parent = rig.project.join("app.js");
    let depth = |r: &Rig| r.tree().read_with(&r.cx, |t, _| t.visible_depth(&child));
    run_command(&mut rig, FILE_NESTING);
    assert_eq!(depth(&rig), Some(1));
    std::fs::write(&parent, "file").unwrap();
    rig.until("nested after create", |r| depth(r) == Some(2));
    let tree = rig.tree();
    tree.update(&mut rig.cx, |t, cx| t.select(parent.clone(), cx));
    rig.focus_tree();
    rig.cx.simulate_keystrokes("left");
    assert_eq!(depth(&rig), None);

    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.select_opened(&child, window, cx)));
    assert_eq!(rig.selection(), ["app.js.map"]);
    run_command(&mut rig, FILE_NESTING);
    assert_eq!(depth(&rig), Some(1));
    run_command(&mut rig, FILE_NESTING);
    assert_eq!(depth(&rig), Some(2));
    std::fs::remove_file(&parent).unwrap();
    rig.until("orphan after delete", |r| depth(r) == Some(1));
    assert_eq!(std::fs::read_to_string(&child).unwrap(), "unchanged");
}

#[gpui_kit::test]
fn rename_can_retry_incomplete_import_updates_before_moving(cx: &mut TestAppContext) {
    let (mut rig, log) = common::rig_fake(cx, &[("rename-retry.fk", b"value\n"), ("main.fk", b"use rename-retry\n")]);
    let source = rig.project().join("rename-retry.fk");
    let target = rig.project().join("price.fk");
    let main = rig.project().join("main.fk");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let answer = |rig: &mut common::Rig, label: &'static str| {
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
        rig.cx.run_until_parked();
    };
    let start = |rig: &mut common::Rig| {
        rig.cx.update(|window, cx| {
            tree.update(cx, |t, cx| {
                t.select(source.clone(), cx);
                t.rename_selected(window, cx);
            });
        });
        let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned().unwrap());
        rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value("price.fk".to_owned(), window, cx)));
        answer(rig, "Rename");
        rig.until("the import warning", |cx| {
            overlay.read_with(cx, |o, _| o.title() == Some("Import updates incomplete"))
        });
        assert_eq!(overlay.read_with(&rig.cx, |o, _| o.labels()), ["Retry", "Rename Anyway", "Cancel"]);
    };
    let unchanged = || {
        assert!(!target.exists());
        assert_eq!(std::fs::read_to_string(&source).unwrap(), "value\n");
        assert_eq!(std::fs::read_to_string(&main).unwrap(), "use rename-retry\n");
    };
    start(&mut rig);
    unchanged();
    answer(&mut rig, "Cancel");
    unchanged();

    start(&mut rig);
    unchanged();
    std::fs::write(log.with_extension("log.ready"), "").unwrap();
    answer(&mut rig, "Retry");
    rig.until("rename after retry", |_| target.is_file() && !source.exists());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "value\n");
    assert_eq!(std::fs::read_to_string(main).unwrap(), "use price\n");
    assert_eq!(rig.asked("workspace/willRenameFiles"), 3);
}

/// A file of the project's external libraries opens read-only, with the notice of a read-only file, however it is
/// opened: from External Libraries, from a navigation (Go to Definition, Search Everywhere and Recent Files open a
/// file as `open_file` does), or in a tab opened before the package was installed. A workspace package that
/// `node_modules` links to is the project's own source and stays editable.
#[cfg(unix)]
#[gpui_kit::test]
fn library_files_open_read_only_and_a_linked_workspace_package_stays_editable(cx: &mut TestAppContext) {
    let manifest = |deps: &str| format!(r#"{{"workspaces":["packages/*"],"dependencies":{{{deps}}}}}"#);
    let mut rig = rig_with(cx, |project| {
        std::fs::write(project.join("package.json"), manifest(r#""lib":"1.0.0","@mono/a":"*""#)).unwrap();
        for lib in ["lib", "late"] {
            std::fs::create_dir_all(project.join("node_modules").join(lib)).unwrap();
            for name in ["index.d.ts", "other.d.ts"] {
                std::fs::write(project.join("node_modules").join(lib).join(name), "export {};\n").unwrap();
            }
        }
        std::fs::create_dir_all(project.join("packages/a/src")).unwrap();
        std::fs::write(project.join("packages/a/src/index.ts"), "export const a = 1;\n").unwrap();
        std::fs::create_dir_all(project.join("node_modules/@mono")).unwrap();
        std::os::unix::fs::symlink("../../packages/a", project.join("node_modules/@mono/a")).unwrap();
    });
    let view = |r: &Rig, path: &std::path::Path| {
        r.ws.read_with(&r.cx, |w, cx| {
            let real = |p: &std::path::Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            w.editors().read(cx).views().into_iter().find(|v| real(&v.read(cx).path) == real(path)).map(|v| {
                let v = v.read(cx);
                (v.read_only, v.note())
            })
        })
    };
    let open = |r: &mut Rig, path: &std::path::Path| {
        let (ws, path) = (r.ws.clone(), path.to_path_buf());
        r.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    };
    const LOCKED: (bool, Option<&str>) = (true, Some("The file is read-only."));
    const EDITABLE: (bool, Option<&str>) = (false, None);
    // From External Libraries in the Project view: its rows come after the project's (`visible` leaves the node out).
    rig.until("the libraries node", |r| r.tree().read_with(&r.cx, |t, _| !t.extra_roots().is_empty()));
    let row = |at: usize| -> &'static str { Box::leak(format!("tree-row-{at}").into_boxed_str()) };
    let at = rig.visible().len();
    rig.click(row(at));
    rig.until("the library", |r| r.visible().contains(&"lib".to_owned()));
    let lib = rig.visible().iter().position(|n| n == "lib").unwrap();
    rig.click(row(lib + 1));
    rig.until("the library's files", |r| r.visible().contains(&"index.d.ts".to_owned()));
    rig.focus_tree();
    rig.cx.simulate_keystrokes("down enter");
    let index = rig.project.join("node_modules/lib/index.d.ts");
    rig.until("the library file", |r| view(r, &index).is_some());
    assert_eq!(view(&rig, &index), Some(LOCKED));

    // From a navigation.
    let other = rig.project.join("node_modules/lib/other.d.ts");
    open(&mut rig, &other);
    rig.until("the navigated file", |r| view(r, &other).is_some());
    assert_eq!(view(&rig, &other), Some(LOCKED));

    // The workspace package, through the link and at its place.
    for path in ["node_modules/@mono/a/src/index.ts", "packages/a/src/index.ts"] {
        let path = rig.project.join(path);
        open(&mut rig, &path);
        rig.until("the package's file", |r| view(r, &path).is_some());
        assert_eq!(view(&rig, &path), Some(EDITABLE), "{}", path.display());
    }

    // A tab opened before the package was a dependency turns read-only once it is one.
    let late = rig.project.join("node_modules/late/index.d.ts");
    open(&mut rig, &late);
    rig.until("the file of the package to come", |r| view(r, &late).is_some());
    assert_eq!(view(&rig, &late), Some(EDITABLE));
    std::fs::write(rig.project.join("package.json"), manifest(r#""lib":"1.0.0","late":"1.0.0","@mono/a":"*""#))
        .unwrap();
    rig.until("the installed library's tab to turn read-only", |r| view(r, &late) == Some(LOCKED));

    // A manifest that does not parse says nothing about the dependencies: the tab stays locked.
    std::fs::write(rig.project.join("package.json"), "<<<<<<< HEAD\n{\"dependencies\":{}}\n=======\n").unwrap();
    for _ in 0..60 {
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(view(&rig, &late), Some(LOCKED));

    // And editable again once it is no longer one.
    std::fs::write(rig.project.join("package.json"), manifest(r#""lib":"1.0.0","@mono/a":"*""#)).unwrap();
    rig.until("the removed library's tab to turn editable", |r| view(r, &late) == Some(EDITABLE));
}

const PY_MODULE: &str = "from .models import Task\nfrom . import cli\nimport os\n";

fn python_module_rig(cx: &mut TestAppContext) -> Rig {
    let mut rig = rig_with(cx, |project| std::fs::write(project.join("sub/job.py"), PY_MODULE).unwrap());
    rig.click("tree-row-0");
    rig.until("sub open", |r| r.visible().contains(&"job.py".to_owned()));
    right_click(&mut rig, "tree-row-2");
    assert_eq!(rig.selection(), ["job.py"]);
    rig
}

#[gpui_kit::test]
fn a_python_module_converts_to_a_package_after_the_prompt_and_undo_restores_the_tree(cx: &mut TestAppContext) {
    use ide_gpui::tree::cmd::CONVERT_PY_PACKAGE;
    let mut rig = python_module_rig(cx);
    let (job, package) = (rig.project.join("sub/job.py"), rig.project.join("sub/job"));
    run_command(&mut rig, CONVERT_PY_PACKAGE);
    rig.until("the prompt", |r| r.prompt().as_deref() == Some("Convert to Python Package"));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let body = overlay.read_with(&rig.cx, |o, _| o.body().unwrap_or_default().to_owned());
    assert!(body.contains("__init__.py") && body.contains("line 1: from .models import Task"), "{body}");
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.labels()), ["Convert", "Cancel"]);
    rig.answer("Cancel");
    assert_eq!(std::fs::read_to_string(&job).unwrap(), PY_MODULE);
    assert!(!package.exists(), "Cancel writes nothing");

    run_command(&mut rig, CONVERT_PY_PACKAGE);
    rig.until("the prompt", |r| r.prompt().as_deref() == Some("Convert to Python Package"));
    rig.answer("Convert");
    rig.until("the package", |_| package.join("__init__.py").is_file() && !job.exists());
    assert_eq!(
        std::fs::read_to_string(package.join("__init__.py")).unwrap(),
        "from ..models import Task\nfrom .. import cli\nimport os\n"
    );

    rig.until("the package selected, which is when Undo is armed", |r| r.selection() == ["job"]);
    rig.focus_tree();
    rig.cx.dispatch_action(gpui_kit::base::input::Undo);
    rig.until("the module back", |_| {
        !package.exists() && std::fs::read_to_string(&job).is_ok_and(|text| text == PY_MODULE)
    });
    assert_eq!(std::fs::read_to_string(&job).unwrap(), PY_MODULE);
}

#[gpui_kit::test]
fn converting_a_python_module_leaves_unsaved_edits_alone(cx: &mut TestAppContext) {
    use ide_gpui::tree::cmd::CONVERT_PY_PACKAGE;
    let mut rig = python_module_rig(cx);
    let job = rig.project.join("sub/job.py");
    rig.cx.update(|window, cx| {
        let file = job.clone();
        rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx))
    });
    let ws = rig.ws.clone();
    rig.until("the tab", |r| ws.read_with(&r.cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let type_in = |rig: &mut Rig| {
        rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("x".to_owned(), window, cx)));
        rig.until("the edit", |r| view.read_with(&r.cx, |v, _| v.is_dirty()));
    };

    run_command(&mut rig, CONVERT_PY_PACKAGE);
    rig.until("the prompt", |r| r.prompt().as_deref() == Some("Convert to Python Package"));
    type_in(&mut rig);
    let typed = view.read_with(&rig.cx, |v, cx| v.text(cx));
    rig.answer("Cancel");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), typed);
    assert!(view.read_with(&rig.cx, |v, _| v.is_dirty()));
    assert_eq!(std::fs::read_to_string(&job).unwrap(), PY_MODULE);

    run_command(&mut rig, CONVERT_PY_PACKAGE);
    rig.cx.run_until_parked();
    assert_eq!(rig.prompt(), None, "unsaved text blocks the conversion, as it does a rename");
    assert!(job.is_file() && !rig.project.join("sub/job").exists());
}

/// Opens the Mark as submenu of the row by typing and picks its entry `id`; false when it is not offered.
fn pick_mark(rig: &mut Rig, row: &str, id: usize) -> bool {
    let name = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    let at = rig.visible().iter().position(|n| n == row).unwrap();
    right_click(rig, name(format!("tree-row-{at}")));
    assert_eq!(rig.selection(), [row]);
    rig.cx.simulate_keystrokes("m enter");
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    if !(0..60).any(|sub| rig.cx.debug_bounds(name(format!("tree-menu-{sub}-{id}"))).is_some()) {
        rig.cx.simulate_keystrokes("escape");
        rig.cx.run_until_parked();
        return false;
    }
    rig.cx.simulate_keystrokes("escape");
    run_command(rig, id);
    true
}

#[gpui_kit::test]
fn mark_as_excluded_leaves_files_and_folders_out_and_cancel_exclusion_brings_them_back(cx: &mut TestAppContext) {
    use ide_gpui::tree::cmd::{MARK, UNMARK};
    // The last of the roles of Mark as.
    const EXCLUDED: usize = MARK + 4;
    let mut rig = rig(cx);
    let globs = |r: &mut Rig| {
        let project = r.ws.read_with(&r.cx, |w, _| w.backend().host.project(&w.backend().window)).unwrap();
        project.search_excludes()
    };
    let has = |r: &mut Rig, glob: &str| globs(r).iter().any(|g| g == glob);
    assert!(pick_mark(&mut rig, "a.txt", EXCLUDED));
    rig.until("the excluded file", |r| has(r, "/a.txt"));
    assert!(!has(&mut rig, "/b.txt"));
    // The settings the mark is stored in are a new row at the top.
    rig.until("the settings folder", |r| r.visible().iter().any(|n| n == ".openidea"));
    assert!(pick_mark(&mut rig, "sub", EXCLUDED));
    rig.until("the excluded folder", |r| has(r, "/sub"));
    // Find in Files from the excluded folder searches it; elsewhere it stays out.
    rig.focus_tree();
    let tree = rig.tree();
    rig.until("the tree has the new roots", |r| {
        r.cx.update(|window, cx| tree.read(cx).excluded_folder(window, cx).is_some())
    });
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.find_in_files(false, window, cx)));
    let popup = rig.ws.read_with(&rig.cx, |w, _| w.find_popup().clone());
    let asked = popup.read_with(&rig.cx, |p, cx| p.panel().read(cx).directory_input().read(cx).value().to_string());
    assert_eq!(asked, rig.project.join("sub").display().to_string());
    rig.cx.update(|window, cx| popup.update(cx, |p, cx| p.close(window, cx)));
    // The row offers Cancel Exclusion once the tree has read the new roots.
    rig.until("Cancel Exclusion", |r| pick_mark(r, "sub", UNMARK));
    rig.until("the folder is back", |r| !has(r, "/sub"));
    assert!(has(&mut rig, "/a.txt"), "the other mark stays");
}

#[gpui_kit::test]
fn sticky_folders_stay_over_the_scrolled_list_and_scroll_back_on_a_click(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, |project| {
        std::fs::create_dir_all(project.join("big")).unwrap();
        for i in 0..120 {
            std::fs::write(project.join(format!("big/f{i:03}.txt")), "").unwrap();
        }
    });
    let big = rig.project.join("big");
    let tree = rig.tree();
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.open_folder(&big, window, cx)));
    rig.until("the big folder", |r| r.visible().iter().any(|n| n == "f119.txt"));
    // Where the row is before the scroll: it leaves the window with the list.
    let at = rig.bounds("tree-row-1").center();
    let scroll = |rig: &mut Rig, lines: f32| {
        rig.cx.simulate_event(gpui_kit::ScrollEvent {
            position: at,
            delta: gpui_kit::ScrollDelta::Lines(point(0., lines)),
            ..Default::default()
        });
        rig.cx.run_until_parked();
    };
    scroll(&mut rig, -40.);
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("tree-sticky-0").is_none(), "off by default");
    scroll_top(&mut rig);

    run_command(&mut rig, ide_gpui::tree::cmd::STICKY);
    let store = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.until("the setting", |_| {
        ide_host::ops::project::settings_get_global(&store.host).appearance.tree_sticky_scroll
    });
    // The tree reads the setting when it hears of the change, after the host has stored it.
    rig.until("the folder over the list", |r| {
        scroll(r, -40.);
        r.cx.update(|window, _| window.refresh());
        r.cx.run_until_parked();
        r.cx.debug_bounds("tree-sticky-0").is_some()
    });
    let pinned = rig.bounds("tree-sticky-0");
    rig.click("tree-sticky-0");
    assert_eq!(rig.selection(), ["big"]);
    assert!(rig.cx.debug_bounds("tree-sticky-0").is_none(), "the folder is back in its own place");
    assert_eq!(rig.bounds("tree-row-0").top(), pinned.top());

    scroll(&mut rig, -40.);
    rig.click("tree-sticky-toggle-0");
    assert!(!rig.visible().iter().any(|n| n == "f119.txt"), "the chevron folds it");
}

fn scroll_top(rig: &mut Rig) {
    rig.focus_tree();
    rig.cx.simulate_keystrokes("home");
}

#[gpui_kit::test]
fn an_empty_folder_loses_its_arrow_once_it_is_read_and_gets_it_back_with_a_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, |project| std::fs::create_dir(project.join("empty")).unwrap());
    let empty = rig.project.join("empty");
    rig.until("the folder", |r| r.visible().contains(&"empty".to_owned()));
    let row = rig.visible().iter().position(|n| n == "empty").unwrap();
    rig.click(Box::leak(format!("tree-row-{row}").into_boxed_str()));
    let (tree, dir) = (rig.tree(), empty.clone());
    rig.until("the folder to be read", |r| tree.read_with(&r.cx, |t, _| t.reads_empty(&dir)));
    std::fs::write(empty.join("new.txt"), "x").unwrap();
    let tree = rig.tree();
    rig.until("the arrow", |r| tree.read_with(&r.cx, |t, _| !t.reads_empty(&empty)));
}
