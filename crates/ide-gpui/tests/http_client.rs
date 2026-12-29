//! The HTTP client from the editor: `run` directives and scripts, the environment list, Convert to cURL and Copy, the
//! colours of a response and the check of a JSON body.

mod common;

use common::{Rig, rig_with};
use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use ide_gpui::httpclient::{ResponseView, Source, TAB_KEY};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

/// Answers every request with its path and the `X-Token` header it had, as JSON.
fn serve() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let Ok(n @ 1..) = stream.read(&mut buf) else { continue };
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = head.split(' ').nth(1).unwrap_or_default();
            let token = head.lines().find_map(|l| l.strip_prefix("X-Token: ").or(l.strip_prefix("x-token: ")));
            let body = format!("{{\"path\": \"{path}\", \"token\": \"{}\"}}", token.unwrap_or_default());
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(format!("{head}{body}").as_bytes()).ok();
        }
    });
    port
}

fn send(rig: &mut Rig, path: PathBuf, text: String, index: u32) -> Entity<ResponseView> {
    let ws = rig.ws.clone();
    let source = Source { path, text, index };
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.http_send(source, window, cx)));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(TAB_KEY)).unwrap();
    let view = view.downcast::<ResponseView>().unwrap();
    rig.until("the response", |cx| view.read_with(cx, |v, _| !v.running));
    view
}

#[gpui_kit::test]
fn a_run_directive_sends_the_named_request_of_another_file_and_scripts_share_globals(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let port = serve();
    let auth = format!(
        "### login\n< {{% request.variables.set(\"who\", \"ann\") %}}\nGET http://127.0.0.1:{port}/login/{{{{who}}}}\n\n> {{% client.global.set(\"token\", \"t-1\"); client.test(\"ok\", () => client.assert(response.status === 200)); %}}\n"
    );
    std::fs::write(rig.project().join("auth.http"), auth).unwrap();
    let text = format!(
        "import ./auth.http\n\n### everything\nrun #login\n\n### me\nGET http://127.0.0.1:{port}/me\nX-Token: {{{{token}}}}\n"
    );
    let path = rig.project().join("main.http");
    // `run` works on a saved file, whose real path is compared with the project's.
    std::fs::write(&path, &text).unwrap();
    let view = send(&mut rig, path.clone(), text.clone(), 0);
    let (error, urls, lines) = view.read_with(&rig.cx, |v, _| {
        let urls: Vec<String> = v.steps.iter().chain(&v.exchange).map(|e| e.request.url.clone()).collect();
        let lines = v.exchange.as_ref().map(ide_gpui::httpclient::script_lines).unwrap_or_default();
        (v.error.clone(), urls, lines)
    });
    assert_eq!(error, None);
    assert!(urls.iter().any(|u| u.ends_with("/login/ann")), "the pre-request script named the path: {urls:?}");
    assert!(lines.iter().any(|(failed, l)| !failed && l.contains("PASS  ok")), "{lines:?}");

    let view = send(&mut rig, path, text, 1);
    let body = view.read_with(&rig.cx, |v, _| v.exchange.as_ref().map(ide_gpui::httpclient::body_text));
    assert!(body.as_deref().is_some_and(|b| b.contains("t-1")), "the token of the first request is sent: {body:?}");
}

#[gpui_kit::test]
fn a_json_response_is_coloured(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let port = serve();
    let path = rig.project().join("r.http");
    let view = send(&mut rig, path, format!("GET http://127.0.0.1:{port}/a\n"), 0);
    let coloured = rig.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            let (lines, styles) = v.body(cx);
            assert_eq!(lines.len(), styles.len());
            styles.iter().any(|s| !s.is_empty())
        })
    });
    assert!(coloured, "strings and keys of the body have colours");
}

#[gpui_kit::test]
fn the_environment_file_next_to_the_request_is_offered_and_used(cx: &mut TestAppContext) {
    let port = serve();
    let env = format!("{{\"dev\": {{\"base\": \"http://127.0.0.1:{port}\"}}}}");
    let mut rig = rig_with(
        cx,
        &[
            ("api/v1/http-client.env.json", env.as_bytes()),
            ("api/v1/deep/r.http", b"GET {{base}}/nested\n"),
            ("top.txt", b""),
        ],
    );
    rig.trust();
    let ws = rig.ws.clone();
    let path = rig.project().join("api/v1/deep/r.http");
    let open = path.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(open, None, window, cx)));
    rig.until("the request file", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.http_choose_environment(window, cx)));
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.until("the environments", |cx| chooser.read_with(cx, |c, _| c.is_open()));
    assert!(chooser.read_with(&rig.cx, |c, _| c.labels()).contains(&"dev".to_owned()));
    rig.cx.update(|window, cx| {
        chooser.update(cx, |c, cx| {
            c.set_query("dev", window, cx);
            c.pick(window, cx)
        })
    });
    rig.cx.run_until_parked();
    assert_eq!(ws.read_with(&rig.cx, |w, _| w.http_env().map(str::to_owned)).as_deref(), Some("dev"));
    let view = send(&mut rig, path, "GET {{base}}/nested\n".to_owned(), 0);
    let body = view.read_with(&rig.cx, |v, _| (v.error.clone(), v.exchange.as_ref().map(|e| e.request.url.clone())));
    assert_eq!(body, (None, Some(format!("http://127.0.0.1:{port}/nested"))));
}

#[gpui_kit::test]
fn the_request_at_the_caret_is_copied_as_curl(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("r.http", b"GET http://a.test/1\n\n###\nPOST http://a.test/2\nX-A: b\n\nhi\n")]);
    rig.trust();
    let ws = rig.ws.clone();
    let path = rig.project().join("r.http");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, Some(ide_core::Pos::new(4, 0)), window, cx)));
    rig.until("the request file", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).cursor(cx).line == 4))
    });
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.http_copy_curl(cx)));
    rig.until("the clipboard", |cx| {
        cx.read_from_clipboard().and_then(|c| c.text()).is_some_and(|t| t.starts_with("curl"))
    });
    let text = rig.cx.read_from_clipboard().and_then(|c| c.text()).unwrap();
    assert!(text.contains("http://a.test/2") && text.contains("X-A: b") && !text.contains("a.test/1"), "{text}");
}

#[gpui_kit::test]
fn a_broken_json_body_is_a_problem_until_it_is_right(cx: &mut TestAppContext) {
    let text = b"POST http://a.test/\nContent-Type: application/json\n\n{\"a\": {{n}}, \"b\": }\n";
    let mut rig = rig_with(cx, &[("r.http", text)]);
    let ws = rig.ws.clone();
    let path = rig.project().join("r.http");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    let found = |cx: &mut gpui_kit::VisualTestContext, ws: &Entity<ide_gpui::workspace::Workspace>| {
        ws.read_with(cx, |w, cx| {
            let editor = w.active_editor(cx)?.read(cx);
            Some((0..editor.text(cx).len()).flat_map(|at| editor.diagnostics_at(at)).collect::<Vec<String>>())
        })
        .unwrap_or_default()
    };
    rig.until_clocked("the problem", |cx| found(cx, &ws).iter().any(|m| m.contains("JSON")));
    let editor = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| {
        editor.update(cx, |v, cx| {
            let at = v.text(cx).find("\"b\": ").unwrap() + 5;
            v.replace_text(at..at, "1".to_owned(), window, cx)
        })
    });
    rig.until_clocked("no problem", |cx| found(cx, &ws).is_empty());
}

/// Opens `name` with the caret at the byte `at`.
fn open_at(rig: &mut Rig, name: &str, at: usize) -> Entity<EditorState> {
    let (ws, path) = (rig.ws.clone(), rig.project().join(name));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let open = path.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(open, None, window, cx)));
    let active = move |cx: &VisualTestContext| {
        ws.read_with(cx, |w, cx| w.active_editor(cx)).filter(|v| v.read_with(cx, |v, _| v.path == path))
    };
    rig.until("the file", |cx| active(cx).is_some());
    let state = active(&rig.cx).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx);
    });
    state
}

/// Timers run on the test clock.
fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.update(|window, _| window.refresh());
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.until(selector, |cx| {
        settle(cx);
        cx.debug_bounds(selector).is_some()
    });
    let at = rig.cx.debug_bounds(selector).unwrap().center();
    rig.cx.simulate_click(at, Default::default());
    rig.cx.run_until_parked();
}

fn clipboard(rig: &mut Rig) -> String {
    rig.cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default()
}

fn text_of(state: &Entity<EditorState>, cx: &VisualTestContext) -> String {
    state.read_with(cx, |s, _| s.text().to_string())
}

/// Serves one page: sets two cookies and answers with HTML.
fn serve_page() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let Ok(1..) = stream.read(&mut buf) else { continue };
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 9\r\nSet-Cookie: a=1; Path=/\r\n\
                Set-Cookie: b=2; Path=/; Max-Age=3600\r\nConnection: close\r\n\r\n";
            stream.write_all(format!("{head}<p>hi</p>").as_bytes()).ok();
        }
    });
    port
}

#[gpui_kit::test]
fn a_response_is_copied_and_its_page_opens_in_the_browser(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let port = serve_page();
    let path = rig.project().join("r.http");
    send(&mut rig, path, format!("GET http://127.0.0.1:{port}/\n"), 0);
    click(&mut rig, "http-copy");
    assert_eq!(clipboard(&mut rig), "<p>hi</p>");

    click(&mut rig, "http-open-page");
    rig.until("the browser", |cx| cx.opened_url().is_some());
    let url = rig.cx.opened_url().unwrap();
    let mut stream =
        std::net::TcpStream::connect(url.trim_start_matches("http://").split('/').next().unwrap()).unwrap();
    let page = url.splitn(4, '/').nth(3).unwrap();
    write!(stream, "GET /{page} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n").unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    assert!(answer.contains("<p>hi</p>"), "{url}: {answer}");
}

#[gpui_kit::test]
fn kept_cookies_are_listed_and_deleted(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let port = serve_page();
    let path = rig.project().join("r.http");
    send(&mut rig, path, format!("GET http://127.0.0.1:{port}/\n"), 0);
    click(&mut rig, "http-cookies");
    click(&mut rig, "http-cookie-delete-0");
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let kept = |rig: &mut Rig| {
        let task = rig
            .cx
            .update(|_, cx| host.call(cx, |host, w| async move { ide_host::ops::http::http_cookies(&host, &w).await }));
        let found = std::rc::Rc::new(std::cell::RefCell::new(None));
        let out = found.clone();
        rig.cx.update(|_, cx| cx.spawn(async move |_| *out.borrow_mut() = task.await.ok()).detach());
        rig.until("the jar", |_| found.borrow().is_some());
        let names: Vec<String> = found.borrow_mut().take().unwrap().into_iter().map(|c| c.name).collect();
        names
    };
    rig.until("one row", |cx| {
        settle(cx);
        cx.debug_bounds("http-cookie-1").is_none() && cx.debug_bounds("http-cookie-0").is_some()
    });
    assert_eq!(kept(&mut rig), ["b"]);
    click(&mut rig, "http-cookies-clear");
    rig.until("no rows", |cx| {
        settle(cx);
        cx.debug_bounds("http-cookie-0").is_none()
    });
    assert!(kept(&mut rig).is_empty());
}

#[gpui_kit::test]
fn methods_and_script_names_are_completed(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("r.http", b"\n###\nGET http://a.test\n\n> {%\nclient.\n%}\n")]);
    rig.trust();
    let state = open_at(&mut rig, "r.http", 0);
    let labels = |cx: &VisualTestContext| {
        state.read_with(cx, |s, _| {
            s.completion_menu_state().items.iter().map(|i| i.label.to_string()).collect::<Vec<_>>()
        })
    };
    rig.cx.simulate_keystrokes("shift-p");
    rig.until("the methods", |cx| {
        settle(cx);
        labels(cx).iter().any(|l| l == "POST")
    });
    assert!(["POST", "PUT", "PATCH"].contains(&labels(&rig.cx)[0].as_str()), "{:?}", labels(&rig.cx));
    rig.cx.simulate_keystrokes("shift-o");
    rig.until("the one method", |cx| {
        settle(cx);
        labels(cx) == ["POST"]
    });
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert!(text_of(&state, &rig.cx).starts_with("POST \n"), "{}", text_of(&state, &rig.cx));

    let at = text_of(&state, &rig.cx).find("client.").unwrap() + "client.".len();
    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(at..at, cx));
    rig.cx.simulate_keystrokes("l");
    rig.until("the names", |cx| {
        settle(cx);
        labels(cx).first().is_some_and(|l| l == "log")
    });
    rig.cx.simulate_keystrokes("enter");
    rig.until("the call", |cx| text_of(&state, cx).contains("client.log()\n"));
    let caret = state.read_with(&rig.cx, |s, _| s.cursor());
    assert!(text_of(&state, &rig.cx)[..caret].ends_with("client.log("));
}

#[gpui_kit::test]
fn a_live_template_writes_a_request(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("r.http", b"")]);
    let state = open_at(&mut rig, "r.http", 0);
    rig.cx.simulate_keystrokes("p t r tab");
    let wanted = "POST http://localhost:80/api/item\nContent-Type: application/json\n\n{}\n\n###\n";
    assert_eq!(text_of(&state, &rig.cx), wanted);
    let selected = |rig: &Rig| state.read_with(&rig.cx, |s, _| s.text().slice(s.selected_range()).to_string());
    assert_eq!(selected(&rig), "localhost:80");
    rig.cx.simulate_keystrokes("tab");
    assert_eq!(selected(&rig), "api/item");
    rig.cx.simulate_keystrokes("tab");
    assert_eq!(state.read_with(&rig.cx, |s, _| s.cursor()), wanted.find("{}").unwrap() + 1);
    // Not in the headers.
    let state = open_at(&mut rig, "r.http", wanted.find("Content").unwrap());
    rig.cx.simulate_keystrokes("enter up g t r tab");
    assert!(!text_of(&state, &rig.cx).contains("GET"), "{}", text_of(&state, &rig.cx));
}

#[gpui_kit::test]
fn a_request_url_leads_to_its_endpoint(cx: &mut TestAppContext) {
    let app = b"const express = require('express');\nconst app = express();\n\napp.get('/users/:id', show);\n";
    let request = b"GET http://localhost:3000/users/7\n";
    let mut rig = rig_with(cx, &[("app.js", app), ("r.http", request)]);
    rig.trust();
    open_at(&mut rig, "r.http", 28);
    rig.cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
    let ws = rig.ws.clone();
    rig.until("the route", |cx| {
        settle(cx);
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("app.js") && v.read(cx).cursor(cx).line == 3)
        })
    });
}

/// Alt+Enter, then the action `title`.
fn act(rig: &mut Rig, state: &Entity<EditorState>, title: &str) {
    rig.cx.simulate_keystrokes("alt-enter");
    let place = |cx: &VisualTestContext| {
        state.read_with(cx, |s, _| s.code_action_menu_state().items.iter().position(|i| i.action.title == title))
    };
    rig.until(title, |cx| place(cx).is_some());
    for _ in 0..place(&rig.cx).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_url_in_code_becomes_a_request(cx: &mut TestAppContext) {
    let source = b"{ \"u\": \"https://a.test/users\" }\n";
    let mut rig = rig_with(cx, &[("a.json", source)]);
    let state = open_at(&mut rig, "a.json", 16);
    act(&mut rig, &state, "Generate Request in HTTP Client");
    let ws = rig.ws.clone();
    let written = |cx: &VisualTestContext| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).map(|v| (v.read(cx).path.clone(), v.read(cx).text(cx))))
    };
    rig.until("the request", |cx| {
        written(cx).is_some_and(|(path, _)| path.ends_with(ide_gpui::endpoints::REQUESTS_FILE))
    });
    assert_eq!(written(&rig.cx).unwrap().1, "### GET https://a.test/users\nGET https://a.test/users\n");
}

#[gpui_kit::test]
fn query_parameters_are_put_on_separate_lines_and_undone_in_one_step(cx: &mut TestAppContext) {
    let source = "GET http://a.test/x?a=1&b=2\n";
    let mut rig = rig_with(cx, &[("r.http", source.as_bytes())]);
    let state = open_at(&mut rig, "r.http", source.find("b=2").unwrap() + 1);
    act(&mut rig, &state, "Put query parameters on separate lines");
    let (text, caret) = state.read_with(&rig.cx, |s, _| (s.text().to_string(), s.cursor()));
    assert_eq!(text, "GET http://a.test/x?\n  a=1&\n  b=2\n");
    assert!(text[caret..].starts_with("=2"));
    rig.cx.dispatch_action(gpui_kit::component::input::Undo);
    assert_eq!(text_of(&state, &rig.cx), source);
}

#[gpui_kit::test]
fn requests_move_to_a_new_file_after_what_breaks_is_confirmed(cx: &mut TestAppContext) {
    let source = "@host = http://a.test\n\n### login\nGET {{host}}/login\n\n### flow\nrun #login\n";
    let mut rig = rig_with(cx, &[("a.http", source.as_bytes())]);
    rig.trust();
    let state = open_at(&mut rig, "a.http", source.find("/login").unwrap());
    rig.cx.dispatch_action(ide_gpui::lsp::RefactorMove);
    let ws = rig.ws.clone();
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.until("the card", |cx| view.read_with(cx, |v, _| v.moving.is_some()));
    let target = view.read_with(&rig.cx, |v, _| {
        let card = v.moving.as_ref().unwrap();
        let listed: Vec<_> = card.symbols.iter().map(|s| (s.name.as_str(), s.selected)).collect();
        assert_eq!(listed, [("login", true), ("run #login", false)]);
        card.target.clone()
    });
    target.update_in(&mut rig.cx, |s, window, cx| s.set_value("api/b.http", window, cx));
    click(&mut rig, "move-ok");
    rig.until("the question", |cx| {
        settle(cx);
        cx.debug_bounds("prompt-card").is_some()
    });
    assert_eq!(text_of(&state, &rig.cx), source);
    click(&mut rig, "prompt-choice-0");
    rig.until("the move", |cx| text_of(&state, cx) != source);
    assert_eq!(text_of(&state, &rig.cx), "@host = http://a.test\n\n### flow\nrun #login\n");
    let moved = rig.project().join("api/b.http");
    let wanted = "@host = http://a.test\n\n### login\nGET {{host}}/login\n";
    // A new file has the system line separator.
    rig.until("the new file", |_| std::fs::read_to_string(&moved).is_ok_and(|t| t.replace("\r\n", "\n") == wanted));
}

#[gpui_kit::test]
fn the_response_tools_and_the_move_card_fit_a_small_window(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.http", b"GET http://a.test\n")]);
    rig.trust();
    let port = serve_page();
    let path = rig.project().join("r.http");
    send(&mut rig, path, format!("GET http://127.0.0.1:{port}/\n"), 0);
    let window = gpui_kit::size(gpui_kit::px(720.), gpui_kit::px(600.));
    rig.cx.simulate_resize(window);
    settle(&mut rig.cx);
    for tool in ["http-rerun", "http-cookies", "http-open-page", "http-copy"] {
        let at = rig.cx.debug_bounds(tool).unwrap();
        assert!(at.right() < window.width, "{tool}: {at:?}");
    }
    open_at(&mut rig, "a.http", 0);
    rig.cx.dispatch_action(ide_gpui::lsp::RefactorMove);
    rig.until("the card", |cx| {
        settle(cx);
        cx.debug_bounds("move-cancel").is_some()
    });
    let at = rig.cx.debug_bounds("move-cancel").unwrap();
    assert!(at.right() < window.width, "{at:?}");
}
