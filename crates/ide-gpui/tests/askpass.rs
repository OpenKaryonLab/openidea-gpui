//! The askpass dialog: a credential prompt sent to the app's askpass server the way the helper program does for
//! `ssh` and `git` is shown in the active window, and what is answered there goes back to the asking process.

mod common;

use gpui_kit::{Modifiers, VisualTestContext, point, px};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::thread::JoinHandle;

/// Asks `prompt` as the askpass helper does; the thread ends with the answer the app sent back.
fn ask(env: &[(String, String)], source: &str, prompt: &str) -> JoinHandle<Option<String>> {
    ask_for(env, source, prompt, None)
}

/// [`ask`] for the git command `command`, whose answers can be saved.
fn ask_for(env: &[(String, String)], source: &str, prompt: &str, command: Option<u64>) -> JoinHandle<Option<String>> {
    let var = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()).expect(name);
    let port: u16 = var(ide_ssh::askpass::PORT_ENV).parse().unwrap();
    let token = var(ide_ssh::askpass::TOKEN_ENV);
    let (source, prompt) = (source.to_owned(), prompt.to_owned());
    std::thread::spawn(move || {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let asked = json!({ "token": token, "source": source, "prompt": prompt, "command_id": command });
        writeln!(stream, "{asked}").unwrap();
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
    ide_ssh::secrets::testing::use_memory_store();
    let mut rig = common::rig(cx);
    rig.cx.update(|window, _| window.activate_window());
    let env = rig.ws.read_with(&rig.cx, |w, _| w.backend().askpass_env());
    assert!(env.iter().any(|(k, _)| k == "GIT_ASKPASS"), "{env:?}");

    // An ssh password: typed in the focused field, sent with OK.
    let asked = ask(&env, "ssh", "git@example.com's password: ");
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
    let first = ask(&env, "ssh", "Are you sure you want to continue connecting (yes/no/[fingerprint])? ");
    rig.until("the host key question", |cx| shown(cx, "askpass-yes"));
    let second = ask_for(&env, "git", "Password for 'https://me@example.com': ", Some(7));
    let askpass = rig.ws.read_with(&rig.cx, |w, _| w.askpass().clone());
    rig.until("the second prompt queued", |cx| askpass.read_with(cx, |a, _| a.queue().len() == 2));
    click(&mut rig.cx, "askpass-no");
    assert_eq!(first.join().unwrap().as_deref(), Some("no"));

    // A git HTTPS password offers Remember; Cancel answers nothing.
    rig.until("the HTTPS prompt", |cx| shown(cx, "askpass-remember"));
    assert!(prompt_text(&rig).unwrap().starts_with("Password for 'https://"));
    click(&mut rig.cx, "askpass-cancel");
    assert_eq!(second.join().unwrap(), None);

    // The same words from an ssh server are no Git credential.
    let posing = ask(&env, "ssh", "Password for 'https://me@example.com': ");
    rig.until("the ssh server's prompt", |cx| shown(cx, "askpass"));
    assert!(!shown(&mut rig.cx, "askpass-remember"));
    click(&mut rig.cx, "askpass-cancel");
    assert_eq!(posing.join().unwrap(), None);
    assert!(!shown(&mut rig.cx, "askpass"));

    // The passphrase of a key a git command needs: saved once the command succeeded, then not asked again.
    let ssh = "Enter passphrase for key '/u/.ssh/id_ed25519': ";
    let asked = ask_for(&env, "ssh", ssh, Some(901));
    rig.until("the passphrase prompt", |cx| shown(cx, "askpass-remember"));
    rig.cx.simulate_input("open sesame");
    click(&mut rig.cx, "askpass-ok");
    assert_eq!(asked.join().unwrap().as_deref(), Some("open sesame"));
    ide_ssh::git_creds::get().unwrap().command_finished(901, true, "");
    assert_eq!(ask_for(&env, "ssh", ssh, Some(902)).join().unwrap().as_deref(), Some("open sesame"));
    assert!(!shown(&mut rig.cx, "askpass"));

    // Settings lists it; Forget takes effect at once.
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|window, cx| ide_gpui::settings::open(backend, Some("vcs.git"), window, cx));
    assert!(shown(&mut rig.cx, "git-password-forget-0"));
    // The list is at the end of the page.
    let at = rig.cx.debug_bounds("git-password-forget-0").expect("the saved passphrase").center();
    let delta = gpui_kit::ScrollDelta::Pixels(point(px(0.), px(-5000.)));
    let position = point(at.x, rig.cx.update(|window, _| window.viewport_size().height / 2.));
    rig.cx.simulate_event(gpui_kit::ScrollEvent { position, delta, ..Default::default() });
    click(&mut rig.cx, "git-password-forget-0");
    assert!(!shown(&mut rig.cx, "git-password-forget-0"));
    assert!(ide_ssh::git_creds::get().unwrap().list().is_empty());
}

/// The dialog is shown in the active window only: `git` or `ssh` may ask while the user is in another application.
#[gpui_kit::test]
fn a_prompt_that_came_while_the_window_was_inactive_has_the_focus_once_it_is_active(cx: &mut gpui_kit::TestAppContext) {
    let mut rig = common::rig(cx);
    assert!(!rig.cx.update(|window, _| window.is_window_active()));
    let env = rig.ws.read_with(&rig.cx, |w, _| w.backend().askpass_env());
    let asked = ask(&env, "ssh", "git@example.com's password: ");
    let askpass = rig.ws.read_with(&rig.cx, |w, _| w.askpass().clone());
    rig.until("the prompt queued", |cx| askpass.read_with(cx, |a, _| a.queue().len() == 1));
    assert!(!shown(&mut rig.cx, "askpass"), "nothing is asked in an inactive window");

    rig.cx.update(|window, _| window.activate_window());
    rig.until("the password prompt", |cx| shown(cx, "askpass"));
    rig.cx.simulate_input("s3cret");
    click(&mut rig.cx, "askpass-ok");
    assert_eq!(asked.join().unwrap().as_deref(), Some("s3cret"));
}
