//! The status bar widgets, their popups and the background tasks.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_core::{IdeEvent, TaskId};
use ide_gpui::backend::BackendEvent;
use ide_gpui::editor::DocView;
use std::time::Duration;

fn open(cx: &mut TestAppContext) -> (Rig, Entity<DocView>) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\n")]);
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    (rig, view)
}

fn click(rig: &mut Rig, selector: &'static str) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
    rig.cx.simulate_click(at.center(), Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_indent_popup_changes_the_indent_of_the_file(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    click(&mut rig, "status-indent");
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    assert_eq!(bar.read_with(&rig.cx, |b, _| b.open_item()), Some(ide_gpui::statusbar::Item::Indent));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    click(&mut rig, "indent-s-8");
    assert_eq!(view.read_with(&rig.cx, |v, _| (v.indent.tab_size, v.indent.insert_spaces)), (8, true));
    click(&mut rig, "status-indent");
    click(&mut rig, "indent-t-8");
    assert!(!view.read_with(&rig.cx, |v, _| v.indent.insert_spaces));
}

#[gpui_kit::test]
fn the_measured_widths_follow_the_interface_font(cx: &mut TestAppContext) {
    use ide_gpui::theme::{Setting, set_setting};
    let (mut rig, _) = open(cx);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    let width = |rig: &mut Rig| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.update(|window, cx| bar.read(cx).branch_width(window, cx))
    };
    let before = width(&mut rig);
    assert_eq!(width(&mut rig), before, "a frame that changes nothing");
    let setting = rig.cx.update(|_, cx| cx.global::<Setting>().clone());
    let (family, size) = setting.ui_font.clone();
    let larger = Setting { ui_font: (family, size * 2.), ..setting.clone() };
    rig.cx.update(|_, cx| set_setting(larger, false, cx));
    assert!(width(&mut rig) > before, "a larger font takes more room at once");
    rig.cx.update(|_, cx| set_setting(setting, false, cx));
    assert_eq!(width(&mut rig), before);
}

#[gpui_kit::test]
fn an_interpreter_hidden_in_the_settings_is_hidden_from_the_bar(cx: &mut TestAppContext) {
    let (mut rig, _) = open(cx);
    let python = rig.ws.read_with(&rig.cx, |w, cx| w.status_bar().read(cx).interpreters().clone());
    assert!(python.read_with(&rig.cx, |p, _| p.hidden().is_empty()));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let (key, value) = ("languages.python.hiddenInterpreters", r#"["/opt/old/bin/python"]"#);
    let scope = ide_workspace::SettingsScope::Global;
    ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, key.into(), value.into()).unwrap();
    rig.until("the setting", |cx| python.read_with(cx, |p, _| p.hidden() == ["/opt/old/bin/python"]));
}

#[gpui_kit::test]
fn the_line_separator_popup_converts_the_file(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    click(&mut rig, "status-line-ending");
    click(&mut rig, "eol-crlf");
    let v = view.clone();
    rig.until("the new line separator", |cx| v.read_with(cx, |v, _| v.line_ending == "crLf"));
}

#[gpui_kit::test]
fn a_background_task_shows_its_progress_and_leaves_when_done(cx: &mut TestAppContext) {
    let (mut rig, _) = open(cx);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let id = TaskId::next();
    let send = |rig: &mut Rig, fraction: Option<f32>, done: bool| {
        let event = IdeEvent::Task { id, title: "Test job".into(), message: None, fraction, done, cancellable: false };
        rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
        rig.cx.run_until_parked();
    };
    send(&mut rig, Some(0.5), false);
    assert!(bar.read_with(&rig.cx, |b, _| b.tasks().is_empty()), "a task is shown after 500 ms only");
    rig.cx.executor().advance_clock(Duration::from_millis(600));
    rig.cx.run_until_parked();
    assert!(bar.read_with(&rig.cx, |b, _| b.tasks().contains(&("Test job".to_string(), false))));
    click(&mut rig, "status-tasks");
    assert_eq!(bar.read_with(&rig.cx, |b, _| b.open_item()), Some(ide_gpui::statusbar::Item::Tasks));
    send(&mut rig, Some(1.0), true);
    rig.cx.executor().advance_clock(Duration::from_secs(1));
    rig.cx.run_until_parked();
    assert!(!bar.read_with(&rig.cx, |b, _| b.tasks().iter().any(|t| t.0 == "Test job")));
}

#[gpui_kit::test]
fn the_task_popup_cancels_a_cancellable_task(cx: &mut TestAppContext) {
    let (mut rig, _) = open(cx);
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let id = TaskId::next();
    let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = cancelled.clone();
    let _handle = ide_core::task::on_cancel(id, move || flag.store(true, std::sync::atomic::Ordering::SeqCst));
    let event = IdeEvent::Task {
        id,
        title: "Gradle sync".into(),
        message: None,
        fraction: Some(0.3),
        done: false,
        cancellable: true,
    };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    rig.cx.executor().advance_clock(Duration::from_millis(600));
    rig.cx.run_until_parked();
    click(&mut rig, "status-tasks");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let selector: &'static str = Box::leak(format!("task-cancel-{id:?}").into_boxed_str());
    click(&mut rig, selector);
    assert!(cancelled.load(std::sync::atomic::Ordering::SeqCst));
}

#[gpui_kit::test]
fn a_tab_with_errors_is_marked(cx: &mut TestAppContext) {
    use ide_core::{Diagnostic, Pos, Range, Severity};
    let (mut rig, _) = open(cx);
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    assert_eq!(editors.read_with(&rig.cx, |a, cx| a.tab_marks(cx)), vec![(None, false)]);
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
    let path = rig.project().join("a.txt");
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event = IdeEvent::Diagnostics { path: path.into(), source: "test".into(), items: vec![item] };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    rig.cx.run_until_parked();
    assert_eq!(editors.read_with(&rig.cx, |a, cx| a.tab_marks(cx)), vec![(None, true)]);
}

#[gpui_kit::test]
fn notifications_are_balloons_that_fade_and_a_log_behind_the_bell(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|_, cx| {
        overlay.update(cx, |o, cx| {
            o.notify(ide_gpui::prompt::Level::Info, "saved", cx);
            o.notify(ide_gpui::prompt::Level::Error, "broken", cx);
        })
    });
    rig.cx.run_until_parked();
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.balloons().len()), 2);
    let bell = rig.cx.debug_bounds("notifications-bell").unwrap();
    let status = rig.cx.debug_bounds("status-bar").unwrap();
    assert!(bell.bottom() < status.top());
    assert!(bell.center().x > status.center().x);
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.unread()), 2);
    rig.cx.executor().advance_clock(std::time::Duration::from_millis(11_000));
    rig.cx.run_until_parked();
    let left: Vec<_> = overlay.read_with(&rig.cx, |o, _| o.balloons().iter().map(|e| e.text.clone()).collect());
    assert_eq!(left, ["broken"], "an info balloon fades after ten seconds, an error stays");
    let bell = rig.cx.debug_bounds("notifications-bell").unwrap().center();
    rig.cx.simulate_click(bell, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(overlay.read_with(&rig.cx, |o, _| o.log_open() && o.unread() == 0 && o.log().len() == 2));
}

#[gpui_kit::test]
fn the_language_server_state_is_an_icon_with_a_popup(cx: &mut TestAppContext) {
    let (mut rig, _) = open(cx);
    assert!(rig.cx.debug_bounds("lsp-status").is_none(), "no status text any more");
    click(&mut rig, "status-servers");
    assert!(rig.cx.debug_bounds("server-0").is_some(), "a line per server");
    click(&mut rig, "servers-problems");
    assert!(rig.cx.debug_bounds("server-0").is_none(), "the popup closes");
}

#[gpui_kit::test]
fn a_task_that_ends_within_the_delay_is_never_shown(cx: &mut TestAppContext) {
    let (mut rig, _) = open(cx);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let id = TaskId::next();
    for done in [false, true] {
        let event =
            IdeEvent::Task { id, title: "Quick".into(), message: None, fraction: None, done, cancellable: false };
        rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
        rig.cx.run_until_parked();
    }
    rig.cx.executor().advance_clock(Duration::from_secs(1));
    rig.cx.run_until_parked();
    // The host's own tasks (indexing) arrive at any time; only ours must stay hidden.
    let shown = bar.read_with(&rig.cx, |b, _| b.tasks());
    assert!(!shown.iter().any(|(title, _)| title == "Quick"), "{shown:?}");
}

#[gpui_kit::test]
fn the_encoding_popup_searches_and_toggles_the_bom(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    click(&mut rig, "status-encoding");
    assert!(rig.cx.debug_bounds("enc-utf-16le").is_some());
    rig.cx.simulate_input("koi8");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("enc-utf-16le").is_none());
    assert!(rig.cx.debug_bounds("enc-koi8-r").is_some());
    click(&mut rig, "enc-bom");
    rig.until("the BOM", |cx| view.read_with(cx, |v, _| v.has_bom));
}

#[gpui_kit::test]
fn the_log_clears_per_entry_and_all_shows_the_time_and_the_balloon_clock_waits_for_the_window(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let ran = std::rc::Rc::new(std::cell::Cell::new(0));
    let again = ran.clone();
    rig.cx.update(|_, cx| {
        overlay.update(cx, |o, cx| {
            o.set_window_active(false);
            o.notify_with(
                ide_gpui::prompt::Level::Info,
                "one",
                vec![("Undo", std::rc::Rc::new(move |_, _| again.set(again.get() + 1)))],
                cx,
            );
            o.notify(ide_gpui::prompt::Level::Info, "two", cx);
        })
    });
    rig.cx.executor().advance_clock(std::time::Duration::from_millis(11_000));
    rig.cx.run_until_parked();
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.balloons().len()), 2, "no fading while the window is inactive");
    rig.cx.update(|_, cx| overlay.update(cx, |o, _| o.set_window_active(true)));
    rig.cx.executor().advance_clock(std::time::Duration::from_millis(11_000));
    rig.cx.run_until_parked();
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.balloons().len()), 0);

    rig.cx.update(|_, cx| overlay.update(cx, |o, cx| o.toggle_log(cx)));
    rig.cx.run_until_parked();
    let time = overlay.read_with(&rig.cx, |o, _| o.log()[0].time.clone());
    assert_eq!(time.len(), 5, "HH:MM");
    let (first, second) = overlay.read_with(&rig.cx, |o, _| (o.log()[0].id, o.log()[1].id));
    let close =
        rig.cx.debug_bounds(Box::leak(format!("log-close-{first}").into_boxed_str())).expect("a close per entry");
    rig.cx.simulate_click(close.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.log().iter().map(|e| e.id).collect::<Vec<_>>()), [second]);
    let clear = rig.cx.debug_bounds("log-clear").expect("Clear All");
    rig.cx.simulate_click(clear.center(), Modifiers::default());
    rig.cx.run_until_parked();
    assert!(overlay.read_with(&rig.cx, |o, _| o.log().is_empty()));
    let _ = ran;
}

#[gpui_kit::test]
fn the_notification_log_closes_on_escape_and_on_a_click_elsewhere(cx: &mut TestAppContext) {
    let (mut rig, _) = open(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|_, cx| overlay.update(cx, |o, cx| o.notify(ide_gpui::prompt::Level::Info, "saved", cx)));
    rig.cx.run_until_parked();
    let is_open = |rig: &Rig| overlay.read_with(&rig.cx, |o, _| o.log_open());
    click(&mut rig, "notifications-bell");
    assert!(is_open(&rig));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(!is_open(&rig), "Escape closes the log");
    click(&mut rig, "notifications-bell");
    assert!(is_open(&rig));
    click(&mut rig, "notifications-bell");
    assert!(!is_open(&rig), "the bell closes it again");
    click(&mut rig, "notifications-bell");
    let editor = rig.cx.debug_bounds("status-indent").unwrap().center();
    rig.cx.simulate_click(editor, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(!is_open(&rig), "a click elsewhere closes the log");
}

#[gpui_kit::test]
fn the_x_of_a_long_balloon_closes_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let long =
        "jdtls: Security Warning! The gradle wrapper could be malicious and runs code from the network ".repeat(3);
    rig.cx.update(|_, cx| overlay.update(cx, |o, cx| o.notify(ide_gpui::prompt::Level::Error, long, cx)));
    rig.cx.run_until_parked();
    let id = overlay.read_with(&rig.cx, |o, _| o.balloons()[0].id);
    let x = rig.cx.debug_bounds(Box::leak(format!("balloon-close-{id}").into_boxed_str())).expect("the x").center();
    rig.cx.simulate_click(x, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(overlay.read_with(&rig.cx, |o, _| o.balloons().is_empty()));
}

#[gpui_kit::test]
fn an_offer_that_was_taken_loses_its_button_in_the_log(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let ran = std::rc::Rc::new(std::cell::Cell::new(0));
    let r = ran.clone();
    let run = std::rc::Rc::new(move |_: &mut gpui_kit::Window, _: &mut gpui_kit::App| r.set(r.get() + 1));
    rig.cx.update(|_, cx| {
        overlay.update(cx, |o, cx| {
            o.offer(ide_gpui::prompt::Level::Info, "gopls is not installed", vec![("Install", run)], cx)
        })
    });
    let id = overlay.read_with(&rig.cx, |o, _| o.log()[0].id);
    let take = overlay.update(&mut rig.cx, |o, _| o.take_action(id, 0)).expect("the action");
    rig.cx.update(|window, cx| take(window, cx));
    assert_eq!(ran.get(), 1);
    assert!(overlay.read_with(&rig.cx, |o, _| o.log()[0].actions.is_empty()));
    assert!(overlay.update(&mut rig.cx, |o, _| o.take_action(id, 0)).is_none());
}

#[gpui_kit::test]
fn the_memory_indicator_is_shown_from_the_status_bar_menu_and_a_click_frees_memory(cx: &mut TestAppContext) {
    let (mut rig, _) = open(cx);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    assert!(!bar.read_with(&rig.cx, |b, _| b.memory_shown()), "hidden by default");
    assert!(rig.cx.debug_bounds("status-memory").is_none());
    let menu = |rig: &mut Rig| {
        let at = rig.cx.debug_bounds("status-bar").expect("the status bar");
        rig.cx.simulate_mouse_down(at.center(), gpui_kit::MouseButton::Right, Modifiers::default());
        rig.cx.simulate_mouse_up(at.center(), gpui_kit::MouseButton::Right, Modifiers::default());
        rig.cx.run_until_parked();
        click(rig, "status-menu-0");
    };
    menu(&mut rig);
    let shown = bar.clone();
    rig.until("a memory reading", |cx| shown.read_with(cx, |b, _| b.memory().is_some()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let first = bar.read_with(&rig.cx, |b, _| b.memory()).unwrap();
    assert!(first.app > 1 << 20, "{first:?}");
    assert!(first.label().starts_with("KaryoForge "));
    rig.until("the stored widget", |cx| {
        cx.read(|cx| {
            ide_gpui::backend::Backend::appearance(cx)
                .is_some_and(|a| a.status_bar_widgets.get(ide_gpui::memory::WIDGET) == Some(&true))
        })
    });
    // A click releases free memory and reads again.
    click(&mut rig, "status-memory");
    let read = bar.clone();
    rig.until("the reading after the click", |cx| read.read_with(cx, |b, _| b.collected() == 1));
    assert!(bar.read_with(&rig.cx, |b, _| b.memory()).is_some());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let notice = overlay.read_with(&rig.cx, |o, _| o.notice().map(|(_, t)| t.clone()));
    assert!(notice.as_deref().is_some_and(|t| t.starts_with("Released ")), "{notice:?}");
    // Hiding it in the status bar menu removes it.
    menu(&mut rig);
    // A report of the setting stored before can still come in and show it until the new value is stored.
    rig.until("the widget to go", |cx| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("status-memory").is_none()
            && cx.read(|cx| {
                ide_gpui::backend::Backend::appearance(cx)
                    .is_some_and(|a| a.status_bar_widgets.get(ide_gpui::memory::WIDGET) != Some(&true))
            })
    });
    assert!(!bar.read_with(&rig.cx, |b, _| b.memory_shown()));
}

#[gpui_kit::test]
fn scrolling_keeps_the_chrome_in_place_and_its_buttons_live(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, ScrollEvent, point, px};

    let text = "one two three\n".repeat(300);
    let mut rig = rig_with(cx, &[("long.txt", text.as_bytes())]);
    let file = rig.project().join("long.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    let doc = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = doc.read_with(&rig.cx, |v, _| v.state.clone());
    let position = state.read_with(&rig.cx, |s, _| s.input_bounds().center());
    let selectors = ["project-widget", "title-gear", "stripe-more", "status-bar", "status-indent"];
    let bounds = |rig: &mut Rig| selectors.map(|id| rig.cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}")));
    let original = bounds(&mut rig);

    for _ in 0..5 {
        rig.cx.simulate_event(ScrollEvent {
            position,
            delta: ScrollDelta::Lines(point(0., -3.)),
            ..Default::default()
        });
        rig.cx.run_until_parked();
        assert_eq!(bounds(&mut rig), original);
    }
    assert!(state.read_with(&rig.cx, |s, _| s.scroll_offset().y) < px(0.));
    click(&mut rig, "status-indent");
    let bar = ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    assert_eq!(bar.read_with(&rig.cx, |b, _| b.open_item()), Some(ide_gpui::statusbar::Item::Indent));
    click(&mut rig, "indent-s-8");
    assert_eq!(doc.read_with(&rig.cx, |v, _| v.indent.tab_size), 8);
    click(&mut rig, "project-widget");
    assert!(ws.read_with(&rig.cx, |w, cx| w.project_widget().read(cx).is_open()));
}
