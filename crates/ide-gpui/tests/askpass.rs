//! The askpass dialog: a credential prompt sent to the app's askpass server the way the helper program does for
//! `ssh` and `git` is shown in the active window, and what is answered there goes back to the asking process.

mod common;

use gpui_kit::{Modifiers, VisualTestContext, point, px};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::thread::JoinHandle;

/// Asks `prompt` as the askpass helper does; the thread ends with the answer the app sent back.
fn ask(env: &[(String, String)], prompt: &str) -> JoinHandle<Option<String>> {
    let var = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()).expect(name);
    let port: u16 = var(ide_ssh::askpass::PORT_ENV).parse().unwrap();
    let token = var(ide_ssh::askpass::TOKEN_ENV);
    let prompt = prompt.to_owned();
    std::thread::spawn(move || {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        writeln!(stream, "{}", json!({ "token": token, "prompt": prompt })).unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["answer"].as_str().map(str::to_owned)
    })
}

fn shown(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.debug_bounds(selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    assert!(shown(cx, selector), "{selector} is on screen");
    let at = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_click(at, Modifiers::default());
    cx.simulate_mouse_move(point(px(5.), px(5.)), None, Modifiers::default());
    cx.run_until_parked();
}

fn prompt_text(rig: &common::Rig) -> Option<String> {
    let askpass = rig.ws.read_with(&rig.cx, |w, _| w.askpass().clone());
    askpass.read_with(&rig.cx, |a, _| a.current().map(|p| p.prompt.clone()))
}

#[gpui_kit::test]
fn credential_prompts_are_answered_in_the_window(cx: &mut gpui_kit::TestAppContext) {
    let mut rig = common::rig(cx);
    rig.cx.update(|window, _| window.activate_window());
    let env = rig.ws.read_with(&rig.cx, |w, _| w.backend().askpass_env());
    assert!(env.iter().any(|(k, _)| k == "GIT_ASKPASS"), "{env:?}");

    // An ssh password: typed in the focused field, sent with OK.
    let asked = ask(&env, "git@example.com's password: ");
    rig.until("the password prompt", |cx| shown(cx, "askpass"));
    assert_eq!(prompt_text(&rig).as_deref(), Some("git@example.com's password:"));
    assert!(shown(&mut rig.cx, "askpass-input") && !shown(&mut rig.cx, "askpass-remember"));
    rig.cx.simulate_input("s3cret");
    let typed = rig.ws.read_with(&rig.cx, |w, cx| w.askpass().read(cx).input().read(cx).value().to_string());
    let focus = rig.cx.update(|window, _| format!("{:?}", window.context_stack()));
    assert_eq!(typed, "s3cret", "what is typed goes to the field; the focus is in {focus}");
    click(&mut rig.cx, "askpass-ok");
    assert_eq!(asked.join().unwrap().as_deref(), Some("s3cret"));
    assert!(!shown(&mut rig.cx, "askpass"), "the dialog closed");

    // A host key question is answered with Yes or No; two prompts wait in order.
    let first = ask(&env, "Are you sure you want to continue connecting (yes/no/[fingerprint])? ");
    rig.until("the host key question", |cx| shown(cx, "askpass-yes"));
    let second = ask(&env, "Password for 'https://me@example.com': ");
    let askpass = rig.ws.read_with(&rig.cx, |w, _| w.askpass().clone());
    rig.until("the second prompt queued", |cx| askpass.read_with(cx, |a, _| a.queue().len() == 2));
    click(&mut rig.cx, "askpass-no");
    assert_eq!(first.join().unwrap().as_deref(), Some("no"));

    // A git HTTPS password offers Remember; Cancel answers nothing.
    rig.until("the HTTPS prompt", |cx| shown(cx, "askpass-remember"));
    assert!(prompt_text(&rig).unwrap().starts_with("Password for 'https://"));
    click(&mut rig.cx, "askpass-cancel");
    assert_eq!(second.join().unwrap(), None);
    assert!(!shown(&mut rig.cx, "askpass"));
}

/// The dialog is shown in the active window only: `git` or `ssh` may ask while the user is in another application.
#[gpui_kit::test]
fn a_prompt_that_came_while_the_window_was_inactive_has_the_focus_once_it_is_active(cx: &mut gpui_kit::TestAppContext) {
    let mut rig = common::rig(cx);
    assert!(!rig.cx.update(|window, _| window.is_window_active()));
    let env = rig.ws.read_with(&rig.cx, |w, _| w.backend().askpass_env());
    let asked = ask(&env, "git@example.com's password: ");
    let askpass = rig.ws.read_with(&rig.cx, |w, _| w.askpass().clone());
    rig.until("the prompt queued", |cx| askpass.read_with(cx, |a, _| a.queue().len() == 1));
    assert!(!shown(&mut rig.cx, "askpass"), "nothing is asked in an inactive window");

    rig.cx.update(|window, _| window.activate_window());
    rig.until("the password prompt", |cx| shown(cx, "askpass"));
    rig.cx.simulate_input("s3cret");
    click(&mut rig.cx, "askpass-ok");
    assert_eq!(asked.join().unwrap().as_deref(), Some("s3cret"));
}
