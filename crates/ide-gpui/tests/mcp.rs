//! The IDE's MCP server from a real HTTP client: a tool that changes something asks in the window first; Deny sends
//! the client an error, Allow runs the tool, and switching the server off closes it. Tools that act through the window
//! (run configurations, breakpoints, open editors) reach its Run tool window, gutter and tabs.

mod common;

use common::rig_with;
use gpui_kit::{Modifiers, TestAppContext};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

/// The IDE's MCP server is one per process: the tests here take turns with it.
static SERVER: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn click(rig: &mut common::Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

/// Posts one JSON-RPC message with curl; the answer (or curl's failure) arrives on the returned channel.
fn post(url: &str, token: &str, body: String) -> mpsc::Receiver<Result<String, String>> {
    let (tx, rx) = mpsc::channel();
    let (url, auth) = (url.to_owned(), format!("Authorization: Bearer {token}"));
    std::thread::spawn(move || {
        let out = Command::new("curl")
            .args(["-sS", "--max-time", "60", "-X", "POST", "-H", "Content-Type: application/json"])
            .args(["-H", "Accept: application/json", "-H", &auth, "--data", &body, &url])
            .output()
            .expect("curl runs");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        tx.send(if out.status.success() { Ok(text) } else { Err(String::from_utf8_lossy(&out.stderr).into_owned()) })
            .ok();
    });
    rx
}

fn call(
    url: &str,
    token: &str,
    id: u32,
    tool: &str,
    arguments: serde_json::Value,
) -> mpsc::Receiver<Result<String, String>> {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    });
    post(url, token, body.to_string())
}

fn call_tool(url: &str, token: &str, id: u32) -> mpsc::Receiver<Result<String, String>> {
    call(url, token, id, "http_run_request", serde_json::json!({ "path": "api.http", "index": 0 }))
}

/// Turns the IDE's MCP server on and returns its url and token.
fn serve(rig: &mut common::Rig) -> (String, String) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_mcp_server(cx)));
    let (host, window) = (backend.host.clone(), backend.window.clone());
    let mut status = None;
    rig.until("the server", |_| {
        status =
            ide_host::mcp::service::mcp_server_status(&host, &window).ok().filter(|s| s.running && s.url.is_some());
        status.is_some() && ide_gpui::mcp::is_on()
    });
    let status = status.unwrap();
    (status.url.unwrap(), status.token.unwrap())
}

/// Turns the server off again, for the next test.
fn stop(rig: &mut common::Rig) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_mcp_server(cx)));
    rig.until("the server to stop", |_| {
        ide_host::mcp::service::mcp_server_status(&backend.host, &backend.window).is_ok_and(|s| !s.running)
            && !ide_gpui::mcp::is_on()
    });
}

/// Answers the next confirmation with Allow.
fn allow(rig: &mut common::Rig) {
    let ws = rig.ws.clone();
    rig.until("the confirmation", |cx| ws.read_with(cx, |w, _| w.mcp_confirm().is_some()));
    click(rig, "mcp-allow");
}

fn wait(rig: &mut common::Rig, rx: &mpsc::Receiver<Result<String, String>>) -> Result<String, String> {
    for _ in 0..12_000 {
        if let Ok(answer) = rx.try_recv() {
            return answer;
        }
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no answer from the MCP server");
}

fn confirm_open(rig: &mut common::Rig) -> bool {
    rig.ws.read_with(&rig.cx, |w, _| w.mcp_confirm().is_some())
}

#[gpui_kit::test]
fn a_breakpoint_refused_by_the_debugger_reaches_the_mcp_client_as_an_error(cx: &mut TestAppContext) {
    let _server = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_with(cx, &[("Main.java", b"class Main {\n    int value;\n}\n")]);
    rig.trust();
    let (url, token) = serve(&mut rig);
    let (server, _attached) = common::dap::java_adapter(true);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let launch = ide_dap::LaunchConfig {
        name: "Refusing adapter".into(),
        adapter: "java-debug".into(),
        request: "attach".into(),
        program: None,
        args: Vec::new(),
        cwd: Some(rig.project().into()),
        env: Default::default(),
        extra_json: Some(serde_json::json!({"debugServer": server, "hostName": "127.0.0.1", "port": 5005}).to_string()),
    };
    let task = rig.cx.update(|_, cx| {
        backend
            .call_trusted(cx, move |host, w| async move { ide_host::ops::debug::debug_start(&host, &w, launch).await })
    });
    let (tx, rx) = mpsc::channel();
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(tx.send(task.await))).detach());
    let mut session = None;
    rig.until("the DAP adapter", |_| {
        session = rx.try_recv().ok();
        session.is_some()
    });
    let session = session.unwrap().unwrap();
    let answer =
        call(&url, &token, 1, "xdebug_set_breakpoint", serde_json::json!({ "filePath": "Main.java", "line": 2 }));
    let response = wait(&mut rig, &answer).expect("an answer");
    rig.cx.update(|_, cx| {
        backend.call(cx, move |host, _| async move { ide_host::ops::debug::debug_stop(&host, session).await }).detach()
    });
    stop(&mut rig);
    assert!(response.contains("test adapter refused breakpoints"), "{response}");
    assert!(response.contains(r#""isError":true"#), "{response}");
}

#[gpui_kit::test]
fn a_tool_call_asks_first_deny_fails_it_allow_runs_it_and_off_disconnects(cx: &mut TestAppContext) {
    let _server = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_with(cx, &[("api.http", b"GET http://127.0.0.1:9/nothing\n")]);
    rig.trust();
    let (url, token) = serve(&mut rig);

    // Deny: the dialog shows the request and the client gets an error.
    let answer = call_tool(&url, &token, 1);
    let ws = rig.ws.clone();
    rig.until("the confirmation", |cx| ws.read_with(cx, |w, _| w.mcp_confirm().is_some()));
    let shown = rig.ws.read_with(&rig.cx, |w, cx| w.mcp_confirm().map(|c| c.read(cx).tool.clone()));
    assert_eq!(shown.as_deref(), Some("http_run_request"));
    click(&mut rig, "mcp-deny");
    assert!(!confirm_open(&mut rig));
    let denied = wait(&mut rig, &answer).expect("an answer");
    assert!(denied.contains("denied"), "{denied}");

    // Allow: the tool runs (the request itself fails to connect, which the result reports).
    let answer = call_tool(&url, &token, 2);
    let ws = rig.ws.clone();
    rig.until("the confirmation", |cx| ws.read_with(cx, |w, _| w.mcp_confirm().is_some()));
    rig.cx.simulate_keystrokes("enter");
    assert!(confirm_open(&mut rig), "Enter does not allow the call");
    allow(&mut rig);
    let allowed = wait(&mut rig, &answer).expect("an answer");
    assert!(!allowed.contains("denied"), "{allowed}");
    assert!(allowed.contains("\"result\""), "{allowed}");

    // Off: the server stops and the client cannot connect.
    stop(&mut rig);
    let refused = wait(&mut rig, &call_tool(&url, &token, 3));
    assert!(refused.is_err(), "{refused:?}");
}

#[gpui_kit::test]
fn run_configurations_breakpoints_and_open_editors_go_through_the_window(cx: &mut TestAppContext) {
    let _server = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_with(cx, &[("main.sh", b"echo one\necho two\n")]);
    rig.trust();
    let (url, token) = serve(&mut rig);
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let config = ide_run::RunConfig {
        id: "test:three".into(),
        name: "Three".into(),
        kind: "shell".into(),
        command: "sh".into(),
        args: vec!["-c".into(), "echo started; exit 3".into()],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(config, cx)));
    let r = run.clone();
    rig.until("the saved configuration", |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| c.name == "Three")));

    // The configuration starts in a Run tab, and the client gets its exit code and output.
    let answer = call(
        &url,
        &token,
        1,
        "execute_run_configuration",
        serde_json::json!({ "configurationName": "Three", "waitForExit": true, "timeout": 30000 }),
    );
    allow(&mut rig);
    let ran = wait(&mut rig, &answer).expect("an answer");
    assert!(ran.contains(r#""exitCode":3"#), "{ran}");
    assert!(ran.contains("started"), "{ran}");
    assert_eq!(run.read_with(&rig.cx, |r, _| r.tab_count()), 1);
    assert_eq!(run.read_with(&rig.cx, |r, _| r.exit_code(0)), Some(Some(3)));

    // A breakpoint set over MCP is in the gutter (0-based there, 1-based in the tool).
    let main = rig.project().join("main.sh");
    let answer =
        call(&url, &token, 2, "xdebug_set_breakpoint", serde_json::json!({ "filePath": "main.sh", "line": 2 }));
    let set = wait(&mut rig, &answer).expect("an answer");
    assert!(set.contains("echo two"), "{set}");
    let lines = rig
        .ws
        .read_with(&rig.cx, |w, cx| w.breakpoints().read(cx).in_file(&main).iter().map(|b| b.line).collect::<Vec<_>>());
    assert_eq!(lines, vec![1]);

    // The open editors are the window's tabs, reported after the edit settles.
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(main.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let mut listed = String::new();
    for id in 3..200 {
        rig.cx.executor().advance_clock(Duration::from_millis(400));
        rig.cx.run_until_parked();
        listed = wait(&mut rig, &call(&url, &token, id, "get_all_open_file_paths", serde_json::json!({})))
            .expect("an answer");
        if listed.contains("main.sh") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(listed.contains("main.sh"), "{listed}");

    // When a task takes the foreground, the editor remains open but its selection is private.
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selections(&[(0..8, false)], cx)));
    let current = |rig: &mut common::Rig, start, expected: Option<&str>| {
        let mut file = serde_json::Value::Null;
        for id in start..start + 200 {
            rig.cx.executor().advance_clock(Duration::from_millis(400));
            rig.cx.run_until_parked();
            let got = wait(rig, &call(&url, &token, id, "get_current_file", serde_json::json!({}))).expect("an answer");
            let result: serde_json::Value = serde_json::from_str(&got).unwrap();
            let text = result["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{got}"));
            file = serde_json::from_str(text).unwrap();
            if file["selectedText"].as_str() == expected {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        file
    };
    let visible = current(&mut rig, 200, Some("echo one"));
    assert_eq!(visible["filePath"], "main.sh");
    assert_eq!(visible["selectedText"], "echo one");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_agent_tab("test-task".into(), window, cx)));
    let key = ide_gpui::agent::tab::tab_key("test-task");
    assert!(ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&key).is_some()));
    assert_eq!(current(&mut rig, 400, None), serde_json::json!({}));
    stop(&mut rig);
}
