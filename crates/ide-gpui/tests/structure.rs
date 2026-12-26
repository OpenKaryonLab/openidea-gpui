//! The Structure tool window: outline of the active file, caret following, click to go there, filter.

mod common;

use common::{Rig, rig_fake, rig_with};
use gpui_kit::component::input::Position;
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::editor::DocView;

const RUST: &str = "struct Shop;\n\nimpl Shop {\n    fn open(&self) {\n        let a = 1;\n    }\n}\n\nfn main() {}\n";

fn wait(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    let executor = rig.cx.executor();
    rig.until(what, |cx| {
        executor.advance_clock(std::time::Duration::from_millis(100));
        cx.update(|window, _| window.refresh());
        done(cx)
    });
}

fn setup(cx: &mut TestAppContext) -> (Rig, Entity<DocView>) {
    setup_file(cx, "main.rs", RUST)
}

fn setup_file(cx: &mut TestAppContext, name: &str, text: &str) -> (Rig, Entity<DocView>) {
    let mut rig = rig_with(cx, &[(name, text.as_bytes())]);
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| !v.decor.outline.is_empty()));
    let button = rig.cx.debug_bounds("stripe-Structure").expect("the Structure stripe button");
    rig.cx.simulate_click(button.center(), Modifiers::default());
    rig.cx.run_until_parked();
    (rig, view)
}

#[gpui_kit::test]
fn the_panel_follows_the_caret_and_a_click_goes_there(cx: &mut TestAppContext) {
    let (mut rig, view) = setup(cx);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.structure());
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.set_cursor_position(Position::new(4, 10), window, cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    assert_eq!(panel.read_with(&rig.cx, |p, cx| p.followed(cx)).as_deref(), Some("open"));

    let row = rig.cx.debug_bounds("structure-row-main").expect("the row of main");
    rig.cx.simulate_click(row.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx).line), 8);
}

const CART: &str = "describe(\"Cart\", () => {\n  it(\"adds\", () => {});\n});\n\
                    describe(\"Wishlist\", () => {\n  it(\"adds\", () => {});\n});\n";

#[gpui_kit::test]
fn same_named_tests_of_two_suites_go_to_their_own_line_and_new_tests_show_up(cx: &mut TestAppContext) {
    let (mut rig, view) = setup_file(cx, "cart.test.ts", CART);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.structure());
    let rows = |rig: &Rig| panel.read_with(&rig.cx, |p, cx| p.rows(cx));
    assert_eq!(rows(&rig), ["Cart", "adds", "Wishlist", "adds"]);

    // Rows are as tall as the first one; `structure-row-adds` would name two of them.
    rig.cx.update(|window, _| window.refresh());
    let first = rig.cx.debug_bounds("structure-row-Cart").expect("the row of Cart");
    for (row, line) in [(1., 1), (3., 4), (2., 3)] {
        let at = first.center() + gpui_kit::point(gpui_kit::px(0.), first.size.height * row);
        rig.cx.simulate_click(at, Modifiers::default());
        rig.cx.run_until_parked();
        assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx).line), line);
    }

    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(Position::new(0, 0), window, cx);
        s.insert("it(\"first\", () => {});\n".to_owned(), window, cx);
    });
    wait(&mut rig, "the new test", |cx| view.read_with(cx, |v, _| v.decor.outline.len() == 5));
    assert_eq!(rows(&rig), ["first", "Cart", "adds", "Wishlist", "adds"]);
}

#[gpui_kit::test]
fn the_filter_narrows_the_rows_and_keeps_ancestors(cx: &mut TestAppContext) {
    let (mut rig, _) = setup(cx);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.structure());
    let all = panel.read_with(&rig.cx, |p, cx| p.rows(cx));
    assert!(all.iter().any(|n| n == "main") && all.iter().any(|n| n == "open"), "{all:?}");
    let filter = panel.read_with(&rig.cx, |p, _| p.filter().clone());
    rig.cx.update(|window, cx| filter.update(cx, |f, cx| f.set_value("opn", window, cx)));
    rig.cx.run_until_parked();
    let rows = panel.read_with(&rig.cx, |p, cx| p.rows(cx));
    assert!(rows.iter().any(|n| n == "open") && !rows.iter().any(|n| n == "main"), "{rows:?}");
}

#[gpui_kit::test]
fn the_problems_button_carries_the_error_count(cx: &mut TestAppContext) {
    use ide_core::{Diagnostic, IdeEvent, Pos, Range, Severity};
    use ide_gpui::backend::BackendEvent;
    use ide_gpui::workspace::ToolId;
    let (mut rig, _) = setup(cx);
    let badge = |rig: &Rig| rig.ws.read_with(&rig.cx, |w, cx| w.badge(ToolId::Problems, cx));
    assert_eq!(badge(&rig), None);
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
    let path = rig.project().join("main.rs");
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event = IdeEvent::Diagnostics { path: path.into(), source: "test".into(), items: vec![item] };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    rig.cx.run_until_parked();
    assert_eq!(badge(&rig).as_deref(), Some("1"));
}

const MENU: [&str; 6] = [
    "structure-menu-0",
    "structure-menu-1",
    "structure-menu-2",
    "structure-menu-3",
    "structure-menu-4",
    "structure-menu-5",
];

fn pick(rig: &mut Rig, row: usize) {
    rig.cx.update(|window, _| window.refresh());
    let button = rig.cx.debug_bounds("structure-filter").expect("the filter button");
    rig.cx.simulate_click(button.center(), Modifiers::default());
    rig.cx.run_until_parked();
    let item = rig.cx.debug_bounds(MENU[row]).expect("the menu row");
    rig.cx.simulate_click(item.center(), Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_sort_button_orders_the_rows_alphabetically(cx: &mut TestAppContext) {
    let (mut rig, _) = setup(cx);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.structure());
    let before = panel.read_with(&rig.cx, |p, cx| p.rows(cx));
    assert_eq!(before.first().map(String::as_str), Some("Shop"));
    rig.cx.update(|window, _| window.refresh());
    pick(&mut rig, 0);
    let after = panel.read_with(&rig.cx, |p, cx| p.rows(cx));
    assert_eq!(after, ["impl Shop", "open", "main", "Shop"]);
}

#[gpui_kit::test]
fn the_toolbar_has_one_filter_button_whose_menu_lists_the_options_with_checks(cx: &mut TestAppContext) {
    let (mut rig, _) = setup(cx);
    rig.cx.update(|window, _| window.refresh());
    assert!(rig.cx.debug_bounds("structure-sort").is_none(), "no text toggle in the toolbar");
    let button = rig.cx.debug_bounds("structure-filter").expect("the filter button");
    rig.cx.simulate_click(button.center(), Modifiers::default());
    rig.cx.run_until_parked();
    for id in MENU {
        assert!(rig.cx.debug_bounds(id).is_some(), "{id}");
    }
    assert!(rig.cx.debug_bounds("structure-menu-2-check").is_some(), "Show Fields is checked");
    assert!(rig.cx.debug_bounds("structure-menu-0-check").is_none(), "Sort Alphabetically is not");
}

#[gpui_kit::test]
fn show_inherited_lists_the_members_of_the_supertype_after_the_own_ones(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"class Base\n  fn run()\nclass Derived < Base\n  fn other()\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let view = {
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
    };
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| v.decor.outline.len() == 4));
    let button = rig.cx.debug_bounds("stripe-Structure").expect("the Structure stripe button");
    rig.cx.simulate_click(button.center(), Modifiers::default());
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.structure());
    let rows = |rig: &Rig| panel.read_with(&rig.cx, |p, cx| p.rows(cx));
    assert_eq!(rows(&rig), ["Base", "run", "Derived", "other"]);
    pick(&mut rig, 4);
    wait(&mut rig, "the inherited member", |cx| panel.read_with(cx, |p, cx| p.rows(cx).len() == 5));
    assert_eq!(rows(&rig), ["Base", "run", "Derived", "other", "run"]);
    pick(&mut rig, 5);
    assert_eq!(rows(&rig), ["Base", "run", "Derived", "other", "Base", "run"]);
    rig.cx.update(|window, _| window.refresh());
    let owner = rig.cx.debug_bounds("structure-owner-Base").expect("the row of the defining type");
    rig.cx.simulate_click(owner.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx).line), 0);
    pick(&mut rig, 4);
    assert_eq!(rows(&rig), ["Base", "run", "Derived", "other"]);
}

#[gpui_kit::test]
fn an_edit_that_changes_the_outline_while_inherited_rows_show_does_not_panic(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"class Base\n  fn run()\nclass Derived < Base\n  fn other()\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let view = {
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
    };
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| v.decor.outline.len() == 4));
    let button = rig.cx.debug_bounds("stripe-Structure").expect("the Structure stripe button");
    rig.cx.simulate_click(button.center(), Modifiers::default());
    rig.cx.run_until_parked();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.structure());
    pick(&mut rig, 4);
    wait(&mut rig, "the inherited member", |cx| panel.read_with(cx, |p, cx| p.rows(cx).len() == 5));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(4, 0), window, cx);
    });
    rig.cx.simulate_keystrokes("space space f n space x ( ) enter");
    wait(&mut rig, "the new outline", |cx| view.read_with(cx, |v, _| v.decor.outline.len() == 5));
    wait(&mut rig, "the reloaded rows", |cx| panel.read_with(cx, |p, cx| p.rows(cx).len() == 6));
}

#[gpui_kit::test]
fn a_long_signature_does_not_squeeze_the_name_out_of_the_row(cx: &mut TestAppContext) {
    let (mut rig, view) = setup(cx);
    let at = ide_core::Pos::new(0, 0);
    let range = ide_core::Range { start: at, end: at };
    let item = |name: &str, detail: &str| ide_core::OutlineItem {
        name: name.into(),
        detail: Some(detail.into()),
        kind: ide_core::SymbolKind::Function,
        range,
        selection_range: range,
        children: vec![],
        visibility: None,
        implements: None,
        self_type: None,
    };
    let long = "fn(a: very_long_type_name, b: another_long_type_name, c: yet_another_long_type_name) -> Result<Vec<String>, Error>";
    view.update(&mut rig.cx, |v, _| v.decor.outline = ide_gpui::outline::Outline::new(&[item("score", long)]));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let name = rig.cx.debug_bounds("structure-name-score").expect("the name of the row");
    assert!(name.size.width > gpui_kit::px(30.), "the name keeps its width: {name:?}");
}
