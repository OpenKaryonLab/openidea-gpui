//! Change bars, error stripe, occurrences, brackets, sticky lines, breadcrumbs, gutter icons and the status bar paths,
//! through a real host in a temporary project.

mod common;

use common::{Rig, git_cli, rig_with};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{FoldRange, Position, RopeExt as _};
use gpui_kit::{Entity, EntityInputHandler as _, TestAppContext};
use ide_core::{Diagnostic, IdeEvent, Pos, Range, Severity};
use ide_gpui::backend::BackendEvent;
use ide_gpui::decor;
use ide_gpui::editor::DocView;
use ide_gpui::theme::Palette;
use std::path::Path;

fn open(rig: &mut Rig, name: &str) -> Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

/// Like `Rig::until`, and the test clock moves on so that debounce timers fire.
fn wait(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    // No faster than the wall clock: the editor asks for a while whether the host has its text.
    rig.until_clocked(what, |cx| {
        cx.update(|window, _| window.refresh());
        done(cx)
    });
}

fn project_file(rig: &Rig, name: &str, text: &str) {
    let file = rig.project().join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

fn edit(rig: &mut Rig, view: &Entity<DocView>, at: Position, text: &str) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(at, window, cx);
        s.insert(text.to_owned(), window, cx);
    });
    rig.cx.run_until_parked();
}

fn redraw(rig: &mut Rig) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn change_bars_compare_with_head_and_roll_back(cx: &mut TestAppContext) {
    let text: String = (1..=20).map(|i| format!("line {i}\n")).collect();
    let mut rig = rig_with(cx, &[("a.txt", text.as_bytes())]);
    let dir = rig.project();
    git_cli(&dir, &["init", "-q"]);
    for args in
        [["config", "user.name", "T"], ["config", "user.email", "t@example.com"], ["config", "commit.gpgsign", "false"]]
    {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "first"]);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, Position::new(2, 0), "changed ");
    wait(&mut rig, "one modified hunk", |cx| view.read_with(cx, |v, _| v.decor.hunks.len() == 1));
    view.read_with(&rig.cx, |v, cx| {
        assert_eq!(v.decor.gutter_ranges(cx).len(), 1);
        assert_eq!(decor::hunk_at_row(v, 2, cx), Some(0));
        assert_eq!(decor::hunk_at_row(v, 5, cx), None);
    });
    // The bar follows the line when text is added above it, before any recomputation.
    edit(&mut rig, &view, Position::new(0, 0), "new first line\n");
    view.read_with(&rig.cx, |v, cx| assert_eq!(decor::hunk_at_row(v, 3, cx), Some(0)));
    wait(&mut rig, "two hunks", |cx| view.read_with(cx, |v, _| v.decor.hunks.len() == 2));
    // Rolling back every hunk gives the committed text again and the bars go.
    for _ in 0..2 {
        rig.cx.update(|window, cx| view.update(cx, |v, cx| decor::rollback(v, 0, window, cx)));
        wait(&mut rig, "a rollback", |cx| view.read_with(cx, |v, _| v.decor.popup.is_none()));
        let n = view.read_with(&rig.cx, |v, _| v.decor.hunks.len());
        wait(&mut rig, "fewer hunks", |cx| view.read_with(cx, |v, _| v.decor.hunks.len() < n));
    }
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), text);
}

#[gpui_kit::test]
fn deleted_lines_leave_a_triangle_row_and_the_margin_follows_the_settings(cx: &mut TestAppContext) {
    let text: String = (1..=20).map(|i| format!("line {i}\n")).collect();
    let mut rig = rig_with(cx, &[("a.txt", text.as_bytes())]);
    let dir = rig.project();
    git_cli(&dir, &["init", "-q"]);
    for args in
        [["config", "user.name", "T"], ["config", "user.email", "t@example.com"], ["config", "commit.gpgsign", "false"]]
    {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "first"]);
    let view = open(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let from = text.find("line 6").unwrap();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(from..from + 14, cx);
        s.replace_text_in_range(None, "", window, cx);
    });
    wait(&mut rig, "a deleted hunk", |cx| view.read_with(cx, |v, _| v.decor.hunks.len() == 1));
    view.read_with(&rig.cx, |v, cx| assert_eq!(v.decor.deleted_rows(v.state.read(cx).text(), cx), [5]));

    assert_eq!(view.read_with(&rig.cx, |v, _| v.margin_column), 120);
    let (host, window) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().host.clone(), w.backend().window.clone()));
    ide_host::ops::project::settings_set(
        &host,
        &window,
        ide_workspace::settings::SettingsScope::Global,
        "editor.codeStyle.hardWrapAt".into(),
        "100".into(),
    )
    .unwrap();
    wait(&mut rig, "the margin", |cx| view.read_with(cx, |v, _| v.margin_column == 100));
}

fn fake_diagnostic(rig: &mut Rig, path: &Path, start: Pos, end: Pos, severity: Severity) {
    fake_diagnostics(rig, path, &[(start, end, severity)]);
}

fn fake_diagnostics(rig: &mut Rig, path: &Path, found: &[(Pos, Pos, Severity)]) {
    let items = found
        .iter()
        .map(|&(start, end, severity)| Diagnostic {
            range: Range::new(start, end),
            severity,
            message: "bad".into(),
            source: None,
            code: None,
            unnecessary: false,
            deprecated: false,
            server: None,
        })
        .collect();
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event = IdeEvent::Diagnostics { path: path.to_path_buf().into(), source: "test".into(), items };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_error_stripe_marks_problems_and_the_widget_walks_them(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo bad\nthree\n")]);
    let view = open(&mut rig, "a.txt");
    let file = rig.project().join("a.txt");
    fake_diagnostic(&mut rig, &file, Pos::new(1, 4), Pos::new(1, 7), Severity::Error);
    view.read_with(&rig.cx, |v, cx| assert_eq!(v.decor.stripe_ranges(cx), std::slice::from_ref(&(8..11))));
    rig.cx.update(|window, cx| view.update(cx, |v, cx| decor::goto_problem(v, true, window, cx)));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx)), Position::new(1, 4));
}

#[gpui_kit::test]
fn the_bracket_at_the_caret_gets_its_partner_marked(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"fn a(b: (u8, u8)) {}\n")]);
    let view = open(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.set_cursor_position(Position::new(0, 5), window, cx));
    redraw(&mut rig);
    view.read_with(&rig.cx, |v, cx| assert_eq!(v.decor.bracket_ranges(cx), [4..5, 16..17]));
    state.update_in(&mut rig.cx, |s, window, cx| s.set_cursor_position(Position::new(0, 2), window, cx));
    redraw(&mut rig);
    view.read_with(&rig.cx, |v, cx| assert!(v.decor.bracket_ranges(cx).is_empty()));
}

fn caret_marks(file: &str, text: &str, at: usize, want: Vec<std::ops::Range<usize>>, cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[(file, text.as_bytes())]);
    let view = open(&mut rig, file);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    wait(&mut rig, "the marks after the parse", |cx| {
        state.update_in(cx, |s, window, cx| s.set_cursor_position(Position::new(0, at as u32), window, cx));
        view.read_with(cx, |v, cx| v.decor.bracket_ranges(cx) == want)
    });
}

#[gpui_kit::test]
fn brackets_in_strings_do_not_count(cx: &mut TestAppContext) {
    let code = "fn a() { let x = (\")\", 1); }\n";
    let open = code.find("(\"").unwrap();
    let close = code.find(", 1)").unwrap() + 3;
    caret_marks("a.rs", code, open + 1, vec![open..open + 1, close..close + 1], cx);
}

#[gpui_kit::test]
fn the_names_of_an_html_tag_pair_are_marked(cx: &mut TestAppContext) {
    caret_marks("b.html", "<div><p>x</p></div>\n", 2, vec![1..4, 15..18], cx);
}

#[gpui_kit::test]
fn a_selection_marks_its_other_occurrences_after_the_debounce(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"alpha beta alpha gamma alpha\n")]);
    let view = open(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(0..5, cx));
    redraw(&mut rig);
    wait(&mut rig, "the occurrences", |cx| view.read_with(cx, |v, cx| v.decor.occurrence_ranges(cx).len() == 3));
}

const RUST: &str = "struct Shop;\n\nimpl Shop {\n    fn open(&self) {\n        let a = 1;\n        let b = 2;\n        let c = 3;\n        let d = 4;\n        let e = 5;\n        let f = 6;\n    }\n}\n\nfn main() {}\n";

#[gpui_kit::test]
fn the_outline_feeds_breadcrumbs_sticky_lines_and_the_status_path(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    project_file(&rig, "src/main.rs", &format!("{RUST}{}", "// filler\n".repeat(200)));
    let view = open(&mut rig, "src/main.rs");
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| !v.decor.outline.is_empty()));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    // The editor can finish its background parse after the independent outline request.
    wait(&mut rig, "syntax colours in the editor", |cx| {
        state.read_with(cx, |s, _| s.syntax_styles(&(0..RUST.len())).iter().any(|(_, style)| style.color.is_some()))
    });
    state.update_in(&mut rig.cx, |s, window, cx| s.set_cursor_position(Position::new(5, 4), window, cx));
    let root = rig.project();
    let labels = view.read_with(&rig.cx, |v, cx| {
        ide_gpui::deco_ui::crumbs(v, Some(&root), cx).into_iter().map(|c| c.label).collect::<Vec<_>>()
    });
    assert_eq!(&labels[1..4], ["src", "main.rs", "impl Shop"].map(String::from).as_slice().get(0..3).unwrap());
    assert!(labels.last().unwrap().contains("open"));
    // With the first rows scrolled out, the header of the method is pinned.
    state.update_in(&mut rig.cx, |s, _, cx| s.set_scroll_y_f64(-(22. * 5.), cx));
    redraw(&mut rig);
    redraw(&mut rig);
    let rows = state.read_with(&rig.cx, |s, _| (s.visible_row_range(), s.scroll_y_f64()));
    view.read_with(&rig.cx, |v, _| {
        let o = &v.decor.outline;
        let dump: Vec<_> = (0..o.len()).map(|i| (o.node(i).name.clone(), o.node(i).start, o.node(i).end)).collect();
        assert!(v.decor.sticky_rows >= 1, "pinned {} rows {rows:?} {dump:?}", v.decor.sticky_rows)
    });
    // The pinned line starts at the code column, numbered in the gutter, with its syntax colours.
    let (cols, pinned, code_x, left) = view.update(&mut rig.cx, |v, cx| {
        let s = v.state.read(cx);
        let at = s.text().line_start_offset(s.visible_row_range().unwrap().start);
        let code_x = s.range_to_bounds(&(at..at)).unwrap().left();
        (
            ide_gpui::deco_ui::sticky_columns(v, cx).unwrap(),
            ide_gpui::deco_ui::pinned(v, cx),
            code_x,
            s.input_bounds().left(),
        )
    });
    assert_eq!(cols.code, code_x - left);
    assert!(cols.code > gpui_kit::px(40.), "the gutter is not empty");
    assert!(cols.numbers.0 + cols.numbers.1 <= cols.code);
    let header = pinned.iter().find(|p| p.text.contains("fn open")).expect("the method header");
    assert!(
        header.runs.iter().any(|(r, st)| &header.text[r.clone()] == "fn" && st.color.is_some()),
        "{:?}",
        header.runs
    );
    // The indentation widget reads the file.
    view.read_with(&rig.cx, |v, _| assert_eq!(v.decor.indent, (4, true)));
}

#[gpui_kit::test]
fn a_play_icon_opens_a_menu_and_the_breakpoint_beside_it_stays_clickable(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, point, px};
    let mut rig = rig_with(cx, &[]);
    project_file(&rig, "src/main.rs", RUST);
    rig.trust();
    let view = open(&mut rig, "src/main.rs");
    wait(&mut rig, "the run target", |cx| view.read_with(cx, |v, _| v.decor.marks.nth(13, 0).is_some()));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let (rb, ib, lh, icons) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::Icons).unwrap();
        (s.row_bounds(13).unwrap(), s.input_bounds(), s.line_height().unwrap(), x + width)
    });
    let y = rb.origin.y + rb.size.height / 2.;
    // The icons sit next to the code, slot 0 at the column's right end.
    let slot = |n: f32| point(icons - lh * (0.8 * n) - px(6.), y);

    rig.cx.simulate_mouse_down(slot(1.), MouseButton::Left, Modifiers::none());
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    let file = view.read_with(&rig.cx, |v, _| v.path.clone());
    assert_eq!(
        bps.read_with(&rig.cx, |b, _| b.in_file(&file).iter().map(|b| b.line).collect::<Vec<_>>()),
        [13],
        "slot 1 is the breakpoint"
    );
    assert!(view.read_with(&rig.cx, |v, _| v.decor.run_menu.is_none()));

    rig.cx.simulate_mouse_down(slot(0.), MouseButton::Left, Modifiers::none());
    assert!(
        view.read_with(&rig.cx, |v, _| v.decor.run_menu.is_some()),
        "slot 0 is the play icon, on the row of a breakpoint"
    );
    rig.cx.run_until_parked();
    rig.cx.simulate_click(point(ib.origin.x + px(40.), rb.origin.y + lh + px(16.)), Modifiers::none());
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    // The compile step has a tab of its own, and the program's can join it before the next look.
    rig.until("the run tab", |cx| run.read_with(cx, |r, _| r.tab_count() > 0));
}

#[gpui_kit::test]
fn the_run_menu_is_drawn_inside_the_window_above_the_panels_and_escape_closes_it(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, point, px};
    let mut rig = rig_with(cx, &[]);
    project_file(&rig, "src/main.rs", RUST);
    rig.trust();
    let view = open(&mut rig, "src/main.rs");
    wait(&mut rig, "the run target", |cx| view.read_with(cx, |v, _| v.decor.marks.nth(13, 0).is_some()));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let (rb, lh, icons) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::Icons).unwrap();
        (s.row_bounds(13).unwrap(), s.line_height().unwrap(), x + width)
    });
    let window = rig.cx.update(|window, _| window.bounds().size);
    rig.cx.update(|window, cx| window.blur(cx));
    rig.cx.simulate_mouse_down(point(icons - lh * 0.8 - px(6.), rb.center().y), MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_down(point(icons - px(6.), rb.center().y), MouseButton::Left, Modifiers::none());
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.decor.run_menu.is_some()));
    let menu = rig.cx.debug_bounds("run-menu").expect("the menu");
    assert!(menu.bottom() <= window.height && menu.top() >= px(0.), "{menu:?} inside {window:?}");
    rig.cx.simulate_mouse_up(point(icons - px(6.), rb.center().y), MouseButton::Left, Modifiers::none());
    rig.cx.run_until_parked();
    let text = state.read_with(&rig.cx, |s, _| s.text().to_string());
    rig.cx.simulate_keystrokes("enter down x backspace");
    assert_eq!(state.read_with(&rig.cx, |s, _| s.text().to_string()), text, "the keys go to the menu");
    assert!(view.read_with(&rig.cx, |v, _| v.decor.run_menu.is_some()), "releasing the button keeps the menu");
    rig.cx.simulate_keystrokes("escape");
    assert!(view.read_with(&rig.cx, |v, _| v.decor.run_menu.is_none()), "Escape closes the menu");

    rig.cx.simulate_mouse_down(point(icons - px(6.), rb.center().y), MouseButton::Left, Modifiers::none());
    assert!(view.read_with(&rig.cx, |v, _| v.decor.run_menu.is_some()));
    rig.cx.update(|window, cx| window.blur(cx));
    for _ in 0..2 {
        rig.cx.update(|window, cx| _ = window.draw(cx));
        rig.cx.run_until_parked();
    }
    assert!(view.read_with(&rig.cx, |v, _| v.decor.run_menu.is_none()), "losing focus closes the menu");
}

#[gpui_kit::test]
fn the_status_bar_branch_opens_its_popup_and_the_theme_has_a_current_line(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let branch = rig.ws.read_with(&rig.cx, |w, _| w.status_branch().clone());
    rig.cx.update(|_, cx| branch.update(cx, |b, cx| b.toggle(cx)));
    assert!(branch.read_with(&rig.cx, |b, _| b.is_open()));
    let line = Palette::of(false).current_line;
    rig.cx.read(|cx| assert_eq!(cx.theme().highlight_theme.style.editor_active_line, Some(line)));
}

#[gpui_kit::test]
fn f2_and_shift_f2_walk_the_problems(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo bad\nthree bad\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = open(&mut rig, "a.txt");
    let file = rig.project().join("a.txt");
    fake_diagnostics(
        &mut rig,
        &file,
        &[(Pos::new(1, 4), Pos::new(1, 7), Severity::Error), (Pos::new(2, 6), Pos::new(2, 9), Severity::Warning)],
    );
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    let line = |rig: &Rig| state.read_with(&rig.cx, |s, _| s.cursor_position().line);
    rig.cx.simulate_keystrokes("f2");
    assert_eq!(line(&rig), 1);
    rig.cx.simulate_keystrokes("f2");
    assert_eq!(line(&rig), 2);
    rig.cx.simulate_keystrokes("shift-f2");
    assert_eq!(line(&rig), 1);
}

#[gpui_kit::test]
fn the_old_text_of_a_hunk_scrolls_sideways(cx: &mut TestAppContext) {
    let long = format!("{}\n", "word ".repeat(80));
    let mut rig = rig_with(cx, &[("a.txt", long.as_bytes())]);
    let dir = rig.project();
    git_cli(&dir, &["init", "-q"]);
    for args in
        [["config", "user.name", "T"], ["config", "user.email", "t@example.com"], ["config", "commit.gpgsign", "false"]]
    {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "first"]);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, Position::new(0, 0), "x");
    wait(&mut rig, "a hunk", |cx| view.read_with(cx, |v, _| v.decor.hunks.len() == 1));
    rig.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            v.decor.popup = Some(0);
            cx.notify();
        })
    });
    redraw(&mut rig);
    let before = rig.cx.debug_bounds("hunk-old-text").expect("old text").origin.x;
    let at = rig.cx.debug_bounds("hunk-old").expect("old text box").center();
    rig.cx.simulate_event(gpui_kit::ScrollEvent {
        position: at,
        delta: gpui_kit::ScrollDelta::Pixels(gpui_kit::point(gpui_kit::px(-120.), gpui_kit::px(0.))),
        ..Default::default()
    });
    redraw(&mut rig);
    let after = rig.cx.debug_bounds("hunk-old-text").expect("old text").origin.x;
    assert!(after < before, "the text moved left: {before:?} -> {after:?}");
}

#[gpui_kit::test]
fn the_hunk_popup_opens_the_diff_of_the_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\n")]);
    let dir = rig.project();
    git_cli(&dir, &["init", "-q"]);
    for args in
        [["config", "user.name", "T"], ["config", "user.email", "t@example.com"], ["config", "commit.gpgsign", "false"]]
    {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "first"]);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, Position::new(1, 0), "x");
    wait(&mut rig, "a hunk", |cx| view.read_with(cx, |v, _| v.decor.hunks.len() == 1));
    rig.cx.update(|window, cx| view.update(cx, |v, cx| decor::goto_hunk(v, 0, window, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let words = |rig: &Rig| view.read_with(&rig.cx, |v, cx| v.decor.popup_word_ranges(cx));
    assert_eq!(words(&rig), Vec::<std::ops::Range<usize>>::new(), "the whole line is another word");
    let at = rig.cx.debug_bounds("hunk-diff").expect("the Show Diff button").center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    assert!(area.read_with(&rig.cx, |a, _| a.diff_tab().is_some_and(|(_, front)| front)));
}

#[gpui_kit::test]
fn the_hunk_popup_stages_its_change(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\n")]);
    rig.trust();
    let dir = rig.project();
    git_cli(&dir, &["init", "-q"]);
    for args in
        [["config", "user.name", "T"], ["config", "user.email", "t@example.com"], ["config", "commit.gpgsign", "false"]]
    {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "first"]);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, Position::new(1, 0), "x");
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
    wait(&mut rig, "saved with a hunk", |cx| view.read_with(cx, |v, _| !v.is_dirty() && v.decor.hunks.len() == 1));
    rig.cx.update(|window, cx| view.update(cx, |v, cx| decor::goto_hunk(v, 0, window, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds("hunk-stage").expect("the Stage button").center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    wait(&mut rig, "the change in the index", |_| {
        let out = std::process::Command::new("git").args(["diff", "--cached"]).current_dir(&dir).output().unwrap();
        String::from_utf8_lossy(&out.stdout).contains("+xtwo")
    });
}

#[gpui_kit::test]
fn the_hunk_popup_commits_only_its_change_and_keeps_what_is_staged(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\n\n\n\ntwo\n\n\n\nthree\n"), ("b.txt", b"b\n")]);
    rig.trust();
    let dir = rig.project();
    git_cli(&dir, &["init", "-q"]);
    for args in
        [["config", "user.name", "T"], ["config", "user.email", "t@example.com"], ["config", "commit.gpgsign", "false"]]
    {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "first"]);
    // One change of the file and another file are staged; the change that is committed is not.
    std::fs::write(dir.join("a.txt"), "ONE\n\n\n\ntwo\n\n\n\nthree\n").unwrap();
    std::fs::write(dir.join("b.txt"), "b staged\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    std::fs::write(dir.join("a.txt"), "ONE\n\n\n\nTWO\n\n\n\nTHREE\n").unwrap();
    let view = open(&mut rig, "a.txt");
    wait(&mut rig, "three hunks", |cx| view.read_with(cx, |v, _| v.decor.hunks.len() == 3));
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    wait(&mut rig, "the status", |cx| git.read_with(cx, |g, _| g.busy.is_none() && g.changes.len() == 2));

    rig.cx.update(|window, cx| view.update(cx, |v, cx| decor::goto_hunk(v, 1, window, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds("hunk-commit").expect("the Commit button").center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    rig.cx.simulate_input("only two");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Commit", window, cx)));
    let out = |args: &[&str]| git_cli(&dir, args);
    wait(&mut rig, "the commit", |cx| {
        git.read_with(cx, |g, _| g.busy.is_none()) && out(&["log", "-1", "--format=%s"]).trim() == "only two"
    });
    assert_eq!(git.read_with(&rig.cx, |g, _| g.output.clone()), "");
    assert_eq!(out(&["show", "--name-only", "--format=", "HEAD"]).trim(), "a.txt");
    assert_eq!(out(&["show", "HEAD:a.txt"]), "one\n\n\n\nTWO\n\n\n\nthree\n");
    assert_eq!(out(&["show", ":a.txt"]), "ONE\n\n\n\nTWO\n\n\n\nthree\n", "the other staged change stays staged");
    assert_eq!(out(&["show", ":b.txt"]), "b staged\n");
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "ONE\n\n\n\nTWO\n\n\n\nTHREE\n");
}

#[gpui_kit::test]
fn the_branch_widget_is_as_wide_as_its_name(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let dir = rig.project();
    git_cli(&dir, &["init", "-q", "-b", "a-rather-long-branch-name-for-the-widget"]);
    for args in
        [["config", "user.name", "T"], ["config", "user.email", "t@example.com"], ["config", "commit.gpgsign", "false"]]
    {
        git_cli(&dir, &args);
    }
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-q", "-m", "first"]);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    wait(&mut rig, "the long name", |cx| cx.update(|window, cx| bar.read(cx).branch_width(window, cx) > 220.));
}

#[gpui_kit::test]
fn long_lines_wrap_clear_of_the_inspection_widget(cx: &mut TestAppContext) {
    let long = format!("fn main() {{ {} }}\n", "let value = 1; ".repeat(60));
    let mut rig = rig_with(cx, &[("long.rs", long.as_bytes())]);
    let view = open(&mut rig, "long.rs");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    // Rust source files are outside the default soft-wrap patterns.
    state.update_in(&mut rig.cx, |s, window, cx| s.set_soft_wrap(true, window, cx));
    let end = long.trim_end().len();
    let widest = |rig: &mut Rig| {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        state.read_with(&rig.cx, |s, _| {
            (0..end).filter_map(|at| s.range_to_bounds(&(at..at + 1))).map(|b| b.right()).reduce(|a, b| a.max(b))
        })
    };
    let clean = widest(&mut rig).expect("the line is laid out");
    let file = rig.project().join("long.rs");
    let shown = (0..3).map(|i| (Pos::new(0, i), Pos::new(0, i + 1), Severity::Error)).collect::<Vec<_>>();
    fake_diagnostics(&mut rig, &file, &shown);
    wait(&mut rig, "the counts", |cx| view.read_with(cx, |v, cx| v.diagnostics_shown(cx) == 3));
    let counted = widest(&mut rig).expect("laid out again");
    assert!(counted < clean, "text reaches {counted:?} with the widget, {clean:?} without: its corner covers it");
}

#[gpui_kit::test]
fn a_pinned_line_number_of_three_digits_stays_on_one_line_in_the_gutter(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    let filler = "    // filler\n".repeat(120);
    project_file(&rig, "src/main.rs", &format!("fn main() {{\n{filler}}}\n\nfn later() {{\n{filler}}}\n"));
    let view = open(&mut rig, "src/main.rs");
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| !v.decor.outline.is_empty()));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, _, cx| s.set_scroll_y_f64(-(22. * 150.), cx));
    redraw(&mut rig);
    redraw(&mut rig);
    let number = rig.cx.debug_bounds("sticky-number-0").expect("the pinned number is drawn");
    let (_, width) = state.read_with(&rig.cx, |s, _| {
        s.gutter_column_span(gpui_kit::component::input::GutterColumn::LineNumbers).unwrap()
    });
    assert!(number.size.height < gpui_kit::px(22.) * 1.5, "one line, not wrapped: {number:?}");
    assert!(number.size.width <= width + gpui_kit::px(1.), "{number:?} in a column of {width:?}");
}

#[gpui_kit::test]
fn the_hunk_popup_marks_the_changed_words_until_it_closes(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"let total = 1;\nend\n")]);
    let dir = rig.project();
    git_cli(&dir, &["init", "-q"]);
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["-c", "user.name=T", "-c", "user.email=t@example.com", "commit", "-q", "-m", "first"]);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, Position::new(0, 4), "sub");
    wait(&mut rig, "a hunk", |cx| view.read_with(cx, |v, _| v.decor.hunks.len() == 1));
    let words = |rig: &Rig| view.read_with(&rig.cx, |v, cx| v.decor.popup_word_ranges(cx));
    assert!(words(&rig).is_empty());
    rig.cx.update(|window, cx| view.update(cx, |v, cx| decor::goto_hunk(v, 0, window, cx)));
    assert_eq!(words(&rig), std::slice::from_ref(&(4..12)));
    edit(&mut rig, &view, Position::new(1, 0), "x");
    assert!(words(&rig).is_empty(), "an edit closes the popup and takes the marks away");
}

#[gpui_kit::test]
fn a_style_sheet_shows_its_colours_and_paints_them_behind_the_text_on_request(cx: &mut TestAppContext) {
    use ide_gpui::decor::MarkKind;
    let css = "a {\n  color: #ff0000;\n  background: var(--brand);\n}\n";
    let mut rig =
        common::rig_with(cx, &[("a.css", css.as_bytes()), ("vars.css", b":root {\n  --brand: #336699;\n}\n")]);
    let file = rig.project().join("a.css");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    // The other file's variable is known once the project is indexed.
    let v = view.clone();
    rig.until("both swatches", |cx| {
        v.update(cx, ide_gpui::decor::open);
        v.read_with(cx, |v, _| v.decor.marks.nth(1, 0).is_some() && v.decor.marks.nth(2, 0).is_some())
    });
    let mark = |rig: &Rig, row| view.read_with(&rig.cx, |v, _| v.decor.marks.nth(row, 0)).unwrap().kind;
    assert!(matches!(mark(&rig, 1), MarkKind::Color(_, None)));
    let MarkKind::Color(_, Some((path, at))) = mark(&rig, 2) else { panic!("a resolved variable") };
    assert!(path.ends_with("vars.css") && at.line == 1, "{path:?} {at:?}");
    assert!(view.read_with(&rig.cx, |v, cx| v.decor.swatch_ranges(cx)).is_empty());

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "editor.appearance.colorPreviewBackground".into(),
        "true".into(),
    )
    .unwrap();
    let v = view.clone();
    rig.until("the painted colours", |cx| {
        v.update(cx, ide_gpui::decor::open);
        v.read_with(cx, |v, cx| v.decor.swatch_ranges(cx).len() == 2)
    });
}

#[gpui_kit::test]
fn android_colours_and_documentation_tags_of_java(cx: &mut TestAppContext) {
    let java = "/** @param c {@link Color} */\nclass A { int c = Color.parseColor(\"#80FF0000\"); }\n";
    let mut rig = common::rig_with(cx, &[("A.java", java.as_bytes())]);
    let file = rig.project().join("A.java");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let v = view.clone();
    rig.until_clocked("the swatch and the tags", |cx| {
        v.read_with(cx, |v, cx| v.decor.marks.nth(1, 0).is_some() && !v.decor.doc_ranges(cx).is_empty())
    });
    let tags = view.read_with(&rig.cx, |v, cx| v.decor.doc_ranges(cx));
    let tags: Vec<_> = tags.into_iter().map(|r| &java[r]).collect();
    assert_eq!(tags, ["/** ", "@param", " ", "c", " {", "@link", " Color} */"]);
}

#[gpui_kit::test]
fn a_fold_that_hides_a_usage_takes_the_usage_colour(cx: &mut TestAppContext) {
    let text = "let abc = 1;\nfn f() {\n    abc;\n}\nfn g() {\n    other;\n}\n";
    let (mut rig, _) = common::rig_fake(cx, &[("a.fk", text.as_bytes())]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let folds = vec![FoldRange::new(1, 4), FoldRange::new(4, 7)];
    rig.cx.update(|_, cx| {
        state.update(cx, |s, cx| {
            s.set_selected_range(5..5, cx);
            s.apply_highlighter_fold_candidates(folds, cx);
        })
    });
    let v = view.clone();
    wait(&mut rig, "the occurrences", |cx| v.read_with(cx, |v, cx| v.decor.occurrence_ranges(cx).len() == 2));
    let tints = |rig: &mut Rig, folded| {
        rig.cx.update(|_, cx| {
            state.update(cx, |s, cx| {
                assert!(s.set_folded(1, folded, cx) && s.set_folded(4, folded, cx));
            })
        });
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        view.read_with(&rig.cx, |v, _| v.decor.fold_tints.borrow().clone())
    };
    let folded = tints(&mut rig, true);
    let colour = rig.cx.read(|cx| ide_gpui::theme::palette(cx).identifier_read);
    assert_eq!(folded.into_iter().collect::<Vec<_>>(), [(1, colour)], "only the block that hides `abc`");
    assert!(tints(&mut rig, false).is_empty());
}

#[gpui_kit::test]
fn a_colour_of_the_language_server_is_a_swatch_before_its_class(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake(cx, &[("a.fk", b"class tw_red x\nplain\ntw_red\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let swatches = move |cx: &mut gpui_kit::VisualTestContext| {
        let red = gpui_kit::rgb(0xff0000).into();
        let of = |s: &gpui_kit::component::input::EditorState| {
            s.inlay_hints().iter().filter(|h| h.color == Some(red)).map(|h| h.offset).collect::<Vec<_>>()
        };
        state.read_with(cx, |s, _| of(s))
    };
    wait(&mut rig, "the swatches", |cx| swatches(cx) == [6, 21]);
}

#[gpui_kit::test]
fn a_shell_block_of_a_markdown_file_runs_in_the_terminal_of_a_trusted_project(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, point, px};
    let mut rig = rig_with(cx, &[]);
    project_file(&rig, "docs/a.md", "# A\n\n```sh\n$ pwd > where.txt # here\n```\n");
    let view = open(&mut rig, "docs/a.md");
    rig.settle(std::time::Duration::from_secs(1));
    let icon = |cx: &gpui_kit::VisualTestContext| view.read_with(cx, |v, _| v.decor.marks.nth(2, 0).is_some());
    assert!(!icon(&rig.cx), "no icon before the project is trusted");
    rig.trust();
    wait(&mut rig, "the run icon", |cx| icon(cx));

    edit(&mut rig, &view, Position::new(0, 0), "new\n");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let (rb, icons) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::Icons).unwrap();
        (s.row_bounds(3).unwrap(), x + width)
    });
    rig.cx.simulate_mouse_down(point(icons - px(6.), rb.center().y), MouseButton::Left, Modifiers::none());
    redraw(&mut rig);
    assert!(rig.cx.debug_bounds("run-command-0").is_some(), "the project's folder");
    let file_folder = rig.cx.debug_bounds("run-command-1").expect("the file's folder");
    rig.cx.simulate_click(file_folder.center(), Modifiers::none());
    let made = rig.project().join("docs/where.txt");
    wait(&mut rig, "the command", |_| std::fs::read_to_string(&made).is_ok_and(|t| t.trim_end().ends_with("docs")));
}

#[gpui_kit::test]
fn markdown_commands_have_no_icons_when_the_setting_is_off(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.md", b"```sh\nls\n```\n")]);
    rig.trust();
    let view = open(&mut rig, "a.md");
    let icon = |cx: &gpui_kit::VisualTestContext| view.read_with(cx, |v, _| v.decor.marks.nth(0, 0).is_some());
    wait(&mut rig, "the run icon", |cx| icon(cx));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let global = ide_workspace::SettingsScope::Global;
    let key = "languages.markdown.runCommands".to_owned();
    ide_host::ops::project::settings_set(&backend.host, &backend.window, global, key, "false".into()).unwrap();
    wait(&mut rig, "no icon", |cx| !icon(cx));
}
