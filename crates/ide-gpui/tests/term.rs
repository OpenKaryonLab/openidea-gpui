//! The terminal against a real shell started by the host, and the view on its own.

mod common;

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use common::{Rig, rig};
use gpui_kit::{
    AppContext as _, ClipboardItem, Entity, Focusable as _, TestAppContext, VisualTestContext, WindowOptions,
};
use ide_gpui::term::{SCROLLBACK, TermPanel, TermView, pipe};
use std::cell::RefCell;
use std::rc::Rc;

fn panel(rig: &mut Rig) -> Entity<TermPanel> {
    let weak = rig.ws.downgrade();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (panel, ()) = rig.cx.update(|window, cx| {
        let panel = cx.new(|cx| TermPanel::new(weak, backend, cx));
        panel.update(cx, |p, cx| p.new_tab(common::test_shell(), window, cx));
        (panel, ())
    });
    let p = panel.clone();
    rig.until("the shell", |cx| p.read_with(cx, |p, _| p.terminal_id(0).is_some()));
    panel
}

fn view(rig: &Rig, panel: &Entity<TermPanel>) -> Entity<TermView> {
    panel.read_with(&rig.cx, |p, _| p.active_view().unwrap().clone())
}

fn type_line(rig: &mut Rig, view: &Entity<TermView>, line: &str) {
    let line = format!("{line}\r");
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.write(line, cx)));
}

fn wait_text(rig: &mut Rig, view: &Entity<TermView>, needle: &str) {
    let view = view.clone();
    rig.until(needle, |cx| view.read_with(cx, |v, _| v.text().contains(needle)));
}

#[gpui_kit::test]
fn shell_output_becomes_cells(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let panel = panel(&mut rig);
    let view = view(&rig, &panel);
    // A shell may paint its first prompt after echoing our input. Start the output on a fresh row.
    let line = if cfg!(windows) {
        concat!(
            r#"$e = [char]27; "`n${e}[31mred${e}[0m $([char]0x4E16)$([char]0x754C) "#,
            r#"$([char]::ConvertFromUtf32(0x1F600)) ${e}[1;4;38;2;1;2;3mX${e}[0m""#
        )
    } else {
        r"printf '\n\033[31mred\033[0m \344\270\226\347\225\214 \360\237\230\200 \033[1;4;38;2;1;2;3mX\033[0m\n'"
    };
    type_line(&mut rig, &view, line);
    wait_text(&mut rig, &view, "red 世界");
    view.read_with(&rig.cx, |v, _| {
        use alacritty_terminal::index::{Column, Line, Point};
        let grid = v.grid();
        let rows = alacritty_terminal::grid::Dimensions::screen_lines(grid) as i32;
        let row = (-(v.history() as i32)..rows)
            .find(|&l| {
                "red ".chars().enumerate().all(|(i, c)| grid[Point::new(Line(l), Column(i))].c == c)
                    && grid[Point::new(Line(l), Column(4))].c == '世'
            })
            .expect("the output row");
        let at = |col: usize| &grid[Point::new(Line(row), Column(col))];
        assert_eq!((at(0).c, at(0).fg), ('r', Color::Named(NamedColor::Red)));
        assert_eq!(at(3).fg, Color::Named(NamedColor::Foreground));
        assert_eq!(at(4).c, '世');
        assert!(at(4).flags.contains(Flags::WIDE_CHAR));
        assert!(at(5).flags.contains(Flags::WIDE_CHAR_SPACER));
        assert_eq!(at(6).c, '界');
        assert_eq!(at(9).c, '😀');
        assert!(at(9).flags.contains(Flags::WIDE_CHAR));
        let x = at(12);
        assert_eq!(x.c, 'X');
        assert!(x.flags.contains(Flags::BOLD) && x.flags.intersects(Flags::UNDERLINE));
        assert!(matches!(x.fg, Color::Spec(c) if (c.r, c.g, c.b) == (1, 2, 3)));
    });
}

#[gpui_kit::test]
fn resizing_the_view_resizes_the_pty(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let panel = panel(&mut rig);
    let view = view(&rig, &panel);
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.resize(101, 31, cx)));
    let size = if cfg!(windows) {
        r#""$($Host.UI.RawUI.WindowSize.Height) $($Host.UI.RawUI.WindowSize.Width)""#
    } else {
        "stty size"
    };
    type_line(&mut rig, &view, size);
    wait_text(&mut rig, &view, "31 101");
}

#[gpui_kit::test]
fn exit_is_shown(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let panel = panel(&mut rig);
    let view = view(&rig, &panel);
    type_line(&mut rig, &view, "exit 5");
    let p = panel.clone();
    rig.until("the exit", |cx| p.read_with(cx, |p, _| p.exit_code(0) == Some(Some(5))));
    wait_text(&mut rig, &view, "[Process exited with code 5]");
}

fn alive(pid: &str) -> bool {
    ide_core::process::process_alive(pid.trim().parse().unwrap())
}

/// Prints the shell's own process id on a line of its own, as `PID=<id>`.
const PRINT_PID: &str = if cfg!(windows) { "\"`nPID=$PID\"" } else { r#"printf '\nPID=%s\n' "$$""# };

#[gpui_kit::test]
fn closing_the_tab_kills_the_shell(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let panel = panel(&mut rig);
    let view = view(&rig, &panel);
    type_line(&mut rig, &view, PRINT_PID);
    let v = view.clone();
    let mut pid = String::new();
    rig.until("the pid", |cx| {
        let text = v.read_with(cx, |v, _| v.text());
        pid = text.lines().filter_map(|l| l.strip_prefix("PID=")).collect();
        !pid.is_empty()
    });
    assert!(alive(&pid));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.close_tab(0, cx)));
    rig.until("the shell to die", |_| !alive(&pid));
}

#[gpui_kit::test]
fn a_flood_stays_bounded(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let panel = panel(&mut rig);
    let view = view(&rig, &panel);
    // In PowerShell 2 MB, still many times the scrollback: ConPTY passes output on far slower than a Unix PTY.
    let flood = if cfg!(windows) {
        r#"[Console]::Out.Write("0123456789`n" * 200000); "FLOOD-$(1+1)""#
    } else {
        "yes 0123456789 | head -c 40000000; echo FLOOD-$((1+1))"
    };
    type_line(&mut rig, &view, flood);
    // TermView yields to a frame timer between full batches. Waiting for the PTY
    // alone never advances that timer in the deterministic test executor.
    rig.until("FLOOD-2", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(16));
        view.read_with(cx, |v, _| v.text().contains("FLOOD-2"))
    });
    view.read_with(&rig.cx, |v, _| {
        assert_eq!(v.history(), SCROLLBACK);
        assert!(v.text().len() < 4_000_000);
    });
}

struct Standalone {
    cx: VisualTestContext,
    view: Entity<TermView>,
    sent: Rc<RefCell<Vec<String>>>,
}

fn standalone(cx: &mut TestAppContext) -> Standalone {
    let sent = Rc::new(RefCell::new(Vec::new()));
    let log = sent.clone();
    let (handle, view) = cx.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| {
            cx.new(|cx| {
                TermView::new(Box::new(move |t, _| log.borrow_mut().push(t)), Box::new(|_, _, _| {}), false, cx)
            })
        })
        .unwrap()
    });
    let mut cx = VisualTestContext::from_window(handle, cx);
    cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    cx.run_until_parked();
    Standalone { cx, view, sent }
}

impl Standalone {
    fn feed(&mut self, text: &str) {
        let text = text.to_owned();
        self.cx.update(|_, cx| self.view.update(cx, |v, cx| v.process(&text, cx)));
        self.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn shell_keys_reach_the_program_not_the_workspace(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    s.cx.simulate_keystrokes("tab shift-tab ctrl-c ctrl-d escape up ctrl-a alt-b");
    assert_eq!(*s.sent.borrow(), ["\t", "\x1b[Z", "\x03", "\x04", "\x1b", "\x1b[A", "\x01", "\x1bb"]);
    s.sent.borrow_mut().clear();
    s.cx.simulate_keystrokes("cmd-w cmd-s");
    assert!(s.sent.borrow().is_empty());
}

#[gpui_kit::test]
fn the_engine_answers_the_program(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    s.feed("ab\x1b[6n");
    assert_eq!(*s.sent.borrow(), ["\x1b[1;3R"]);
}

#[gpui_kit::test]
fn paste_is_bracketed_only_when_asked(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    s.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("a\nb\x1b[201~c".into())));
    s.cx.simulate_keystrokes("cmd-v");
    assert_eq!(*s.sent.borrow(), ["a\rb\x1b[201~c"]);
    s.sent.borrow_mut().clear();
    s.feed("\x1b[?2004h");
    s.cx.simulate_keystrokes("cmd-v");
    assert_eq!(*s.sent.borrow(), ["\x1b[200~a\rbc\x1b[201~"]);
}

#[gpui_kit::test]
fn double_click_selects_a_word_and_cmd_c_copies_it(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    s.feed("hello world\r\n");
    s.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("old".into())));
    let at = gpui_kit::point(gpui_kit::px(12.), gpui_kit::px(4.));
    for count in [1, 2] {
        s.cx.simulate_event(gpui_kit::MouseDownEvent {
            position: at,
            button: gpui_kit::MouseButton::Left,
            modifiers: Default::default(),
            click_count: count,
            first_mouse: false,
        });
    }
    s.cx.simulate_event(gpui_kit::MouseUpEvent {
        position: at,
        button: gpui_kit::MouseButton::Left,
        modifiers: Default::default(),
        click_count: 2,
    });
    s.cx.simulate_keystrokes("cmd-c");
    let copied = s.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("hello"));
    assert!(s.sent.borrow().is_empty());
}

#[gpui_kit::test]
fn the_wheel_scrolls_the_history(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    assert_ne!(s.view.read_with(&s.cx, |v, _| v.size()), (80, 24), "the window lays the grid out");
    s.feed(&(0..100).map(|i| format!("line {i}\r\n")).collect::<String>());
    assert_eq!(s.view.read_with(&s.cx, |v, _| v.display_offset()), 0);
    s.cx.simulate_event(gpui_kit::ScrollEvent {
        position: gpui_kit::point(gpui_kit::px(12.), gpui_kit::px(4.)),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., 5.)),
        modifiers: Default::default(),
        touch_phase: gpui_kit::TouchPhase::Moved,
        source: Default::default(),
    });
    assert_eq!(s.view.read_with(&s.cx, |v, _| v.display_offset()), 5);
}

#[gpui_kit::test]
fn a_full_pipe_slows_the_writer_instead_of_growing(cx: &mut TestAppContext) {
    let _ = cx;
    let (sink, _feed) = pipe();
    let writer = std::thread::spawn(move || (0..10_000).for_each(|_| sink.send("x".repeat(1024))));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!writer.is_finished(), "the writer must be waiting on the full queue");
    drop(_feed);
    writer.join().unwrap();
}

#[test]
fn key_table() {
    use gpui_kit::Modifiers;
    let none = Modifiers::default();
    let ctrl = Modifiers { control: true, ..none };
    let alt = Modifiers { alt: true, ..none };
    let shift = Modifiers { shift: true, ..none };
    let cmd = Modifiers { platform: true, ..none };
    let ctrl_shift = Modifiers { control: true, shift: true, ..none };
    let k = |key: &str, ch: Option<&str>, m: &Modifiers, app: bool| ide_gpui::term::encode_key(key, ch, m, app);
    type Row<'a> = (&'a str, Option<&'a str>, &'a Modifiers, bool, Option<&'a str>);
    let table: &[Row] = &[
        ("a", Some("a"), &none, false, Some("a")),
        ("a", Some("A"), &shift, false, Some("A")),
        ("a", None, &ctrl, false, Some("\x01")),
        ("z", None, &ctrl, false, Some("\x1a")),
        ("[", None, &ctrl, false, Some("\x1b")),
        ("\\", None, &ctrl, false, Some("\x1c")),
        ("space", None, &ctrl, false, Some("\0")),
        ("a", None, &alt, false, Some("\x1ba")),
        ("a", None, &Modifiers { alt: true, shift: true, ..none }, false, Some("\x1bA")),
        ("enter", None, &none, false, Some("\r")),
        ("tab", None, &none, false, Some("\t")),
        ("tab", None, &shift, false, Some("\x1b[Z")),
        ("escape", None, &none, false, Some("\x1b")),
        ("backspace", None, &none, false, Some("\x7f")),
        ("backspace", None, &alt, false, Some("\x1b\x7f")),
        ("up", None, &none, false, Some("\x1b[A")),
        ("up", None, &none, true, Some("\x1bOA")),
        ("left", None, &ctrl, false, Some("\x1b[1;5D")),
        ("right", None, &ctrl_shift, true, Some("\x1b[1;6C")),
        ("home", None, &none, false, Some("\x1b[H")),
        ("end", None, &none, true, Some("\x1bOF")),
        ("pageup", None, &none, false, Some("\x1b[5~")),
        ("delete", None, &none, false, Some("\x1b[3~")),
        ("f1", None, &none, false, Some("\x1bOP")),
        ("f5", None, &none, false, Some("\x1b[15~")),
        ("f12", None, &shift, false, Some("\x1b[24;2~")),
        ("c", Some("c"), &cmd, false, None),
        ("w", None, &cmd, false, None),
        ("shift", None, &shift, false, None),
    ];
    for (key, ch, m, app, want) in table {
        assert_eq!(k(key, *ch, m, *app).as_deref(), *want, "{key} {m:?} app={app}");
    }
}

#[gpui_kit::test]
fn text_arrives_from_the_input_method_not_from_key_codes(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    s.cx.simulate_input("привет \u{1F600}");
    assert_eq!(s.sent.borrow().concat(), "привет \u{1F600}");
    s.sent.borrow_mut().clear();
    // a key with a Russian layout's character and no text of its own: the key code must not be typed
    s.cx.update(|window, cx| {
        let stroke = gpui_kit::Keystroke { modifiers: Default::default(), key: "ф".into(), key_char: None };
        window.dispatch_event(
            gpui_kit::PlatformInput::KeyDown(gpui_kit::KeyDownEvent {
                keystroke: stroke,
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        )
    });
    assert!(s.sent.borrow().is_empty(), "{:?}", s.sent.borrow());
    s.view.update_in(&mut s.cx, |v, window, cx| {
        gpui_kit::EntityInputHandler::replace_text_in_range(v, None, "printf", window, cx)
    });
    assert_eq!(*s.sent.borrow(), ["printf"]);
}

#[gpui_kit::test]
fn composition_is_shown_until_it_is_committed(cx: &mut TestAppContext) {
    use gpui_kit::EntityInputHandler as _;
    let mut s = standalone(cx);
    s.view.update_in(&mut s.cx, |v, window, cx| v.replace_and_mark_text_in_range(None, "に", None, window, cx));
    assert!(s.sent.borrow().is_empty());
    assert_eq!(s.view.read_with(&s.cx, |v, _| v.marked().map(str::to_owned)).as_deref(), Some("に"));
    s.view.update_in(&mut s.cx, |v, window, cx| v.replace_text_in_range(None, "日本", window, cx));
    assert_eq!(*s.sent.borrow(), ["日本"]);
    assert_eq!(s.view.read_with(&s.cx, |v, _| v.marked().map(str::to_owned)), None);
}

#[cfg(unix)]
#[test]
fn sigterm_runs_the_handler_instead_of_dying() {
    let (tx, rx) = std::sync::mpsc::channel();
    ide_gpui::signals::on_terminate(move || tx.send(()).unwrap()).unwrap();
    unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
    rx.recv_timeout(std::time::Duration::from_secs(5)).expect("the handler ran");
}

#[gpui_kit::test]
fn shutting_the_backend_down_kills_the_shells(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let panel = panel(&mut rig);
    let view = view(&rig, &panel);
    type_line(&mut rig, &view, PRINT_PID);
    let v = view.clone();
    let mut pid = String::new();
    rig.until("the pid", |cx| {
        let text = v.read_with(cx, |v, _| v.text());
        pid = text.lines().filter_map(|l| l.strip_prefix("PID=")).collect();
        !pid.is_empty()
    });
    assert!(alive(&pid));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    std::thread::spawn(move || futures::executor::block_on(backend.shutdown()));
    rig.until("the shell to die", |_| !alive(&pid));
}

#[test]
fn shells_with_one_name_show_their_path() {
    let paths = [
        "/bin/zsh".to_owned(),
        "/bin/bash".to_owned(),
        "/opt/homebrew/bin/bash".to_owned(),
        "C:\\x\\pwsh.exe".to_owned(),
    ];
    assert_eq!(
        ide_gpui::term::shell_labels(&paths),
        ["zsh", "bash (/bin/bash)", "bash (/opt/homebrew/bin/bash)", "pwsh"]
    );
}

#[gpui_kit::test]
fn tabs_rename_reorder_and_offer_shells(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let panel = panel(&mut rig);
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.new_tab(common::test_shell(), window, cx)));
    let p = panel.clone();
    rig.until("the second shell", |cx| p.read_with(cx, |p, _| p.terminal_id(1).is_some()));
    let title = |rig: &Rig, i| panel.read_with(&rig.cx, |p, _| p.tab_title(i).map(str::to_owned));
    let first = title(&rig, 0).unwrap();

    panel.update(&mut rig.cx, |p, cx| p.rename_tab(0, "  build  ", cx));
    assert_eq!(title(&rig, 0).as_deref(), Some("build"));
    panel.update(&mut rig.cx, |p, cx| p.rename_tab(0, " ", cx));
    assert_eq!(title(&rig, 0), Some(first.clone()));

    panel.update(&mut rig.cx, |p, cx| p.rename_tab(0, "one", cx));
    let id0 = panel.read_with(&rig.cx, |p, _| p.terminal_id(0));
    panel.update(&mut rig.cx, |p, cx| p.move_tab(0, 1, cx));
    assert_eq!(title(&rig, 1).as_deref(), Some("one"));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.terminal_id(1)), id0);

    panel.update(&mut rig.cx, |p, cx| p.open_shell_menu(Default::default(), 0, cx));
    let p = panel.clone();
    rig.until("the shell list", |cx| p.read_with(cx, |p, _| !p.shells().is_empty()));
}

#[gpui_kit::test]
fn right_click_on_a_tab_offers_rename_session(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Terminal, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.terminal().clone());
    let p = panel.clone();
    rig.until("a tab", |cx| p.read_with(cx, |p, _| p.tab_title(0).is_some()));
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    let at = rig.cx.debug_bounds("term-tab-0").expect("the tab").center();
    rig.cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    let row = rig.cx.debug_bounds("term-tab-menu-0").expect("Rename Session").center();
    rig.cx.simulate_click(row, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    rig.cx.simulate_input("build");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.tab_title(0).map(str::to_owned)).as_deref(), Some("build"));
}

fn shown_panel(rig: &mut Rig) -> Entity<TermPanel> {
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Terminal, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.terminal().clone());
    let p = panel.clone();
    rig.until("a tab", |cx| p.read_with(cx, |p, _| p.terminal_id(0).is_some()));
    panel
}

fn settle(rig: &mut Rig) {
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
}

#[gpui_kit::test]
fn split_right_makes_a_second_group_and_a_dragged_tab_keeps_its_shell(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let panel = shown_panel(&mut rig);
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.new_tab(None, window, cx)));
    let p = panel.clone();
    rig.until("the second shell", |cx| p.read_with(cx, |p, _| p.terminal_id(1).is_some()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.group_count()), 1);

    settle(&mut rig);
    let at = rig.cx.debug_bounds("term-tab-1").expect("the tab").center();
    rig.cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    let row = rig.cx.debug_bounds("term-tab-menu-4").expect("Split Right").center();
    rig.cx.simulate_click(row, gpui_kit::Modifiers::none());
    let p = panel.clone();
    rig.until("the split shell", |cx| p.read_with(cx, |p, _| p.tab_count() == 3 && p.terminal_id(2).is_some()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.group_count()), 2);
    let groups = panel.read_with(&rig.cx, |p, _| (0..3).map(|i| p.tab_group(i).unwrap()).collect::<Vec<_>>());
    assert_eq!(groups[0], groups[1]);
    assert_ne!(groups[1], groups[2]);

    let moved = panel.read_with(&rig.cx, |p, _| p.terminal_id(1));
    settle(&mut rig);
    let from = rig.cx.debug_bounds("term-tab-1").expect("tab 1").center();
    let strips = ["term-strip-0", "term-strip-1", "term-strip-2", "term-strip-3"];
    let strip = rig.cx.debug_bounds(strips[groups[2] as usize]).expect("the other strip");
    let to = gpui_kit::point(strip.right() - gpui_kit::px(10.), strip.center().y);
    rig.cx.simulate_mouse_down(from, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
    for step in 1..=8 {
        let f = step as f32 / 8.;
        let at = gpui_kit::point(from.x + (to.x - from.x) * f, from.y + (to.y - from.y) * f);
        rig.cx.simulate_mouse_move(at, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
    }
    rig.cx.simulate_mouse_up(to, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    let (n, g, ids) = panel.read_with(&rig.cx, |p, _| {
        let at = (0..3).find(|i| p.terminal_id(*i) == moved).unwrap();
        (p.group_tabs(p.tab_group(at).unwrap()).len(), p.tab_group(at).unwrap(), p.group_count())
    });
    assert_eq!((n, ids), (2, 2), "the dragged tab joined the other group, which now has two tabs");
    assert_ne!(g, groups[0], "the dragged tab left its group");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.group_tabs(groups[0]).len()), 1, "the source keeps its other tab");
}

#[gpui_kit::test]
fn a_moved_tab_keeps_its_pty_and_an_emptied_group_goes_away(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let panel = panel(&mut rig);
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.new_tab(common::test_shell(), window, cx)));
    let p = panel.clone();
    rig.until("the second shell", |cx| p.read_with(cx, |p, _| p.terminal_id(1).is_some()));
    let (first, second) = panel.read_with(&rig.cx, |p, _| (p.terminal_id(0), p.terminal_id(1)));
    let g0 = panel.read_with(&rig.cx, |p, _| p.tab_group(0).unwrap());

    panel.update(&mut rig.cx, |p, cx| p.move_to_new_group(1, g0, true, false, cx));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.group_count()), 2);
    assert_eq!(panel.read_with(&rig.cx, |p, _| (p.terminal_id(0), p.terminal_id(1))), (first, second), "same shells");
    let g1 = panel.read_with(&rig.cx, |p, _| p.tab_group(1).unwrap());
    assert_ne!(g0, g1);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.active_tab()), 1);

    panel.update(&mut rig.cx, |p, cx| p.move_to_group(1, g0, None, cx));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.group_count()), 1, "the emptied group is gone");
    assert_eq!(panel.read_with(&rig.cx, |p, _| (p.terminal_id(0), p.terminal_id(1))), (first, second));

    panel.update(&mut rig.cx, |p, cx| p.move_to_new_group(1, g0, false, true, cx));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.group_count()), 2);
    panel.update(&mut rig.cx, |p, cx| p.close_tab(1, cx));
    assert_eq!(panel.read_with(&rig.cx, |p, _| (p.group_count(), p.tab_count(), p.active_tab())), (1, 1, 0));
}

#[gpui_kit::test]
fn the_chevron_of_a_group_opens_its_shell_in_that_group_and_a_body_drop_on_its_own_group_does_nothing(
    cx: &mut TestAppContext,
) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let panel = shown_panel(&mut rig);
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.new_tab(None, window, cx)));
    let p = panel.clone();
    rig.until("the second shell", |cx| p.read_with(cx, |p, _| p.terminal_id(1).is_some()));
    let g0 = panel.read_with(&rig.cx, |p, _| p.tab_group(0).unwrap());
    panel.update(&mut rig.cx, |p, cx| p.move_to_new_group(1, g0, true, false, cx));
    let g1 = panel.read_with(&rig.cx, |p, _| p.tab_group(1).unwrap());
    assert_ne!(g0, g1, "the second shell moved to a different group");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.active_tab()), 1, "the active tab is in the new group");

    panel.update(&mut rig.cx, |p, cx| p.open_shell_menu(Default::default(), g0, cx));
    let p = panel.clone();
    rig.until("the shell list", |cx| p.read_with(cx, |p, _| !p.shells().is_empty()));
    settle(&mut rig);
    let row = rig.cx.debug_bounds("term-shell-0").expect("a shell").center();
    rig.cx.simulate_click(row, gpui_kit::Modifiers::none());
    let p = panel.clone();
    rig.until("the third shell", |cx| p.read_with(cx, |p, _| p.tab_count() == 3 && p.terminal_id(2).is_some()));
    assert_eq!(
        panel.read_with(&rig.cx, |p, _| p.tab_group(2)),
        Some(g0),
        "the shell opened in the group of the chevron"
    );

    let order = panel.read_with(&rig.cx, |p, _| (0..3).map(|i| p.terminal_id(i)).collect::<Vec<_>>());
    let in_g0 = panel.read_with(&rig.cx, |p, _| p.group_tabs(g0));
    assert_eq!(in_g0.len(), 2);
    settle(&mut rig);
    let from = rig.cx.debug_bounds("term-tab-0").expect("tab 0").center();
    let bodies = ["term-body-0", "term-body-1", "term-body-2", "term-body-3"];
    let body = rig.cx.debug_bounds(bodies[g0 as usize]).expect("the body").center();
    rig.cx.simulate_mouse_down(from, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
    for step in 1..=8 {
        let f = step as f32 / 8.;
        let at = gpui_kit::point(from.x + (body.x - from.x) * f, from.y + (body.y - from.y) * f);
        rig.cx.simulate_mouse_move(at, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
    }
    rig.cx.simulate_mouse_up(body, gpui_kit::MouseButton::Left, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
    assert_eq!(panel.read_with(&rig.cx, |p, _| (0..3).map(|i| p.terminal_id(i)).collect::<Vec<_>>()), order);
}

#[gpui_kit::test]
fn closing_the_last_group_activates_the_group_before_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let panel = panel(&mut rig);
    for _ in 0..2 {
        rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.new_tab(Some("/bin/sh".into()), window, cx)));
    }
    let p = panel.clone();
    rig.until("three shells", |cx| p.read_with(cx, |p, _| p.terminal_id(2).is_some()));
    let g0 = panel.read_with(&rig.cx, |p, _| p.tab_group(0).unwrap());
    panel.update(&mut rig.cx, |p, cx| {
        p.move_to_new_group(1, g0, true, false, cx);
        let g1 = p.tab_group(2).unwrap();
        p.move_to_new_group(1, g1, true, false, cx);
    });
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.group_count()), 3);
    let middle = panel.read_with(&rig.cx, |p, _| (0..3).find(|i| p.tab_group(*i) == p.tab_group(2)).unwrap());
    let last = panel.read_with(&rig.cx, |p, _| p.active_tab());
    panel.update(&mut rig.cx, |p, cx| p.close_tab(last, cx));
    let now = panel.read_with(&rig.cx, |p, _| p.active_tab());
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.group_count()), 2);
    assert_ne!(
        panel.read_with(&rig.cx, |p, _| p.tab_group(now)),
        Some(g0),
        "the neighbour before, not the first group"
    );
    let _ = middle;
}

fn clipboard(cx: &VisualTestContext) -> Option<String> {
    cx.read_from_clipboard().and_then(|c| c.text())
}

#[gpui_kit::test]
fn soft_wrap_folds_long_lines_and_off_keeps_them_on_one_row(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    let rows = |s: &Standalone| {
        s.view.read_with(&s.cx, |v, _| {
            use alacritty_terminal::index::{Column, Line, Point};
            let grid = v.grid();
            let screen = alacritty_terminal::grid::Dimensions::screen_lines(grid) as i32;
            (-(v.history() as i32)..screen).filter(|&l| grid[Point::new(Line(l), Column(0))].c == 'x').count()
        })
    };
    let long = format!("{}\r\n", "x".repeat(300));
    let cols = s.view.read_with(&s.cx, |v, _| v.size().0 as usize);
    assert!(cols < 300, "the window is narrower than the line: {cols}");
    s.feed(&long);
    assert!(rows(&s) >= 2, "wrapped onto {} rows", rows(&s));
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.clear(cx)));
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.set_soft_wrap(false, cx)));
    s.feed(&long);
    assert_eq!(rows(&s), 1);
    assert!(s.view.read_with(&s.cx, |v, _| v.size().0 as usize) >= 512);
}

#[gpui_kit::test]
fn find_selects_the_match_and_counts_them(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    s.feed("alpha\r\nbeta\r\nAlpha two\r\n");
    let status = |s: &Standalone, q: &str| s.view.read_with(&s.cx, |v, _| v.find_status(q));
    assert_eq!(status(&s, "alpha"), (0, 2), "none selected yet");
    assert_eq!(status(&s, "zzz"), (0, 0));
    assert!(s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.find("alpha", true, cx))));
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.copy(cx)));
    assert_eq!(clipboard(&s.cx).as_deref(), Some("alpha"));
    assert_eq!(status(&s, "alpha"), (1, 2));
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.find("alpha", true, cx)));
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.copy(cx)));
    assert_eq!(clipboard(&s.cx).as_deref(), Some("Alpha"));
    assert_eq!(status(&s, "alpha"), (2, 2));
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.find("alpha", false, cx)));
    assert_eq!(status(&s, "alpha"), (1, 2));
}

#[gpui_kit::test]
fn find_tints_every_visible_match_and_stops_when_the_bar_closes(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    s.feed("alpha\r\nbeta\r\nAlpha two\r\n");
    let tinted = |s: &Standalone| s.view.read_with(&s.cx, |v, _| v.found_cells().iter().filter(|c| **c).count());
    assert_eq!(tinted(&s), 0);
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.find("alpha", true, cx)));
    assert_eq!(tinted(&s), 10, "both matches, not only the selected one");
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.end_find(cx)));
    assert_eq!(tinted(&s), 0);
}

#[gpui_kit::test]
fn narrowing_the_grid_keeps_the_first_line_whole_at_the_top_when_everything_fits(cx: &mut TestAppContext) {
    use alacritty_terminal::index::{Column, Line, Point};
    let mut s = standalone(cx);
    let long: String = ('a'..='z').cycle().take(70).collect();
    s.feed(&format!("{long}\r\nsecond\r\n$ "));
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.resize(40, 24, cx)));
    s.view.read_with(&s.cx, |v, _| {
        let row = |l: i32| (0..40).map(|c| v.grid()[Point::new(Line(l), Column(c))].c).collect::<String>();
        assert_eq!(v.history(), 0, "nothing scrolled away");
        assert_eq!(row(0), &long[..40], "the first row is the head of the first line");
        assert_eq!(row(1).trim_end(), &long[40..]);
    });
}

#[gpui_kit::test]
fn narrowing_keeps_the_text_below_the_cursor_and_a_scrolled_view(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    let long: String = ('a'..='z').cycle().take(70).collect();
    s.feed(&format!("{long}\r\nB\r\nC\r\nD\x1b[2;1H"));
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.resize(40, 24, cx)));
    let text = s.view.read_with(&s.cx, |v, _| v.text());
    assert!(["B", "C", "D"].iter().all(|l| text.contains(l)), "rows below the cursor survive: {text:?}");
    assert_eq!(s.view.read_with(&s.cx, |v, _| v.history()), 0);

    let mut s = standalone(cx);
    s.feed(&(0..100).map(|i| format!("line {i}\r\n")).collect::<String>());
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.scroll_to_end(cx)));
    s.cx.simulate_event(gpui_kit::ScrollEvent {
        position: gpui_kit::point(gpui_kit::px(12.), gpui_kit::px(4.)),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., 5.)),
        modifiers: Default::default(),
        touch_phase: gpui_kit::TouchPhase::Moved,
        source: Default::default(),
    });
    let offset = s.view.read_with(&s.cx, |v, _| v.display_offset());
    assert!(offset > 0);
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.resize(60, 24, cx)));
    assert!(s.view.read_with(&s.cx, |v, _| v.display_offset()) > 0, "the view stays scrolled up");
}

fn narrow(s: &mut Standalone, cols: u16) {
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.resize(cols, 24, cx)));
}

#[gpui_kit::test]
fn narrowing_a_full_screen_keeps_its_bottom_rows(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    let long: String = ('a'..='z').cycle().take(70).collect();
    let rows: String = (1..24).map(|i| format!("\r\nrow {i}")).collect();
    s.feed(&format!("{long}{rows}\x1b[1;1H"));
    narrow(&mut s, 40);
    let text = s.view.read_with(&s.cx, |v, _| v.text());
    assert!(text.contains("row 23") && text.contains("row 22"), "the bottom rows survive: {text:?}");
}

#[gpui_kit::test]
fn narrowing_a_scrolled_up_view_keeps_it_scrolled(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    let wide: String = ('a'..='z').cycle().take(300).collect();
    let lines: String = (0..60).map(|_| format!("{wide}\r\n")).collect();
    s.feed(&lines);
    s.feed("\x1b[5;1H\x1b[J");
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.scroll_to_end(cx)));
    s.cx.simulate_event(gpui_kit::ScrollEvent {
        position: gpui_kit::point(gpui_kit::px(12.), gpui_kit::px(4.)),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., 5.)),
        modifiers: Default::default(),
        touch_phase: gpui_kit::TouchPhase::Moved,
        source: Default::default(),
    });
    assert!(s.view.read_with(&s.cx, |v, _| v.display_offset()) > 0);
    narrow(&mut s, 40);
    assert!(s.view.read_with(&s.cx, |v, _| v.display_offset()) > 0, "the view stays scrolled up");
}

#[gpui_kit::test]
fn the_cursors_follow_their_text_when_narrowing_gives_the_first_row_back(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    let long: String = ('a'..='z').cycle().take(70).collect();
    s.feed(&format!("{long}\r\nB\x1b[3;1H\x1b7"));
    narrow(&mut s, 40);
    let (cursor, saved, history) =
        s.view.read_with(&s.cx, |v, _| (v.grid().cursor.point.line.0, v.grid().saved_cursor.point.line.0, v.history()));
    assert_eq!((history, cursor, saved), (0, 3, 3), "history, cursor row, DECSC row");
}

#[gpui_kit::test]
fn opening_find_on_another_tab_stops_the_tint_of_the_first(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let panel = shown_panel(&mut rig);
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.new_tab(None, window, cx)));
    let p = panel.clone();
    rig.until("the second shell", |cx| p.read_with(cx, |p, _| p.terminal_id(1).is_some()));
    settle(&mut rig);
    let first = panel.read_with(&rig.cx, |p, _| p.active_view().unwrap().clone());
    rig.cx.update(|window, cx| {
        first.update(cx, |v, cx| v.process("alpha beta alpha\r\n", cx));
        panel.update(cx, |p, cx| p.open_find(window, cx));
        first.update(cx, |v, cx| v.find("alpha", true, cx));
    });
    let tinted = |rig: &Rig| first.read_with(&rig.cx, |v, _| v.found_cells().iter().filter(|c| **c).count());
    assert_eq!(tinted(&rig), 10);
    let at = rig.cx.debug_bounds("term-tab-0").expect("the other tab").center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.open_find(window, cx)));
    assert_ne!(panel.read_with(&rig.cx, |p, _| p.active_view().unwrap().entity_id()), first.entity_id());
    assert_eq!(tinted(&rig), 0, "the old tab no longer shows matches");
}

#[gpui_kit::test]
fn scroll_to_end_is_latched_until_the_user_scrolls_up(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    let lines = |from: usize| (from..from + 100).map(|i| format!("line {i}\r\n")).collect::<String>();
    s.feed(&lines(0));
    assert!(s.view.read_with(&s.cx, |v, _| v.following()));
    s.cx.simulate_event(gpui_kit::ScrollEvent {
        position: gpui_kit::point(gpui_kit::px(12.), gpui_kit::px(4.)),
        delta: gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., 5.)),
        modifiers: Default::default(),
        touch_phase: gpui_kit::TouchPhase::Moved,
        source: Default::default(),
    });
    assert!(!s.view.read_with(&s.cx, |v, _| v.following()));
    s.feed(&lines(100));
    assert!(s.view.read_with(&s.cx, |v, _| v.display_offset()) > 0, "output does not drag the view down");
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.scroll_to_end(cx)));
    assert!(s.view.read_with(&s.cx, |v, _| v.following() && v.display_offset() == 0));
    s.feed(&lines(200));
    assert_eq!(s.view.read_with(&s.cx, |v, _| v.display_offset()), 0);
}

#[gpui_kit::test]
fn cmd_f_in_the_terminal_finds_in_real_shell_output_and_escape_closes(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let panel = shown_panel(&mut rig);
    let view = view(&rig, &panel);
    type_line(&mut rig, &view, r"printf '%smarker\n%smarker\n%smarker\n' $((6*7)) $((6*7)) $((6*7))");
    let v = view.clone();
    rig.until("all three lines", |cx| v.read_with(cx, |v, _| v.text().matches("42marker").count() == 3));
    rig.cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    rig.cx.simulate_keystrokes("cmd-f");
    let bar = panel.read_with(&rig.cx, |p, _| p.find_bar().cloned()).expect("the find bar opened");
    rig.cx.simulate_input("42marker");
    rig.cx.run_until_parked();
    assert_eq!(bar.read_with(&rig.cx, |b, _| b.status()), (1, 3));
    assert!(rig.cx.debug_bounds("find-count").is_some());
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(bar.read_with(&rig.cx, |b, _| b.status()), (2, 3));
    rig.cx.simulate_keystrokes("shift-enter");
    assert_eq!(bar.read_with(&rig.cx, |b, _| b.status()), (1, 3));
    view.update(&mut rig.cx, |v, cx| v.copy(cx));
    assert_eq!(clipboard(&rig.cx).as_deref(), Some("42marker"));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(panel.read_with(&rig.cx, |p, _| p.find_bar().is_none()));
    rig.cx.simulate_keystrokes("cmd-f");
    rig.cx.run_until_parked();
    assert!(panel.read_with(&rig.cx, |p, _| p.find_bar().is_some()));
    let close = rig.cx.debug_bounds("find-close").expect("the close button");
    rig.cx.simulate_click(close.center(), gpui_kit::Modifiers::default());
    rig.cx.run_until_parked();
    assert!(panel.read_with(&rig.cx, |p, _| p.find_bar().is_none()));
    assert!(rig.cx.update(|window, cx| view.focus_handle(cx).is_focused(window)), "the terminal has the focus again");
}

#[gpui_kit::test]
fn cmd_t_in_the_terminal_opens_a_tab(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let panel = shown_panel(&mut rig);
    let view = view(&rig, &panel);
    rig.cx.update(|window, cx| window.focus(&view.focus_handle(cx), cx));
    rig.cx.simulate_keystrokes("cmd-t");
    let p = panel.clone();
    rig.until("a second tab", |cx| p.read_with(cx, |p, _| p.tab_count() == 2));
}

/// Settings › Tools › Terminal › Scrollback lines: an open terminal keeps that many lines above its screen.
#[gpui_kit::test]
fn the_scrollback_setting_bounds_the_history(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    let settings = ide_core::workflow_settings::TerminalSettings { scrollback_lines: 100, ..Default::default() };
    let prefs = ide_gpui::term::Prefs::of(&settings);
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.set_prefs(prefs, cx)));
    let lines: String = (0..500).map(|i| format!("line {i}\r\n")).collect();
    s.feed(&lines);
    assert_eq!(s.view.read_with(&s.cx, |v, _| v.history()), 100);
}

#[gpui_kit::test]
fn detached_terminal_keeps_running_shell_scrollback_and_focus(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let panel = shown_panel(&mut rig);
    let view = view(&rig, &panel);
    let original = panel.read_with(&rig.cx, |p, _| p.terminal_id(0));
    // The shell the host starts: PowerShell on Windows, a POSIX shell elsewhere.
    let script = if cfg!(windows) {
        "'before-' + 'transfer'; $answer = Read-Host; 'after-' + $answer"
    } else {
        r#"printf 'before-%s\n' transfer; read answer; printf 'after-%s\n' "$answer""#
    };
    type_line(&mut rig, &view, script);
    wait_text(&mut rig, &view, "before-transfer");
    for round in 0..2 {
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.detach_terminal(window, cx)));
        settle(&mut rig);
        let child = rig.ws.read_with(&rig.cx, |w, _| w.detached_terminal().expect("detached"));
        assert!(
            rig.cx.update(|_, cx| child.update(cx, |_, window, cx| view.focus_handle(cx).is_focused(window)).unwrap())
        );
        if round == 0 {
            type_line(&mut rig, &view, "transfer");
            wait_text(&mut rig, &view, "after-transfer");
            rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.dock_terminal(window, cx)));
        } else {
            rig.cx.update(|_, cx| child.update(cx, |_, window, _| window.remove_window()).unwrap());
        }
        settle(&mut rig);
        // The Windows console paints its screen again after the resize.
        wait_text(&mut rig, &view, "before-transfer");
        assert!(rig.ws.read_with(&rig.cx, |w, _| w.detached_terminal().is_none()));
        assert!(rig.cx.update(|window, cx| view.focus_handle(cx).is_focused(window)));
        panel.read_with(&rig.cx, |p, _| {
            assert_eq!(p.tab_count(), 1);
            assert_eq!(p.terminal_id(0), original);
            assert_eq!(p.active_view(), Some(&view));
        });
    }
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.detach_terminal(window, cx)));
    settle(&mut rig);
    let child = rig.ws.read_with(&rig.cx, |w, _| w.detached_terminal().unwrap());
    rig.cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(!cx.update(|cx| cx.windows().contains(&child)));
}

#[gpui_kit::test]
fn inline_images_follow_the_grid_and_release_on_reflow_and_reset(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    s.feed("aa\x1bPq#1;2;100;0;0@\x1b\\bb\x1b_Ga=T,f=24,s=1,v=1;/wAA\x1b\\ok");
    s.view.read_with(&s.cx, |v, _| {
        assert_eq!(v.picture_positions(), [(0, 2), (1, 2)]);
        assert_eq!(v.grid().cursor.point.line.0, 2);
        assert_eq!(v.grid().cursor.point.column.0, 2);
        assert!(v.text().contains("ok"));
    });
    let (cols, rows) = s.view.read_with(&s.cx, |v, _| v.size());
    s.feed(&"\r\n".repeat(rows as usize - 2));
    s.view.read_with(&s.cx, |v, _| assert_eq!(v.picture_positions(), [(-1, 2), (0, 2)]));
    s.cx.update(|_, cx| {
        s.view.update(cx, |v, cx| {
            v.resize(cols + 1, rows, cx);
            assert!(v.picture_positions().is_empty());
        })
    });
    s.feed("\x1bPq@\x1b\\\x1b[2J\x1bPq!999999~\x1b\\prompt");
    s.view.read_with(&s.cx, |v, _| {
        assert!(v.picture_positions().is_empty());
        assert!(v.text().contains("prompt"));
    });
}

#[cfg(unix)]
#[gpui_kit::test]
fn applying_a_terminal_shell_starts_the_next_tab_without_replacing_the_running_one(cx: &mut TestAppContext) {
    use ide_gpui::settings::{Draft, PageScope};
    if !std::path::Path::new("/bin/bash").is_file() {
        return;
    }
    let mut rig = rig(cx);
    let apply_shell = |rig: &mut Rig, shell: &str| {
        let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
        let draft = rig.cx.update(|_, cx| cx.new(|_| Draft::new(backend)));
        let complete = Rc::new(std::cell::Cell::new(None));
        let flag = complete.clone();
        rig.cx.update(|window, cx| {
            draft.update(cx, |d, cx| d.set("terminal.shellPath", serde_json::json!(shell), PageScope::Global, cx));
            let apply = Draft::apply(&draft, window, cx);
            window.spawn(cx, async move |_| flag.set(Some(apply.await))).detach();
        });
        rig.until("saving the new shell", |_| complete.get().is_some());
        assert_eq!(complete.get(), Some(true));
    };
    apply_shell(&mut rig, "/bin/sh");
    let panel = shown_panel(&mut rig);
    let first = view(&rig, &panel);
    type_line(&mut rig, &first, r#"printf 'first-%s\n' "${0##*/}""#);
    wait_text(&mut rig, &first, "first-sh");
    apply_shell(&mut rig, "/bin/bash");
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.new_tab(None, window, cx)));
    rig.until("second shell", |cx| panel.read_with(cx, |p, _| p.terminal_id(1).is_some()));
    let second = view(&rig, &panel);
    assert_ne!(first, second);
    type_line(&mut rig, &second, r#"printf 'second-%s\n' "${0##*/}""#);
    wait_text(&mut rig, &second, "second-bash");
    type_line(&mut rig, &first, r#"printf 'still-%s\n' "${0##*/}""#);
    wait_text(&mut rig, &first, "still-sh");
}

#[gpui_kit::test]
fn pictures_that_leave_the_grid_leave_the_gpu_atlas(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    let picture = "\x1b_Ga=T,f=24,s=1,v=1;/wAA\x1b\\";
    s.feed(picture);
    let images = |s: &Standalone| s.view.read_with(&s.cx, |v, _| v.picture_images());
    let first = images(&s).remove(0);
    let in_atlas = |s: &mut Standalone, image: &std::sync::Arc<gpui_kit::RenderImage>| {
        s.cx.update(|window, _| window.has_image_atlas_entry(image))
    };
    assert!(in_atlas(&mut s, &first));

    // The ninth picture evicts the first one.
    s.feed(&picture.repeat(8));
    assert!(!in_atlas(&mut s, &first));
    let last = images(&s).pop().unwrap();
    assert!(in_atlas(&mut s, &last));

    // Reflow drops every anchor, and so do a reset and the view's release.
    let (cols, rows) = s.view.read_with(&s.cx, |v, _| v.size());
    s.cx.update(|_, cx| s.view.update(cx, |v, cx| v.resize(cols + 1, rows, cx)));
    s.cx.update(|window, _| window.refresh());
    s.cx.run_until_parked();
    assert!(!in_atlas(&mut s, &last));
    s.feed(picture);
    let again = images(&s).pop().unwrap();
    s.feed("\x1b[2J");
    assert!(!in_atlas(&mut s, &again));
}

#[gpui_kit::test]
fn kitty_queries_are_answered_on_the_pty(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    s.feed("\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\");
    assert_eq!(*s.sent.borrow(), ["\x1b_Gi=31;OK\x1b\\"]);
    assert!(s.view.read_with(&s.cx, |v, _| v.picture_positions().is_empty()));
}

#[gpui_kit::test]
fn the_tab_menu_copies_the_directory_the_shell_is_in(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("sub/a.txt", b"x\n")]);
    let panel = shown_panel(&mut rig);
    let shell = view(&rig, &panel);
    // The report shell integration adds to the prompt.
    let line = if cfg!(windows) {
        r#"cd sub; Write-Host -NoNewline "$([char]27)]7;file://h/$($PWD.Path -replace '\\','/')$([char]7)"; echo "in-$(40+2)""#
    } else {
        r#"cd sub && printf '\033]7;file://h%s\007' "$PWD" && echo in-$((40+2))"#
    };
    type_line(&mut rig, &shell, line);
    wait_text(&mut rig, &shell, "in-42");
    let sub = rig.project().join("sub").canonicalize().unwrap();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        settle(&mut rig);
        let at = rig.cx.debug_bounds("term-tab-0").expect("the tab").center();
        rig.cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
        rig.cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
        rig.cx.run_until_parked();
        let row = rig.cx.debug_bounds("term-tab-menu-8").expect("Copy Working Directory").center();
        rig.cx.simulate_click(row, gpui_kit::Modifiers::none());
        rig.settle(std::time::Duration::from_millis(100));
        let copied = clipboard(&rig.cx).and_then(|c| std::path::PathBuf::from(c).canonicalize().ok());
        if copied.as_ref() == Some(&sub) {
            break;
        }
        assert!(std::time::Instant::now() < end, "copied {copied:?}");
    }
}

#[gpui_kit::test]
fn a_url_wrapped_onto_the_next_rows_is_one_link(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    s.cx.update(|_, cx| {
        s.view.update(cx, |v, _| {
            v.on_link(Rc::new(move |link, _| {
                if let ide_gpui::links::Link::Url { url, .. } = link {
                    sink.borrow_mut().push(url);
                }
            }))
        })
    });
    let (cols, rows) = s.view.read_with(&s.cx, |v, _| v.size());
    let url = format!("https://example.com/{}/end", "x".repeat(cols.into()));
    s.feed(&format!("{url}\r\nhttps://a.b/\r\n"));
    let row = s.cx.update(|window, _| window.viewport_size().height) / f32::from(rows);
    for n in 0..3 {
        let at = gpui_kit::point(gpui_kit::px(12.), row * (n as f32 + 0.5));
        s.cx.simulate_click(at, gpui_kit::Modifiers::none());
    }
    assert_eq!(*opened.borrow(), [url.as_str(), &url, "https://a.b/"]);
}

#[cfg(not(target_os = "macos"))]
#[gpui_kit::test]
fn ctrl_shift_c_copies_and_asks_a_program_with_its_own_selection(cx: &mut TestAppContext) {
    let mut s = standalone(cx);
    s.feed("hello world\r\n");
    s.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("old".into())));
    s.cx.simulate_keystrokes("ctrl-shift-c");
    assert!(s.sent.borrow().is_empty(), "nothing is selected: the shell is not interrupted");
    let at = gpui_kit::point(gpui_kit::px(12.), gpui_kit::px(4.));
    for click_count in [1, 2] {
        s.cx.simulate_event(gpui_kit::MouseDownEvent {
            position: at,
            button: gpui_kit::MouseButton::Left,
            modifiers: Default::default(),
            click_count,
            first_mouse: false,
        });
    }
    s.cx.simulate_keystrokes("ctrl-shift-c");
    let copied = s.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("hello"));
    s.cx.simulate_keystrokes("ctrl-shift-v");
    assert_eq!(*s.sent.borrow(), ["hello"]);
    s.sent.borrow_mut().clear();
    s.feed("\x1b[2J\x1b[?1000h\x1b[?1006h");
    s.cx.simulate_keystrokes("ctrl-shift-c");
    assert_eq!(s.sent.borrow().last().map(String::as_str), Some("\x03"));
}
