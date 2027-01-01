//! Inlay hints drawn inside the text, served by the fake language server.

mod common;

use common::{Rig, rig_fake};
use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext};
use ide_core::event::{LspRefreshKind, ServerStatus};
use ide_core::{IdeEvent, ServerId};
use ide_gpui::backend::BackendEvent;
use std::time::Duration;

fn open(rig: &mut Rig, name: &str) -> Entity<EditorState> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    view.read_with(&rig.cx, |v, _| v.state.clone())
}

fn hints(rig: &Rig, state: &Entity<EditorState>) -> Vec<usize> {
    state.read_with(&rig.cx, |s, _| s.inlay_hints().iter().map(|h| h.offset).collect())
}

#[gpui_kit::test]
fn hints_sit_in_the_text_and_follow_edits(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let x = 1;\nlet y = \t2;\n")]);
    let state = open(&mut rig, "a.fk");
    let s = state.clone();
    rig.until_clocked("the hints", move |cx| s.read_with(cx, |s, _| s.inlay_hints().len() == 2));
    assert_eq!(hints(&rig, &state), vec![5, 16]);

    // The caret after the hint is to the right of the caret before it; text moved by a hint is not in the buffer.
    let x = |rig: &mut Rig, at: usize| {
        rig.cx.run_until_parked();
        state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(at..at)).unwrap().origin.x)
    };
    let (before, after) = (x(&mut rig, 4), x(&mut rig, 5));
    let plain = x(&mut rig, 6) - after;
    let step = after - before;
    assert!(step > plain * 2.0, "the hint widens the step over it: {step:?} vs {plain:?}");
    assert_eq!(state.read_with(&rig.cx, |s, _| s.text().to_string()), "let x = 1;\nlet y = \t2;\n");

    // A click on the hint resolves to the offset it sits at.
    let y = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(5..5)).unwrap().center().y);
    let inside = gpui_kit::point(before + step / 2.0 + gpui_kit::px(1.), y);
    let hit = state.read_with(&rig.cx, |s, _| s.hit_test(inside));
    assert!(matches!(hit.unwrap().area, gpui_kit::component::input::InputHitArea::Text { offset: 5, .. }));

    // Selecting across the hint is a buffer range; its box includes the hint's width.
    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(4..6, cx));
    rig.cx.run_until_parked();
    let (a, b) = (x(&mut rig, 4), x(&mut rig, 6));
    assert!(b - a > step, "the selection covers the hint: {:?}", b - a);

    // A tab after the hint still ends on a tab stop of the row (tab size 4 spaces).
    let (start, tab, next) = (x(&mut rig, 11), x(&mut rig, 19), x(&mut rig, 20));
    assert!(next > tab);
    let columns = f32::from(next - start) / (4.0 * f32::from(plain));
    assert!((columns - columns.round()).abs() < 0.05, "tab ends on a stop: {columns}");

    // An edit in front moves the hint at once, without waiting for the server.
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(gpui_kit::component::input::Position::new(0, 0), window, cx);
        s.focus(window, cx);
    });
    rig.cx.simulate_keystrokes("z z");
    assert_eq!(hints(&rig, &state), vec![7, 18]);
    rig.cx.simulate_keystrokes(common::UNDO);
    assert_eq!(hints(&rig, &state), vec![5, 16]);
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn hints_are_asked_again_when_the_server_becomes_ready(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let x = 1;\nlet y = 2;\n")]);
    let state = open(&mut rig, "a.fk");
    let s = state.clone();
    rig.until_clocked("the hints", move |cx| s.read_with(cx, |s, _| s.inlay_hints().len() == 2));
    // The answer the server gave while it started was empty.
    state.update(&mut rig.cx, |s, cx| s.set_inlay_hints(vec![], cx));
    rig.cx.executor().advance_clock(Duration::from_secs(5));
    rig.cx.run_until_parked();
    assert!(hints(&rig, &state).is_empty());

    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    for status in [ServerStatus::Busy, ServerStatus::Ready] {
        let event =
            IdeEvent::LanguageServer { server: ServerId(1), name: "fake".into(), label: None, status, message: None };
        rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    }
    let s = state.clone();
    rig.until_clocked("the hints again", move |cx| s.read_with(cx, |s, _| s.inlay_hints().len() == 2));
}

#[gpui_kit::test]
fn a_hint_refresh_of_the_documents_server_asks_again(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let x = 1;\nlet y = 2;\n")]);
    let state = open(&mut rig, "a.fk");
    let s = state.clone();
    rig.until_clocked("the hints", move |cx| s.read_with(cx, |s, _| s.inlay_hints().len() == 2));
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let (backend, doc) =
        rig.ws.read_with(&rig.cx, |w, cx| (w.backend().clone(), w.active_editor(cx).unwrap().read(cx).doc));
    let ours = ide_host::ops::lsp::lsp_document_servers(&backend.host, &backend.window, doc).unwrap()[0];
    let refresh = |rig: &mut Rig, server: ServerId| {
        let event = IdeEvent::LspRefresh { server, kind: LspRefreshKind::InlayHints };
        rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    };

    state.update(&mut rig.cx, |s, cx| s.set_inlay_hints(vec![], cx));
    refresh(&mut rig, ServerId(ours.0 + 1000));
    rig.cx.executor().advance_clock(Duration::from_secs(2));
    rig.cx.run_until_parked();
    assert!(hints(&rig, &state).is_empty(), "another server's refresh leaves the view alone");

    refresh(&mut rig, ours);
    let s = state.clone();
    rig.until_clocked("the hints again", move |cx| s.read_with(cx, |s, _| s.inlay_hints().len() == 2));
}

#[gpui_kit::test]
fn a_line_with_hints_wraps_by_the_width_it_is_drawn(cx: &mut TestAppContext) {
    let line = format!("{}\n", "ab ".repeat(26));
    let (mut rig, _) = rig_fake(cx, &[("a.fk", line.as_bytes())]);
    let state = open(&mut rig, "a.fk");
    state.update_in(&mut rig.cx, |s, window, cx| s.set_soft_wrap(true, window, cx));
    let end = line.len() - 1;
    let rows = |rig: &mut Rig| {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        state.read_with(&rig.cx, |s, _| {
            let first = s.range_to_bounds(&(0..0)).unwrap().origin.y;
            let last = s.range_to_bounds(&(end..end)).unwrap().origin.y;
            (last - first) / s.range_to_bounds(&(0..0)).unwrap().size.height
        })
    };
    assert!(rows(&mut rig) < 0.5, "the plain line fits one row");
    let hints: Vec<_> = (0..13)
        .map(|i| gpui_kit::component::input::InlayHint { offset: 6 * i, label: "parameter:".into(), color: None })
        .collect();
    state.update(&mut rig.cx, |s, cx| s.set_inlay_hints(hints.clone(), cx));
    assert!(rows(&mut rig) > 0.5, "the hints push the end of the line to a second row");

    state.update_in(&mut rig.cx, |s, window, cx| s.set_soft_wrap(false, window, cx));
    assert!(rows(&mut rig) < 0.5);
    state.update(&mut rig.cx, |s, cx| s.set_inlay_hints(Vec::new(), cx));
    assert!(rows(&mut rig) < 0.5);
    state.update_in(&mut rig.cx, |s, window, cx| s.set_soft_wrap(true, window, cx));
    assert!(rows(&mut rig) < 0.5, "old labels must not break the line after wrapping resumes");

    state.update_in(&mut rig.cx, |s, window, cx| s.set_soft_wrap(false, window, cx));
    state.update(&mut rig.cx, |s, cx| s.set_inlay_hints(hints, cx));
    assert!(rows(&mut rig) < 0.5);
    state.update_in(&mut rig.cx, |s, window, cx| s.set_soft_wrap(true, window, cx));
    assert!(rows(&mut rig) > 0.5, "labels added while wrapping was off must be measured");
}

#[gpui_kit::test]
fn hints_inside_a_replaced_range_are_dropped_and_the_rest_move(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.txt", b"one two\nthree four\nfive\n")]);
    let state = open(&mut rig, "a.txt");
    let hint = |offset| gpui_kit::component::input::InlayHint { offset, label: "x:".into(), color: None };
    state.update(&mut rig.cx, |s, cx| s.set_inlay_hints(vec![hint(0), hint(4), hint(8), hint(14), hint(19)], cx));
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(4..16, cx);
        s.replace("Z", window, cx);
    });
    assert_eq!(hints(&rig, &state), vec![0, 4, 8]);
}
