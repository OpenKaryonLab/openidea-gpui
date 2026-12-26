//! The in-window menus answer the keyboard as the web's: arrows, Right and Left for submenus, typed text filters, Enter, Escape.

use gpui_kit::{
    AppContext as _, Entity, Modifiers, MouseButton, ParentElement as _, Styled as _, TestAppContext,
    VisualTestContext, WindowOptions,
};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::ctxpop::{self, Row};
use ide_gpui::workspace::Workspace;
use std::path::PathBuf;
use std::time::{Duration, Instant};

struct Rig {
    ws: Entity<Workspace>,
    cx: VisualTestContext,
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

    fn shown(&mut self, selector: &'static str) -> bool {
        self.cx.run_until_parked();
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
        self.cx.debug_bounds(selector).is_some()
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.cx.run_until_parked();
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
    }

    fn open_menu(&mut self, row: &'static str) {
        self.cx.run_until_parked();
        let at = self.cx.debug_bounds(row).unwrap().center();
        self.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        self.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        self.cx.run_until_parked();
    }

    fn active(&self) -> Option<String> {
        self.ws.read_with(&self.cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).name()))
    }

    fn query(&self) -> String {
        self.ws.read_with(&self.cx, |w, cx| w.tree().read(cx).query().to_owned())
    }
}

fn rig(cx: &mut TestAppContext) -> Rig {
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    for name in ["a.txt", "b.txt"] {
        std::fs::write(project.join(name), name).unwrap();
    }
    let project: PathBuf = project.canonicalize().unwrap();
    let base = dir.path().to_path_buf();
    ide_gpui::trust::record_restricted(&Dirs::under(&base).data, &project);
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        ide_gpui::keymap::bind(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(project), window, cx))
        })
        .unwrap()
    });
    let mut rig = Rig { ws, cx: VisualTestContext::from_window(handle, cx), _dir: dir };
    rig.until("the listing", |r| {
        r.cx.update(|window, _| window.refresh());
        r.cx.debug_bounds("tree-row-1").is_some()
    });
    rig
}

#[gpui_kit::test]
fn a_menu_is_driven_by_arrows_a_letter_enter_and_escape(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.open_menu("tree-row-1");
    assert!(rig.shown("tree-menu-10"));

    rig.keys("down right");
    assert!(rig.shown("tree-menu-0-0"), "Right opens the submenu of the highlighted row");
    rig.keys("left");
    assert!(!rig.shown("tree-menu-0-0"), "Left closes it");

    rig.keys("escape");
    assert!(!rig.shown("tree-menu-10"), "Escape closes the menu");

    rig.open_menu("tree-row-1");
    rig.keys("j u m p");
    assert_eq!(rig.query(), "", "the menu takes the letters");
    assert!(rig.shown("tree-menu-query") && !rig.shown("tree-menu-10"), "only the rows with the typed text stay");
    rig.keys("escape");
    assert!(!rig.shown("tree-menu-query") && rig.shown("tree-menu-10"), "Escape clears the filter first");
    rig.keys("j u m p");
    rig.keys("enter");
    assert!(!rig.shown("tree-menu-10"), "Enter runs the row and closes the menu");
    rig.until("the file", |r| r.active().as_deref() == Some("b.txt"));
}

/// An open menu that tells which row ran.
struct Menu {
    rows: Vec<Row>,
    picked: std::rc::Rc<std::cell::Cell<usize>>,
}

impl gpui_kit::Render for Menu {
    fn render(&mut self, _: &mut gpui_kit::Window, cx: &mut gpui_kit::Context<Self>) -> impl gpui_kit::IntoElement {
        let picked = self.picked.clone();
        gpui_kit::div().size_full().child(ctxpop::menu(
            "own-keys",
            gpui_kit::point(gpui_kit::px(20.), gpui_kit::px(20.)),
            &self.rows,
            move |id| {
                let picked = picked.clone();
                Box::new(move |_, _, _| picked.set(id))
            },
            |_, _| {},
            cx,
        ))
    }
}

#[gpui_kit::test]
fn a_shortcut_shown_in_the_open_menu_runs_its_row(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let picked = std::rc::Rc::new(std::cell::Cell::new(0));
    let label = |keys: &'static str| ide_gpui::ctxmenu::keystroke_label(&gpui_kit::Keystroke::parse(keys).unwrap());
    let inner = vec![Row::item(3, "Inner").hint(&label("ctrl-alt-9"))];
    let rows = vec![
        Row::item(1, "Rename").hint(&label("f2")),
        Row::item(2, "Off").hint(&label("f7")).when(false),
        Row::Sub { label: "More".into(), rows: inner },
    ];
    let view = {
        let picked = picked.clone();
        rig.cx.update(|window, cx| window.replace_root(cx, |_, _| Menu { rows, picked }))
    };
    let mut press = |keys: &str| {
        picked.set(0);
        view.update(&mut rig.cx, |_, cx| cx.notify());
        rig.cx.run_until_parked();
        rig.cx.simulate_keystrokes(keys);
    };
    press("f2");
    assert_eq!(picked.get(), 1);
    press("f7");
    assert_eq!(picked.get(), 0, "a disabled row does not run");
    press("ctrl-alt-9");
    assert_eq!(picked.get(), 0, "a closed submenu has no visible row");
    press("up right ctrl-alt-9");
    assert_eq!(picked.get(), 3);
}
