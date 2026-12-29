//! Find in Files: the popup, scopes, the preview, tabs and the replace with excluded rows.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::search::{DEBOUNCE, FUNCTIONS_AFTER, Scope, SearchPanel};

fn popup_panel(rig: &mut Rig, replacing: bool) -> Entity<SearchPanel> {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.find_in_files(replacing, window, cx)));
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.find_popup().read(cx).panel().clone())
}

fn groups(rig: &Rig, panel: &Entity<SearchPanel>) -> Vec<String> {
    panel.read_with(&rig.cx, |p, _| p.groups().iter().map(|g| g.rel.clone()).collect())
}

#[gpui_kit::test]
fn the_popup_searches_while_typing_and_a_newer_query_wins(cx: &mut TestAppContext) {
    let mut rig =
        rig_with(cx, &[("a.txt", b"one needle\ntwo\nthree\n"), ("sub/b.txt", b"needle\nhay\n"), ("c.md", b"hay\n")]);
    let panel = popup_panel(&mut rig, false);
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.find_popup().read(cx).is_open()));
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let p = panel.clone();
    rig.until("both files", move |cx| p.read_with(cx, |p, _| p.groups().len() == 2 && !p.is_running()));

    rig.cx.simulate_input("x");
    rig.cx.executor().advance_clock(DEBOUNCE);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(1, cx)));
    let p = panel.clone();
    rig.until("the empty list", move |cx| p.read_with(cx, |p, _| p.groups().is_empty() && !p.is_running()));

    let dir = rig.project().join("sub");
    let input = panel.read_with(&rig.cx, |p, _| p.directory_input().clone());
    rig.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(dir.display().to_string(), window, cx)));
    let query = panel.read_with(&rig.cx, |p, _| p.query_input().clone());
    rig.cx.update(|window, cx| query.update(cx, |i, cx| i.set_value("needle", window, cx)));
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.set_scope(Scope::Directory, ide_gpui::search::Named::Project, cx);
            p.start(window, cx)
        })
    });
    let p = panel.clone();
    rig.until("the directory scope", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));
    assert!(groups(&rig, &panel)[0].ends_with("sub/b.txt"));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(1, cx)));
    let p = panel.clone();
    rig.until("the preview", move |cx| p.read_with(cx, |p, _| !p.preview_lines().is_empty()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.preview_lines()), vec!["needle", "hay"]);
}

#[gpui_kit::test]
fn open_in_find_window_and_usages_make_tabs_and_excluded_rows_stay(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one needle\ntwo needle\n"), ("sub/b.txt", b"needle\n")]);
    rig.trust();
    let popup = popup_panel(&mut rig, true);
    let query = popup.read_with(&rig.cx, |p, _| p.query_input().clone());
    let replace = popup.read_with(&rig.cx, |p, _| p.replace_input().clone());
    rig.cx.update(|window, cx| {
        query.update(cx, |i, cx| i.set_value("needle", window, cx));
        replace.update(cx, |i, cx| i.set_value("pin", window, cx));
    });
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    rig.cx.update(|window, cx| main.update(cx, |p, cx| p.adopt(&popup, window, cx)));
    let p = main.clone();
    rig.until("the window search", move |cx| p.read_with(cx, |p, _| p.groups().len() == 2 && !p.is_running()));

    // rows: head a, hit, hit, head b, hit; leave out the second hit of a.txt and all of sub/b.txt
    rig.cx.update(|_, cx| {
        main.update(cx, |p, cx| {
            p.toggle_exclude(2, cx);
            p.toggle_exclude(3, cx);
        })
    });
    assert_eq!(main.read_with(&rig.cx, |p, _| p.excluded_count()), 2);
    rig.cx.update(|window, cx| main.update(cx, |p, cx| p.replace_all(window, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Replace", window, cx)));
    let file = rig.project().join("a.txt");
    rig.until_clocked("the replacement", move |_| std::fs::read_to_string(&file).unwrap() == "one pin\ntwo needle\n");
    assert_eq!(std::fs::read_to_string(rig.project().join("sub/b.txt")).unwrap(), "needle\n");
    // The list is searched again after the replace and what was left out stays so; usages asked for before it has a result take its place.
    let p = main.clone();
    rig.until("the list after the replace", move |cx| {
        p.read_with(cx, |p, _| p.excluded_count() == 2 && p.groups().len() == 2 && !p.is_running())
    });

    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let places =
        vec![(rig.project().join("a.txt"), ide_core::Range::new(ide_core::Pos::new(1, 4), ide_core::Pos::new(1, 10)))];
    rig.cx.update(|_, cx| intel.update(cx, |i, cx| i.references("Usages of x".into(), places, cx)));
    rig.until("a second tab", |cx| main.read_with(cx, |p, _| p.tab_labels().len() == 2));
    assert_eq!(main.read_with(&rig.cx, |p, _| p.tab_labels()[0].clone()), "Find");
}

/// The end of a replace searches again; it must not do so in the usages the user opened while it ran.
#[gpui_kit::test]
fn usages_opened_while_a_replace_runs_stay(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one needle\n"), ("b.txt", b"x\n")]);
    rig.trust();
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let (query, replace) = main.read_with(&rig.cx, |p, _| (p.query_input().clone(), p.replace_input().clone()));
    rig.cx.update(|window, cx| {
        query.update(cx, |i, cx| i.set_value("needle", window, cx));
        replace.update(cx, |i, cx| i.set_value("pin", window, cx));
        main.update(cx, |p, cx| p.start(window, cx));
    });
    let p = main.clone();
    rig.until("the search", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));

    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let places =
        vec![(rig.project().join("b.txt"), ide_core::Range::new(ide_core::Pos::new(0, 0), ide_core::Pos::new(0, 1)))];
    rig.cx.update(|window, cx| main.update(cx, |p, cx| p.replace_all(window, cx)));
    rig.cx.update(|window, cx| {
        overlay.update(cx, |o, cx| o.choose("Replace", window, cx));
        intel.update(cx, |i, cx| i.references("Usages of x".into(), places, cx));
    });
    let o = overlay.clone();
    rig.until_clocked("the end of the replace", move |cx| {
        o.read_with(cx, |o, _| o.notice().is_some_and(|(_, text)| text.starts_with("Replaced 1")))
    });
    let p = main.clone();
    rig.until("the usages", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));
    assert_eq!(main.read_with(&rig.cx, |p, _| p.title().map(str::to_owned)).as_deref(), Some("Usages of x"));
    assert_eq!(main.read_with(&rig.cx, |p, _| p.tab_count()), 2);
}

#[gpui_kit::test]
fn the_preview_has_syntax_colours_and_the_web_match_colour(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn needle() {}\n")]);
    let panel = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let p = panel.clone();
    rig.until("the hit", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(1, cx)));
    let p = panel.clone();
    rig.until("the preview", move |cx| p.read_with(cx, |p, _| !p.preview_lines().is_empty()));
    let styles = panel.read_with(&rig.cx, |p, _| p.preview_styles());
    assert!(styles[0].iter().any(|(_, s)| s.color.is_some()), "{styles:?}");
    let result = rig.cx.update(|_, cx| ide_gpui::theme::palette(cx).search_result);
    let on_match = |text: &str| {
        styles[0].iter().any(|(r, s)| &"fn needle() {}"[r.clone()] == text && s.background_color == Some(result))
    };
    assert!(on_match("needle"), "the matched word has the background: {:?}", styles[0]);
    assert!(
        styles[0].iter().all(|(r, s)| s.background_color.is_none() || &"fn needle() {}"[r.clone()] == "needle"),
        "{:?}",
        styles[0]
    );
    assert!(styles[0].iter().any(|(_, s)| s.color.is_some()), "syntax colours stay");
}

#[gpui_kit::test]
fn the_search_context_button_limits_the_matches_to_comments(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.rs", b"// needle\nfn needle() {}\n")]);
    let panel = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let lines = |p: &SearchPanel| p.groups().iter().flat_map(|g| g.hits.iter().map(|h| h.line)).collect::<Vec<_>>();
    let p = panel.clone();
    rig.until("both lines", move |cx| p.read_with(cx, |p, _| lines(p) == [0, 1] && !p.is_running()));
    rig.cx.update(|window, _| window.refresh());
    let button = rig.cx.debug_bounds("search-context").expect("the Search Context button");
    rig.cx.simulate_click(button.center(), gpui_kit::Modifiers::default());
    rig.cx.executor().advance_clock(DEBOUNCE);
    let p = panel.clone();
    rig.until("the comment only", move |cx| p.read_with(cx, |p, _| lines(p) == [0] && !p.is_running()));
}

#[gpui_kit::test]
fn the_file_mask_checkbox_and_recent_masks_and_pin_window(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"hay\n"), ("c.md", b"hay\n")]);
    let panel = popup_panel(&mut rig, false);
    let (query, include) = panel.read_with(&rig.cx, |p, _| (p.query_input().clone(), p.include_input().clone()));
    rig.cx.update(|window, cx| {
        query.update(cx, |i, cx| i.set_value("hay", window, cx));
        include.update(cx, |i, cx| i.set_value("*.md", window, cx));
        panel.update(cx, |p, cx| p.start(window, cx));
    });
    let p = panel.clone();
    rig.until("the masked search", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));
    assert_eq!(rig.cx.update(|_, cx| SearchPanel::recent_masks(cx)), ["*.md"]);

    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.toggle_mask(window, cx);
            p.start(window, cx)
        })
    });
    let p = panel.clone();
    rig.until("the unmasked search", move |cx| p.read_with(cx, |p, _| p.groups().len() == 2 && !p.is_running()));

    let popup = rig.ws.read_with(&rig.cx, |w, _| w.find_popup().clone());
    rig.cx.update(|_, cx| popup.update(cx, |p, cx| p.set_pinned(true, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.open_selected(cx)));
    rig.cx.run_until_parked();
    assert!(popup.read_with(&rig.cx, |p, _| p.is_open()), "a pinned popup stays after opening a result");
    rig.cx.update(|_, cx| popup.update(cx, |p, cx| p.set_pinned(false, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.open_selected(cx)));
    rig.cx.run_until_parked();
    assert!(!popup.read_with(&rig.cx, |p, _| p.is_open()));
}

#[gpui_kit::test]
fn the_find_form_after_a_usages_list_has_the_query_field_and_typed_text_goes_to_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one needle\n")]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let places =
        vec![(rig.project().join("a.txt"), ide_core::Range::new(ide_core::Pos::new(0, 4), ide_core::Pos::new(0, 10)))];
    rig.cx.update(|_, cx| intel.update(cx, |i, cx| i.references("Usages of x".into(), places, cx)));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-shift-f");
    rig.cx.run_until_parked();
    rig.cx.simulate_input("zz");
    let popup = rig.ws.read_with(&rig.cx, |w, cx| w.find_popup().read(cx).panel().clone());
    assert!(popup.read_with(&rig.cx, |p, _| p.title().is_none()));
    let query = popup.read_with(&rig.cx, |p, _| p.query_input().clone());
    assert_eq!(query.read_with(&rig.cx, |q, _| q.value().to_string()), "zz");
}

#[gpui_kit::test]
fn reopening_the_popup_selects_the_old_query(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"needle\n")]);
    let panel = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.find_popup().update(cx, |p, cx| p.close(window, cx))));
    popup_panel(&mut rig, true);
    rig.cx.simulate_input("x");
    let query = panel.read_with(&rig.cx, |p, cx| p.query_input().read(cx).value().to_string());
    assert_eq!(query, "x");
}

#[gpui_kit::test]
fn the_first_hit_is_previewed_without_a_click(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one needle\ntwo\n")]);
    let panel = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let p = panel.clone();
    rig.until("the preview", move |cx| p.read_with(cx, |p, _| !p.preview_lines().is_empty()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.preview_lines()), vec!["one needle", "two"]);
}

#[gpui_kit::test]
fn the_find_window_keeps_its_list_above_the_preview(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one needle\ntwo needle\n"), ("sub/b.txt", b"needle\n")]);
    rig.trust();
    let popup = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    rig.cx.update(|window, cx| main.update(cx, |p, cx| p.adopt(&popup, window, cx)));
    let p = main.clone();
    rig.until("the window search", move |cx| p.read_with(cx, |p, _| p.groups().len() == 2 && !p.is_running()));
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| {
            w.find_popup().update(cx, |p, cx| p.close(window, cx));
            w.open_tool(ide_gpui::workspace::ToolId::Search, window, cx)
        })
    });
    rig.cx.update(|_, cx| main.update(cx, |p, cx| p.select(1, cx)));
    let p = main.clone();
    rig.until("the preview", move |cx| p.read_with(cx, |p, _| !p.preview_lines().is_empty()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let head = rig.cx.debug_bounds("search-head").expect("the first file row is drawn");
    let preview = rig.cx.debug_bounds("search-preview").expect("the preview is drawn");
    assert!(head.size.height > gpui_kit::px(0.) && head.bottom() <= preview.top(), "{head:?} {preview:?}");
}

#[gpui_kit::test]
fn the_usages_window_filters_read_and_write_accesses(cx: &mut TestAppContext) {
    use ide_core::{Pos, Range};
    use ide_lsp::types::ReferenceAccess::{Read, Write};
    let mut rig = rig_with(cx, &[("a.txt", b"x = 1\nuse(x)\nplain x\n")]);
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let at = |line| Range::new(Pos::new(line, 0), Pos::new(line, 1));
    let places = (0..3).map(|l| (rig.project().join("a.txt"), at(l))).collect();
    rig.cx.update(|_, cx| {
        intel.update(cx, |i, cx| {
            i.references_classified("Usages of x".into(), places, None, vec![Some(Write), Some(Read), None], cx)
        })
    });
    let p = main.clone();
    rig.until("the usages", move |cx| p.read_with(cx, |p, _| p.listed_hits().len() == 3));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let read = rig.cx.debug_bounds("show-read-access").expect("the read button").center();
    rig.cx.simulate_click(read, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    let lines = |rig: &Rig| main.read_with(&rig.cx, |p, _| p.listed_hits().iter().map(|h| h.1).collect::<Vec<_>>());
    assert_eq!(lines(&rig), [0, 2], "read accesses are hidden, the unclassified one stays");
    let write = rig.cx.debug_bounds("show-write-access").expect("the write button").center();
    rig.cx.simulate_click(write, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(lines(&rig), [1, 2], "the last button cannot be turned off: read comes back");
}

fn usages(rig: &mut Rig, places: Vec<(std::path::PathBuf, u32)>) -> Entity<SearchPanel> {
    use ide_core::{Pos, Range};
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let n = places.len();
    let places = places.into_iter().map(|(p, l)| (p, Range::new(Pos::new(l, 0), Pos::new(l, 1)))).collect();
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Search, cx));
        intel.update(cx, |i, cx| i.references_classified("Usages of x".into(), places, None, Vec::new(), cx))
    });
    let p = main.clone();
    rig.until("the usages", move |cx| p.read_with(cx, |p, _| p.listed_hits().len() == n));
    main
}

fn click(rig: &mut Rig, name: &'static str, button: gpui_kit::MouseButton) {
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}")).center();
    rig.cx.simulate_mouse_down(at, button, gpui_kit::Modifiers::none());
    rig.cx.simulate_mouse_up(at, button, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

const LEFT: gpui_kit::MouseButton = gpui_kit::MouseButton::Left;
const RIGHT: gpui_kit::MouseButton = gpui_kit::MouseButton::Right;

#[gpui_kit::test]
fn usages_are_limited_to_production_or_test_sources_and_can_leave_out_imports(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("app.ts", b"import { x } from './x'\nx()\n"), ("app.test.ts", b"x()\n")]);
    let (app, test) = (rig.project().join("app.ts"), rig.project().join("app.test.ts"));
    let main = usages(&mut rig, vec![(app.clone(), 0), (app, 1), (test, 0)]);
    let listed = |rig: &Rig| main.read_with(&rig.cx, |p, _| p.listed_hits());
    let (import, call, tested) = (("app.ts".to_owned(), 0), ("app.ts".to_owned(), 1), ("app.test.ts".to_owned(), 0));
    click(&mut rig, "usages-scope", LEFT);
    click(&mut rig, "search-recent-1", LEFT);
    assert_eq!(listed(&rig), [import.clone(), call.clone()], "production files");
    click(&mut rig, "show-import-statements", LEFT);
    assert_eq!(listed(&rig), std::slice::from_ref(&call));
    click(&mut rig, "usages-scope", LEFT);
    click(&mut rig, "search-recent-2", LEFT);
    assert_eq!(listed(&rig), std::slice::from_ref(&tested), "test files");
    click(&mut rig, "usages-scope", LEFT);
    click(&mut rig, "search-recent-0", LEFT);
    assert_eq!(listed(&rig), [tested.clone(), call.clone()]);
    click(&mut rig, "show-import-statements", LEFT);
    assert_eq!(listed(&rig), [tested, import, call]);
}

#[gpui_kit::test]
fn the_usages_rows_jump_to_source_and_autoscroll_follows_the_arrow_keys(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x 0\nx 1\nx 2\n")]);
    let a = rig.project().join("a.txt");
    usages(&mut rig, vec![(a.clone(), 0), (a.clone(), 1), (a, 2)]);
    // Rows: the file, then its three usages.
    click(&mut rig, "search-hit-2", RIGHT);
    click(&mut rig, "search-recent-2", LEFT);
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let line = |rig: &Rig| view.read_with(&rig.cx, |v, cx| v.cursor(cx).line);
    assert_eq!(line(&rig), 1, "Jump to Source");

    click(&mut rig, "search-hit-2", RIGHT);
    rig.cx.simulate_keystrokes("escape down");
    rig.cx.run_until_parked();
    assert_eq!(line(&rig), 1, "off by default");
    click(&mut rig, "search-options", LEFT);
    click(&mut rig, "search-recent-0", LEFT);
    click(&mut rig, "search-hit-2", RIGHT);
    rig.cx.simulate_keystrokes("escape down");
    rig.cx.run_until_parked();
    assert_eq!(line(&rig), 2);
    rig.cx.simulate_keystrokes("up up");
    rig.cx.run_until_parked();
    assert_eq!(line(&rig), 0, "the keyboard stays in the list");
}

#[gpui_kit::test]
fn the_results_are_exported_to_a_text_file_as_they_are_shown(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("main.txt", b"total\n"), ("src/cart.txt", b"a\n  return total\nb\ntotal = total\n")]);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Search, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let query = panel.read_with(&rig.cx, |p, _| p.query_input().clone());
    rig.cx.update(|window, cx| {
        query.update(cx, |q, cx| q.set_value("total", window, cx));
        panel.update(cx, |p, cx| p.start(window, cx));
    });
    let p = panel.clone();
    rig.until("the results", move |cx| p.read_with(cx, |p, _| !p.is_running() && p.listed_hits().len() == 3));
    let hits = panel.read_with(&rig.cx, |p, _| p.listed_hits());
    let row = 1 + hits.iter().position(|h| h.1 == 1).unwrap() + usize::from(hits[0].0 == "main.txt");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle_exclude(row, cx)));
    let out = rig.dir.path().join("out.txt");
    click(&mut rig, "search-options", LEFT);
    click(&mut rig, "search-recent-1", LEFT);
    let target = out.clone();
    rig.cx.simulate_new_path_selection(move |_| Some(target));
    rig.until("the file", |_| std::fs::read_to_string(&out).is_ok_and(|t| !t.is_empty()));
    let text = std::fs::read_to_string(&out).unwrap();
    assert!(text.starts_with("total\n3 matches in 2 files\n"), "{text}");
    assert!(text.contains("    main.txt  (1 match)\n        1  total\n"), "{text}");
    assert!(text.contains("    cart.txt  src  (2 matches)\n        4  total = total\n"), "{text}");
}

#[gpui_kit::test]
fn the_recent_searches_can_be_cleared(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"needle\n")]);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Search, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let query = panel.read_with(&rig.cx, |p, _| p.query_input().clone());
    rig.cx.update(|window, cx| {
        query.update(cx, |q, cx| q.set_value("needle", window, cx));
        panel.update(cx, |p, cx| p.start(window, cx));
    });
    click(&mut rig, "search-history", LEFT);
    assert!(rig.cx.debug_bounds("search-recent-0").is_some(), "the search is remembered");
    click(&mut rig, "search-recent-18446744073709551615", LEFT);
    click(&mut rig, "search-history", LEFT);
    assert!(rig.cx.debug_bounds("search-recent-0").is_none(), "the history is empty");
}

#[gpui_kit::test]
fn the_preview_wraps_a_long_line_of_a_file_the_editor_wraps(cx: &mut TestAppContext) {
    let long = format!("needle {}\n", "word ".repeat(400));
    let mut rig = rig_with(cx, &[("a.md", long.as_bytes()), ("a.rs", long.as_bytes())]);
    let height = |rig: &mut Rig, file: &str| {
        let path = rig.project().join(file);
        usages(rig, vec![(path, 0)]);
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.debug_bounds("search-preview-hit").expect("the hit's line").size.height
    };
    let plain = height(&mut rig, "a.rs");
    assert!(height(&mut rig, "a.md") > plain * 2., "Markdown is soft-wrapped by default");
}

/// The search window with the results of `query` and `with` in its replace field.
fn replacing(rig: &mut Rig, query: &str, with: &str, files: usize) -> Entity<SearchPanel> {
    rig.trust();
    let main = rig.ws.read_with(&rig.cx, |w, _| w.search_panel().clone());
    let (find, replace) = main.read_with(&rig.cx, |p, _| (p.query_input().clone(), p.replace_input().clone()));
    rig.cx.update(|window, cx| {
        find.update(cx, |i, cx| i.set_value(query, window, cx));
        replace.update(cx, |i, cx| i.set_value(with, window, cx));
        main.update(cx, |p, cx| {
            p.set_options(true, true, false);
            p.start(window, cx)
        });
    });
    let p = main.clone();
    rig.until("the search", move |cx| p.read_with(cx, |p, _| p.groups().len() == files && !p.is_running()));
    main
}

fn confirm_replace(rig: &mut Rig, panel: &Entity<SearchPanel>, notice: &'static str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.replace_all(window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Replace", window, cx)));
    rig.until_clocked(notice, move |cx| {
        overlay.read_with(cx, |o, _| o.notice().is_some_and(|(_, text)| text.starts_with(notice)))
    });
    let p = panel.clone();
    rig.until("the search after it", move |cx| p.read_with(cx, |p, _| !p.is_running()));
}

#[gpui_kit::test]
fn an_excluded_match_moved_by_a_replacement_stays_excluded(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"needle one\nneedle two\nneedle three\n")]);
    let panel = replacing(&mut rig, "needle", r"x\nneedle", 1);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle_exclude(2, cx)));
    let file = rig.project().join("a.txt");
    confirm_replace(&mut rig, &panel, "Replaced 2 matches in 1 files");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "x\nneedle one\nneedle two\nx\nneedle three\n");
    // The new lines moved the excluded match from line 1 to line 2.
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.excluded_count()), 1);
    let replace = panel.read_with(&rig.cx, |p, _| p.replace_input().clone());
    rig.cx.update(|window, cx| replace.update(cx, |i, cx| i.set_value("pin", window, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.replace_all(window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Replace", window, cx)));
    rig.until_clocked("the second replacement", move |_| {
        std::fs::read_to_string(&file).unwrap() == "x\npin one\nneedle two\nx\npin three\n"
    });
}

#[gpui_kit::test]
fn a_match_that_is_no_longer_where_it_was_found_is_not_replaced(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"needle one\nneedle two\nend\n"), ("b.txt", b"needle\n")]);
    let panel = replacing(&mut rig, "needle", "pin", 2);
    let file = rig.project().join("a.txt");
    // Line 1 holds another match now.
    std::fs::write(&file, "new\nneedle one\nneedle two\nend\n").unwrap();
    confirm_replace(&mut rig, &panel, "Replaced 1 matches in 1 files, 2 skipped because the file changed");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new\nneedle one\nneedle two\nend\n");
    assert_eq!(std::fs::read_to_string(rig.project().join("b.txt")).unwrap(), "pin\n");
}

#[gpui_kit::test]
fn a_popup_row_names_the_function_its_match_is_in(cx: &mut TestAppContext) {
    let mut rig =
        rig_with(cx, &[("a.py", b"needle = 1\ndef outer():\n    def inner():\n        needle()\n    needle()\n")]);
    let panel = popup_panel(&mut rig, false);
    rig.cx.simulate_input("needle");
    rig.cx.executor().advance_clock(DEBOUNCE);
    let p = panel.clone();
    rig.until("the matches", move |cx| p.read_with(cx, |p, _| p.groups().len() == 1 && !p.is_running()));
    rig.cx.run_until_parked();
    rig.cx.executor().advance_clock(FUNCTIONS_AFTER);
    let p = panel.clone();
    rig.until("the functions", move |cx| p.read_with(cx, |p, _| p.function_of(0, 1).is_some()));
    let names =
        panel.read_with(&rig.cx, |p, _| (0..3).map(|h| p.function_of(0, h).map(str::to_owned)).collect::<Vec<_>>());
    assert_eq!(names, [None, Some("inner".to_owned()), Some("outer".to_owned())]);
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("search-function-2").is_some(), "the row shows it");
    assert!(rig.cx.debug_bounds("search-function-1").is_none(), "a match outside any function has none");
}

#[gpui_kit::test]
fn replace_in_files_has_one_undo_for_open_and_closed_files(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"needle one\n"), ("b.txt", b"needle two\n")]);
    let panel = replacing(&mut rig, "needle", "pin", 2);
    confirm_replace(&mut rig, &panel, "Replaced 2 matches in 2 files");
    let a = rig.project().join("a.txt");
    let b = rig.project().join("b.txt");
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "pin one\n");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "pin two\n");
    let ws = rig.ws.clone();
    rig.until_clocked("undo record", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|d| d.read(cx).refactoring()))
    });
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until_clocked("both originals", |_| {
        std::fs::read_to_string(&a).is_ok_and(|v| v == "needle one\n")
            && std::fs::read_to_string(&b).is_ok_and(|v| v == "needle two\n")
    });
}
