//! The IDE's MCP server from a real HTTP client: a tool that changes something asks in the window first; Deny sends
//! the client an error, Allow runs the tool, and switching the server off closes it. Tools that act through the window
//! (run configurations, breakpoints, open editors) reach its Run tool window, gutter and tabs.

mod common;

use common::rig_with;
use gpui_kit::{AppContext, Context, IntoElement, Modifiers, Render, TestAppContext, Window, div};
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

/// The status bar asks for the server's state only while the settings turn it on, and follows every change of them.
#[gpui_kit::test]
fn the_status_bar_reads_the_server_only_while_it_is_on(cx: &mut TestAppContext) {
    let _server = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_with(cx, &[("a.txt", b"one\n")]);
    rig.trust();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let set = |key: &str, value: &str| {
        let scope = ide_workspace::SettingsScope::Global;
        ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, key.into(), value.into()).unwrap();
    };
    assert!(!bar.read_with(&rig.cx, |b, _| b.follows_mcp()));
    assert!(rig.cx.debug_bounds("status-mcp").is_none());

    // A setting of something else does not start it.
    set("console.softWrap", "true");
    rig.settle(Duration::from_millis(300));
    assert!(!bar.read_with(&rig.cx, |b, _| b.follows_mcp()));

    serve(&mut rig);
    let port = |cx: &mut gpui_kit::VisualTestContext| bar.read_with(cx, |b, _| b.mcp().cloned());
    rig.until("the port in the status bar", |cx| matches!(port(cx), Some(Ok(_))));
    let first = port(&mut rig.cx);

    // Another port, picked by the system and free again, without waiting for the next read.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    set("mcpServer.port", &free.to_string());
    set("mcpServer.fixedPort", "true");
    rig.until("the new port", |cx| matches!(port(cx), Some(Ok(p)) if Some(Ok(p)) != first));

    // On but not running: the reason stays in view.
    set("mcpServer.address", "\"nowhere\"");
    rig.until("the failure", |cx| matches!(port(cx), Some(Err(e)) if e.contains("nowhere")));
    assert!(bar.read_with(&rig.cx, |b, _| b.follows_mcp()));

    set("mcpServer.address", "\"127.0.0.1\"");
    rig.until("the server again", |cx| matches!(port(cx), Some(Ok(_))));

    stop(&mut rig);
    rig.until("the status bar to let go", |cx| bar.read_with(cx, |b, _| b.mcp().is_none() && !b.follows_mcp()));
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

    // While an agent's task is in front, the last text tab and its selection stay readable.
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selections(&[(0..8, false)], cx)));
    let current = |rig: &mut common::Rig, start, done: &dyn Fn(&serde_json::Value) -> bool| {
        let mut file = serde_json::Value::Null;
        for id in start..start + 200 {
            rig.cx.executor().advance_clock(Duration::from_millis(400));
            rig.cx.run_until_parked();
            let got = wait(rig, &call(&url, &token, id, "get_current_file", serde_json::json!({}))).expect("an answer");
            let result: serde_json::Value = serde_json::from_str(&got).unwrap();
            let text = result["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{got}"));
            file = serde_json::from_str(text).unwrap();
            if done(&file) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        file
    };
    let visible = current(&mut rig, 200, &|f| f["selectedText"] == "echo one");
    assert_eq!(visible["filePath"], "main.sh");
    assert_eq!(visible["visible"], true);
    assert_eq!(visible["selectedText"], "echo one");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_agent_tab("test-task".into(), window, cx)));
    let key = ide_gpui::agent::tab::tab_key("test-task");
    assert!(ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&key).is_some()));
    let behind = current(&mut rig, 400, &|f| f["visible"] == false);
    assert_eq!((&behind["filePath"], &behind["selectedText"]), (&"main.sh".into(), &"echo one".into()), "{behind}");
    assert_eq!(behind["visible"], false);
    let listed = wait(&mut rig, &call(&url, &token, 600, "get_all_open_file_paths", serde_json::json!({})));
    let listed: serde_json::Value = serde_json::from_str(&tool_text(&listed.expect("an answer"))).unwrap();
    assert_eq!(listed["activeFilePath"], serde_json::Value::Null, "the file is not the focused one");

    // Any other kind of tab in front keeps the selection to itself.
    let editors = ws.read_with(&rig.cx, |w, _| w.editors().clone());
    let empty = |f: &serde_json::Value| *f == serde_json::json!({});
    rig.cx.update(|_, cx| {
        editors.update(cx, |a, cx| a.open_extra("notes", "Notes", "file", |cx| cx.new(|_| Notes).into(), cx))
    });
    assert_eq!(current(&mut rig, 700, &empty), serde_json::json!({}));

    // Back on the task it is readable again, until its tab closes.
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_agent_tab("test-task".into(), window, cx)));
    assert_eq!(current(&mut rig, 900, &|f| f["visible"] == false)["selectedText"], "echo one");
    rig.cx.update(|window, cx| editors.update(cx, |a, cx| a.close_everywhere(&view, window, cx)));
    assert!(ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).front_extra() == Some(key.clone())));
    assert_eq!(current(&mut rig, 1100, &empty), serde_json::json!({}));
    stop(&mut rig);
}

/// A tab that is neither a file nor an agent's task.
struct Notes;

impl Render for Notes {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn tool_text(answer: &str) -> String {
    let answer: serde_json::Value = serde_json::from_str(answer).unwrap();
    answer["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{answer}")).to_owned()
}

/// `open_file_in_editor` selects a range, opens a preview tab and leaves an agent's tab in view with the focus.
#[gpui_kit::test]
fn an_agent_shows_a_range_in_a_preview_tab_without_taking_the_focus(cx: &mut TestAppContext) {
    let _server = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree\n"), ("b.txt", b"four\nfive\n")]);
    rig.trust();
    let (url, token) = serve(&mut rig);
    let ws = rig.ws.clone();
    let open = |rig: &mut common::Rig, id: u32, args: serde_json::Value| {
        let answer = call(&url, &token, id, "open_file_in_editor", args);
        // The window answers once the host holds the text, which it looks for on a timer.
        let mut got = None;
        rig.until("the opened file", |cx| {
            cx.executor().advance_clock(Duration::from_millis(50));
            got = answer.try_recv().ok();
            got.is_some()
        });
        let text = tool_text(&got.unwrap().expect("an answer"));
        serde_json::from_str::<serde_json::Value>(&text).unwrap_or(serde_json::Value::String(text))
    };
    let first = open(
        &mut rig,
        1,
        serde_json::json!({"filePath": "a.txt", "line": 1, "column": 2, "endLine": 3, "preview": true}),
    );
    assert_eq!(
        first,
        serde_json::json!({
            "filePath": "a.txt", "alreadyOpen": false, "preview": true,
            "selection": {"startLine": 1, "startColumn": 2, "endLine": 3, "endColumn": 1},
        })
    );
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("the file is in front");
    let selected = view.read_with(&rig.cx, |v, cx| {
        let state = v.state.read(cx);
        let range = ide_gpui::actions::selections(state)[0].range();
        state.text().to_string()[range].to_owned()
    });
    assert_eq!(selected, "ne\ntwo\n");

    // The next preview takes the place of the first one.
    open(&mut rig, 2, serde_json::json!({"filePath": "b.txt", "preview": true}));
    let paths = |rig: &common::Rig| {
        ws.read_with(&rig.cx, |w, cx| {
            let area = w.editors().read(cx);
            area.tabs()
                .iter()
                .map(|t| t.read(cx).path.file_name().unwrap().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        })
    };
    assert_eq!(paths(&rig), ["b.txt"]);

    // An agent's tab stays in view: the file opens beside it.
    let key = ide_gpui::agent::tab::tab_key("test-task");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_agent_tab("test-task".into(), window, cx)));
    let agent_group = ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).focused_id());
    assert_eq!(open(&mut rig, 3, serde_json::json!({"filePath": "a.txt", "line": 2})), "[success]");
    let (groups, front) = ws.read_with(&rig.cx, |w, cx| {
        let area = w.editors().read(cx);
        (area.group_count(), area.front_extra())
    });
    assert_eq!((groups, front), (2, None), "the file is in a group of its own");
    rig.cx
        .update(|_, cx| ws.update(cx, |w, cx| w.editors().clone().update(cx, |a, cx| a.focus_group(agent_group, cx))));
    assert_eq!(ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).front_extra()), Some(key));
    stop(&mut rig);
}

/// `set_git_log_filter` sets several branches and paths; an empty list clears a filter and an omitted one stays.
#[gpui_kit::test]
fn an_agent_sets_the_branch_and_paths_filters_of_the_git_log(cx: &mut TestAppContext) {
    let _server = SERVER.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_with(cx, &[("a.txt", b"one\n"), ("b.txt", b"two\n")]);
    rig.trust();
    let (url, token) = serve(&mut rig);
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    let root = rig.project();
    let set = |rig: &mut common::Rig, id: u32, args: serde_json::Value| {
        wait(rig, &call(&url, &token, id, "set_git_log_filter", args)).expect("an answer");
        rig.cx.run_until_parked();
    };
    set(&mut rig, 1, serde_json::json!({"branches": ["main", "topic"], "paths": ["a.txt", "b.txt"]}));
    let g = git.clone();
    rig.until("the filter", |cx| g.read_with(cx, |g, _| g.filter.branch.is_some()));
    let query = git.read_with(&rig.cx, |g, _| g.filter.query(0));
    assert_eq!((query.branch.as_deref(), query.branches), (Some("main"), vec!["topic".to_owned()]));
    let names: Vec<_> = query.paths.iter().map(|p| p.strip_prefix(&root).unwrap().to_owned()).collect();
    assert_eq!(names, [std::path::Path::new("a.txt"), std::path::Path::new("b.txt")]);

    set(&mut rig, 2, serde_json::json!({"branches": []}));
    rig.until("the cleared filter", |cx| g.read_with(cx, |g, _| g.filter.branch.is_none()));
    let query = git.read_with(&rig.cx, |g, _| g.filter.query(0));
    assert_eq!((query.branches.len(), query.paths.len()), (0, 2));
    stop(&mut rig);
}
