//! The HTTP client from the editor: `run` directives and scripts, the environment list, Convert to cURL and Copy, the
//! colours of a response and the check of a JSON body.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::httpclient::{ResponseView, Source, TAB_KEY};
use std::io::{Read, Write};
use std::path::PathBuf;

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
