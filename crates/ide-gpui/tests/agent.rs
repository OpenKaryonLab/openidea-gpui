//! The Agent window against a scripted ACP agent (`common/fake_acp.py`, a real child process speaking the protocol):
//! starting a task streams the reply and the tool call waits for approval; a denied request is reported by the agent;
//! the task and its conversation are back after the window closes and the project opens again.
//!
//! `a_real_agent_cli_replies` runs a real agent CLI instead when `OPENIDEA_TEST_AGENT` names its provider id (`claude`,
//! `codex`, `gemini`…); it is skipped otherwise.

mod common;
#[path = "common/agent.rs"]
mod rig;

use gpui_kit::{
    AppContext as _, Focusable as _, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, WindowOptions, point,
    px,
};
use ide_agent::{AgentEntry, AgentStatus, AgentToolStatus};
use ide_core::settings::AgentSkillMode;
use ide_gpui::agent::AgentPanel;
use ide_gpui::workspace::{ToolId, Workspace};
use rig::{AgentRig, agent_rig, click, pending_permission, replies, until};

/// Hold a scripted slow turn until the UI has observed it. Under load, draining the GPUI event
/// queue can otherwise consume the whole turn before the next click or status assertion.
fn hold_turn(a: &AgentRig) -> impl FnOnce() + use<> {
    let gate = a.log.with_extension("hold");
    std::fs::write(&gate, b"").unwrap();
    move || std::fs::remove_file(gate).unwrap()
}

fn asking(p: &AgentPanel) -> bool {
    p.selected.as_ref().and_then(|id| p.entries.get(id)).is_some_and(|e| pending_permission(e))
}

#[gpui_kit::test]
fn a_task_streams_asks_for_approval_reports_a_denial_and_survives_a_reopened_window(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);

    // Starting a task streams the reply; the tool call waits for an answer, and Allow runs it.
    a.send("Say hi");
    a.wait("the permission request", asking);
    assert_eq!(a.status(), Some(AgentStatus::NeedsInput));
    let shown = a.entries();
    assert!(matches!(&shown[0], AgentEntry::User { text, .. } if text == "Say hi"), "{shown:?}");
    assert_eq!(replies(&shown), ["Hello from the scripted agent."], "both chunks of the reply streamed in");
    assert!(rig::shown(a.cx(), "agent-permission-reject"), "Deny is offered");
    click(a.cx(), "agent-permission-allow");
    a.settled("the approved turn");
    let shown = a.entries();
    assert!(
        shown.iter().any(|e| matches!(e, AgentEntry::Tool { status: AgentToolStatus::Completed, output: Some(o), .. }
            if o.contains("hi"))),
        "{shown:?}"
    );
    assert!(shown.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == "Allow")));
    assert!(a.replies().last().unwrap().ends_with("Done."), "{shown:?}");

    // A denied request: the tool call fails and the agent says so.
    a.send("Try again");
    a.wait("the second permission request", asking);
    click(a.cx(), "agent-permission-reject");
    a.settled("the denied turn");
    let shown = a.entries();
    assert!(shown.iter().any(|e| matches!(e, AgentEntry::Tool { status: AgentToolStatus::Failed, .. })), "{shown:?}");
    assert!(shown.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: Some(c), .. } if c == "Deny")));
    assert!(a.replies().last().unwrap().contains("denied"), "{shown:?}");
    let task = a.task().unwrap().id;
    let before = shown.len();

    // Close the window, then open the project again: the task and its conversation are back.
    let project = a.rig.project();
    a.cx().update(|window, _| window.remove_window());
    a.cx().run_until_parked();
    let AgentRig { rig, panel, .. } = a;
    let common::Rig { dir: _dir, ws: closed, cx: _closed } = rig;
    drop((closed, panel));
    // The old workspace is released, and its project closed, before the project opens again.
    cx.run_until_parked();
    cx.update(|_| {});
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(project), window, cx))
        })
        .unwrap()
    });
    let mut cx2 = VisualTestContext::from_window(handle, cx);
    let panel = ws.read_with(&cx2, |w, _| w.agent_panel());
    let probe = panel.clone();
    let t = task.clone();
    until(&mut cx2, "the task after reopening", |cx| probe.read_with(cx, |p, _| p.task(&t).is_some()));
    cx2.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Agent, window, cx)));
    click(&mut cx2, &format!("agent-task-{task}"));
    let entries = |cx: &VisualTestContext| {
        panel.read_with(cx, |p, _| p.selected.as_ref().and_then(|id| p.entries.get(id)).cloned().unwrap_or_default())
    };
    until(&mut cx2, "the conversation", |cx| entries(cx).len() == before);
    assert_eq!(panel.read_with(&cx2, |p, _| p.task(&task).map(|t| t.status)), Some(AgentStatus::Ready));
    assert!(replies(&entries(&cx2)).last().unwrap().contains("denied"));
}

/// The scripted agent's scenarios the other tests rely on: a plain reply that names the files sent, a file edit, and a
/// failed prompt.
#[gpui_kit::test]
fn the_scripted_agent_echoes_edits_and_fails(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.turn("echo hello there");
    assert_eq!(a.replies(), ["You said: hello there"]);
    a.turn("edit notes.txt first line");
    let notes = a.rig.project().join("notes.txt");
    assert_eq!(std::fs::read_to_string(&notes).unwrap(), "first line\n");
    assert!(
        a.entries()
            .iter()
            .any(|e| matches!(e, AgentEntry::Tool { kind, diffs, .. } if kind == "edit" && diffs.len() == 1)),
        "{:?}",
        a.entries()
    );
    assert_eq!(a.received("session/prompt").len(), 2);
}

/// The next message an agent suggests shows in the empty composer; Tab puts it there to edit, and the next turn takes it
/// away.
#[gpui_kit::test]
fn tab_accepts_the_suggested_next_message(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    a.cx().update(|_, cx| ide_gpui::keymap::bind(cx));
    a.turn("suggest echo the tests");
    rig::refresh(a.cx());
    let hint = |a: &AgentRig| a.read(|p, _| p.suggested.clone());
    assert_eq!(hint(&a).as_deref(), Some("echo the tests"));
    // Typed text hides it, and Tab then leaves the text alone.
    a.type_keys("x");
    assert!(a.read(|p, cx| p.suggestion(cx).is_none()));
    a.cx().simulate_keystrokes("backspace");
    rig::refresh(a.cx());
    a.cx().simulate_keystrokes("tab");
    assert_eq!(a.composer_text(), "echo the tests");
    a.turn_typed("the suggested turn");
    assert_eq!(a.replies().last().unwrap(), "You said: the tests");
    rig::refresh(a.cx());
    assert_eq!(hint(&a), None);
}

/// A real agent CLI, when `OPENIDEA_TEST_AGENT` names its provider (it must be installed and signed in).
#[gpui_kit::test]
fn a_real_agent_cli_replies(cx: &mut TestAppContext) {
    let Ok(provider) = std::env::var("OPENIDEA_TEST_AGENT") else {
        eprintln!("skipped: set OPENIDEA_TEST_AGENT to a provider id (claude, codex, gemini…) to run a real agent CLI");
        return;
    };
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.wait("the providers", |p| p.providers.iter().any(|q| q.id == provider));
    let installed = a.read(|p, _| p.providers.iter().any(|q| q.id == provider && q.installed));
    assert!(installed, "{provider} is not installed");
    let chosen = provider.clone();
    a.update(|p, _, cx| {
        p.provider = Some(chosen);
        cx.notify()
    });
    a.send("Reply with the single word pong and nothing else. Do not use any tools.");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(300);
    loop {
        a.cx().run_until_parked();
        let (status, replies) = (a.status(), a.replies());
        if status == Some(AgentStatus::Ready) && !replies.is_empty() {
            assert!(replies.join(" ").to_lowercase().contains("pong"), "{replies:?}");
            break;
        }
        assert!(status != Some(AgentStatus::Failed), "the task failed: {:?}", a.task().and_then(|t| t.error));
        assert!(std::time::Instant::now() < end, "no reply from {provider}: {:?}", a.entries());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// The scripted MCP server (`common/fake_mcp.py`) answers the host's probe with its two tools.
#[gpui_kit::test]
fn the_scripted_mcp_server_lists_its_tools(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    let backend = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    let input = ide_agent::McpServerInput {
        id: None,
        name: "fake".into(),
        scope: ide_agent::McpScope::User,
        transport: ide_agent::McpTransport::Stdio,
        enabled: true,
        command: Some("python3".into()),
        args: vec![rig::script("fake_mcp.py")],
        env: Vec::new(),
        url: None,
        headers: Vec::new(),
        agents: Vec::new(),
    };
    let servers = ide_host::ops::agent::agent_mcp_save(&backend.host, &backend.window, input).unwrap();
    let id = servers.iter().find(|s| s.name == "fake").unwrap().id.clone();
    let out = std::rc::Rc::new(std::cell::RefCell::new(None));
    let put = out.clone();
    a.rig.cx.update(|_, cx| {
        let test =
            backend.call(cx, move |host, w| async move { ide_host::ops::agent::agent_mcp_test(&host, &w, id).await });
        cx.spawn(async move |_| *put.borrow_mut() = Some(test.await)).detach();
    });
    until(a.cx(), "the MCP probe", |_| out.borrow().is_some());
    let probe = out.borrow_mut().take().unwrap().unwrap();
    assert!(probe.ok, "{probe:?}");
    let tools: Vec<_> = probe.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(tools, ["echo", "add"]);
}

fn index_of(a: &AgentRig, what: impl Fn(&AgentEntry) -> bool) -> usize {
    a.entries().iter().position(what).unwrap_or_else(|| panic!("no such entry in {:?}", a.entries()))
}

/// #244: replies render as Markdown with links to the project's files; tool output, thoughts and diffs fold and open;
/// the conversation follows streaming output and finds text.
#[gpui_kit::test]
fn the_conversation_renders_markdown_folds_tools_follows_and_finds(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\nsecond line\n"), ("src/main.rs", b"fn main() {}\n")], false);

    // Markdown, with `README.md:1` made a link that opens the file at that line.
    a.turn("markdown");
    let reply = index_of(&a, |e| matches!(e, AgentEntry::Agent { .. }));
    assert!(rig::shown(a.cx(), &format!("agent-entry-{reply}")));
    let markdown = a.update(|p, _, _| p.reply_markdown(reply)).unwrap();
    assert!(markdown.contains("[README.md:1](openidea-file:README.md:1)"), "{markdown}");
    assert!(markdown.contains("```rust\nfn main()"), "code fences stay as they are: {markdown}");
    a.update(|p, _, cx| p.open_link("openidea-file:README.md:2", cx));
    let ws = a.rig.ws.clone();
    let opened = move |cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).active().map(|v| {
                let v = v.read(cx);
                (v.path.file_name().unwrap().to_string_lossy().into_owned(), v.cursor(cx).line)
            })
        })
    };
    let probe = opened.clone();
    until(a.cx(), "README.md at line 2", |cx| probe(cx) == Some(("README.md".into(), 1)));

    // A tool call's output is folded until clicked; the diff row of an edit opens the file.
    a.send("Say hi");
    a.wait("the permission request", asking);
    click(a.cx(), "agent-permission-allow");
    a.settled("the tool call");
    let tool = index_of(&a, |e| matches!(e, AgentEntry::Tool { output: Some(_), .. }));
    let output = format!("agent-tool-output-{tool}");
    assert!(rig::shown(a.cx(), &output));
    assert!(!a.read(|p, _| p.expanded.iter().any(|(_, i)| *i == tool)));
    click(a.cx(), &output);
    assert!(a.read(|p, _| p.expanded.iter().any(|(_, i)| *i == tool)));
    a.turn("edit src/notes.txt changed");
    let edit = index_of(&a, |e| matches!(e, AgentEntry::Tool { kind, .. } if kind == "edit"));
    click(a.cx(), &format!("agent-diff-{edit}-0"));
    let probe = opened.clone();
    until(a.cx(), "notes.txt open", |cx| probe(cx).is_some_and(|(name, _)| name == "notes.txt"));

    // A thought shows one line until opened.
    a.turn("plan");
    let thought = index_of(&a, |e| matches!(e, AgentEntry::Thought { .. }));
    click(a.cx(), &format!("agent-thought-{thought}"));
    assert!(a.read(|p, _| p.expanded.iter().any(|(_, i)| *i == thought)));
    assert!(a.entries().iter().any(|e| matches!(e, AgentEntry::Plan { items, .. } if items.len() == 3)));

    // Keep the stream between ticks 10 and 11 while the test scrolls. A busy UI can
    // otherwise drain all thirty chunks in a single run_until_parked.
    let release = hold_turn(&a);
    a.send("stream 30");
    a.wait("streaming", |p| {
        p.selected
            .as_ref()
            .and_then(|id| p.entries.get(id))
            .is_some_and(|e| e.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text.contains("tick 10"))))
    });
    let scroller = a.read(|p, _| p.scroller().clone());
    rig::refresh(a.cx());
    assert!(scroller.read_with(&a.rig.cx, |s, _| s.is_following_tail()), "follows the stream");
    a.cx().update(|_, cx| {
        scroller.update(cx, |s, cx| {
            s.scroll_to_item(0, cx);
        })
    });
    rig::refresh(a.cx());
    assert!(scroller.read_with(&a.rig.cx, |s, _| s.is_scrolled_up()), "scrolled up");
    // It stays up while the stream goes on: the next ticks arrive and are drawn.
    let ticks = |p: &AgentPanel| {
        let entries = p.selected.as_ref().and_then(|id| p.entries.get(id));
        entries.map_or(0, |e| {
            e.iter()
                .map(|e| match e {
                    AgentEntry::Agent { text, .. } => text.matches("tick").count(),
                    _ => 0,
                })
                .sum::<usize>()
        })
    };
    let seen = a.read(|p, _| ticks(p));
    release();
    a.wait("the next tick", move |p| ticks(p) > seen);
    rig::refresh(a.cx());
    assert!(scroller.read_with(&a.rig.cx, |s, _| s.is_scrolled_up()), "scrolled up stays up while lines arrive");
    a.settled("the slow turn");

    // Find in the conversation steps through the entries that hold the text.
    let panel = a.panel.clone();
    a.cx().update(|window, cx| panel.update(cx, |p, cx| p.open_find(window, cx)));
    let input = a.read(|p, _| p.find.as_ref().unwrap().input.clone());
    a.cx().simulate_input("scripted");
    let matches = a.read(|p, _| p.find.as_ref().unwrap().matches.clone());
    assert_eq!(matches.len(), 1, "the one reply of the scripted agent: {matches:?}");
    a.cx().update(|window, cx| input.update(cx, |i, cx| i.set_value("", window, cx)));
    a.cx().simulate_input("Say");
    assert!(rig::shown(a.cx(), "agent-find-count"));
    a.cx().update(|_, cx| panel.update(cx, |p, cx| p.step_find(true, cx)));
    assert_eq!(a.read(|p, _| p.find.as_ref().unwrap().at), 0, "one match wraps to itself");
    // The conversation goes on while the bar is open: the matches follow it.
    let before = a.read(|p, _| p.find.as_ref().unwrap().matches.len());
    a.turn("echo Say more");
    let after = a.read(|p, _| p.find.as_ref().unwrap().matches.len());
    assert!(after > before, "the new message and its reply match too: {before} then {after}");
    a.cx().update(|window, cx| panel.update(cx, |p, cx| p.close_find(window, cx)));
    assert!(a.read(|p, _| p.find.is_none()));
}

/// A reply names a file that a later turn creates: once that turn ends, the name is a link.
#[gpui_kit::test]
fn a_file_created_after_a_reply_named_it_becomes_a_link(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("src/main.rs", b"fn main() {}\n")], false);
    a.turn("markdown");
    let reply = index_of(&a, |e| matches!(e, AgentEntry::Agent { .. }));
    let markdown = a.update(|p, _, _| p.reply_markdown(reply)).unwrap();
    assert!(!markdown.contains("openidea-file:README.md"), "no such file yet: {markdown}");
    std::fs::write(a.rig.project().join("README.md"), "# demo\n").unwrap();
    a.turn("plan");
    let markdown = a.update(|p, _, _| p.reply_markdown(reply)).unwrap();
    assert!(markdown.contains("[README.md:1](openidea-file:README.md:1)"), "{markdown}");
}

/// A reply that names a file outside the task folder gets no link to it, in the conversation nor in its Markdown.
#[gpui_kit::test]
fn a_file_outside_the_task_folder_is_no_link(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("src/main.rs", b"fn main() {}\n")], false);
    std::fs::write(a.rig.project().parent().unwrap().join("outside.txt"), "x\n").unwrap();
    a.turn("echo see ../outside.txt:1 and src/main.rs:1");
    let reply = index_of(&a, |e| matches!(e, AgentEntry::Agent { .. }));
    let markdown = a.update(|p, _, _| p.reply_markdown(reply)).unwrap();
    assert!(markdown.contains("[src/main.rs:1](openidea-file:src/main.rs:1)"), "{markdown}");
    assert!(!markdown.contains("openidea-file:../outside.txt"), "{markdown}");
}

fn listed(a: &mut AgentRig, task: &str) -> bool {
    rig::shown(a.cx(), &format!("agent-task-{task}"))
}

fn title(a: &AgentRig, task: &str) -> Option<String> {
    a.read(|p, _| p.task(task).map(|t| t.title.clone()))
}

/// #245: the task list filters, groups, and renames, forks, archives, unarchives and deletes tasks from a task's menu
/// and the keyboard.
#[gpui_kit::test]
fn the_task_list_filters_groups_and_changes_tasks(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.cx().update(|_, cx| ide_gpui::keymap::bind(cx));
    let first = a.new_task("echo alpha");
    let second = a.new_task("echo beta");
    a.update(|p, _, cx| p.select(None, cx));
    assert!(listed(&mut a, &first) && listed(&mut a, &second));
    assert!(rig::shown(a.cx(), "agent-group-ready"));

    // Search hides what doesn't match.
    let search = a.read(|p, _| p.search.clone());
    a.cx().update(|window, cx| search.update(cx, |s, cx| s.focus(window, cx)));
    let second_title = title(&a, &second).unwrap();
    a.cx().simulate_input(&second_title);
    assert!(!listed(&mut a, &first), "{second_title} hides the other task");
    assert!(listed(&mut a, &second));
    a.cx().update(|window, cx| search.update(cx, |s, cx| s.set_value("", window, cx)));
    assert!(listed(&mut a, &first));

    // Rename from the menu.
    let automatic = title(&a, &first).unwrap();
    rig::right_click(a.cx(), &format!("agent-task-{first}"));
    click(a.cx(), "agent-task-menu-1");
    a.answer(Some("Renamed task"), "Rename");
    a.wait("the new title", |p| p.task(&first).is_some_and(|t| t.title == "Renamed task"));
    // A blank name brings the automatic title back.
    rig::right_click(a.cx(), &format!("agent-task-{first}"));
    click(a.cx(), "agent-task-menu-1");
    a.answer(Some(" "), "Rename");
    a.wait("the automatic title", |p| p.task(&first).is_some_and(|t| t.title == automatic));
    rig::right_click(a.cx(), &format!("agent-task-{first}"));
    click(a.cx(), "agent-task-menu-1");
    a.answer(Some("Renamed task"), "Rename");
    a.wait("the name again", |p| p.task(&first).is_some_and(|t| t.title == "Renamed task"));

    // Fork: a new task with the conversation, shown.
    rig::right_click(a.cx(), &format!("agent-task-{first}"));
    click(a.cx(), "agent-task-menu-2");
    a.wait("the fork", |p| p.tasks.len() == 3 && p.selected.as_deref().is_some_and(|s| s != first));
    let fork = a.task().unwrap().id;
    a.update(|p, _, cx| p.select(None, cx));

    // Archive: the task moves to the folded Archived section; unarchive brings it back.
    rig::right_click(a.cx(), &format!("agent-task-{second}"));
    click(a.cx(), "agent-task-menu-4");
    a.wait("archived", |p| p.task(&second).is_some_and(|t| t.status == AgentStatus::Archived));
    assert!(!listed(&mut a, &second), "the Archived section starts folded");
    click(a.cx(), "agent-group-archived");
    assert!(listed(&mut a, &second));
    rig::right_click(a.cx(), &format!("agent-task-{second}"));
    click(a.cx(), "agent-task-menu-5");
    a.wait("unarchived", |p| p.task(&second).is_some_and(|t| t.status != AgentStatus::Archived));

    // The keyboard: Down walks the list, F2 renames, Delete asks and deletes.
    click(a.cx(), &format!("agent-task-{fork}"));
    a.update(|p, _, cx| p.select(None, cx));
    let order = a.read(|p, cx| p.listed(cx));
    let focus = a.read(|p, _| p.list_focus().clone());
    a.cx().update(|window, cx| window.focus(&focus, cx));
    a.cx().simulate_keystrokes("down");
    assert_eq!(a.read(|p, _| p.cursor.clone()), order.get(order.iter().position(|t| *t == fork).unwrap() + 1).cloned());
    let doomed = a.read(|p, _| p.cursor.clone()).unwrap();
    a.cx().simulate_keystrokes("delete");
    a.answer(None, "Delete");
    a.wait("deleted", |p| p.task(&doomed).is_none());
    assert!(!listed(&mut a, &doomed));
    a.cx().update(|window, cx| window.focus(&focus, cx));
    a.cx().simulate_keystrokes("up");
    let renamed = a.read(|p, _| p.cursor.clone()).unwrap();
    a.cx().simulate_keystrokes("f2");
    a.answer(Some("By keyboard"), "Rename");
    a.wait("the keyboard rename", |p| p.task(&renamed).is_some_and(|t| t.title == "By keyboard"));
}

/// #245: a turn that ends on a task nobody looks at raises a balloon and the badge; opening the task clears both. The
/// new-task shortcut puts the focus in the composer.
#[gpui_kit::test]
fn a_finished_task_out_of_sight_asks_for_attention(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.cx().update(|_, cx| ide_gpui::keymap::bind(cx));
    let task = a.new_task("echo shown");
    let overlay = a.rig.ws.read_with(&a.rig.cx, |w, _| w.overlay().clone());
    let balloons = |a: &AgentRig| {
        overlay.read_with(&a.rig.cx, |o, _| o.balloons().iter().map(|b| b.text.clone()).collect::<Vec<_>>())
    };
    let badge = |a: &AgentRig| a.rig.ws.read_with(&a.rig.cx, |w, cx| w.badge(ToolId::Agent, cx));
    assert!(balloons(&a).is_empty(), "a turn on the task on screen asks for nothing: {:?}", balloons(&a));
    a.wait("the shown reply read", |p| p.task(&task).is_some_and(|t| !t.unread));
    assert_eq!(badge(&a), None);

    // A slow turn, then the list is shown instead: its end is news.
    let release = hold_turn(&a);
    a.send("slow 5");
    a.wait("running", |p| p.task(&task).is_some_and(|t| t.status == AgentStatus::Running));
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "status-agents"), "the status bar counts the running task");
    a.update(|p, _, cx| p.select(None, cx));
    release();
    a.wait("the slow turn", |p| p.task(&task).is_some_and(|t| t.status == AgentStatus::Ready));
    let probe = overlay.clone();
    until(a.cx(), "the balloon", |cx| probe.read_with(cx, |o, _| !o.balloons().is_empty()));
    assert!(balloons(&a)[0].contains("finished"), "{:?}", balloons(&a));
    assert_eq!(badge(&a), Some("1".into()));
    assert!(rig::shown(a.cx(), &format!("agent-unread-{task}")));

    // The balloon's Open shows the task, which reads it.
    let id = overlay.read_with(&a.rig.cx, |o, _| o.balloons()[0].id);
    let open = overlay.update(&mut a.rig.cx, |o, _| o.take_action(id, 0)).unwrap();
    a.cx().update(|window, cx| open(window, cx));
    a.wait("read", |p| p.selected.as_deref() == Some(&task) && p.task(&task).is_some_and(|t| !t.unread));
    rig::refresh(a.cx());
    assert_eq!(badge(&a), None);

    // Cmd+Shift+I: a new task's composer, focused.
    a.cx().simulate_keystrokes("cmd-shift-i");
    assert_eq!(a.read(|p, _| p.selected.clone()), None);
    let composer = a.read(|p, _| p.composer().clone());
    assert!(a.cx().update(|window, cx| composer.read(cx).focus_handle(cx).is_focused(window)));
}

fn said(a: &AgentRig, what: &str) -> bool {
    a.replies().iter().any(|r| r.contains(what))
}

#[gpui_kit::test]
fn a_new_task_that_ends_before_it_is_shown_asks_for_nothing(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    let (release, gate) = futures::channel::oneshot::channel();
    a.update(|p, _, _| p.create_gate = Some(gate));
    a.type_text("echo quick");
    a.press_send();
    a.wait("the turn's end", |p| p.tasks.first().is_some_and(|t| t.status == AgentStatus::Ready && t.unread));
    a.rig.settle(std::time::Duration::from_millis(300));
    let overlay = a.rig.ws.read_with(&a.rig.cx, |w, _| w.overlay().clone());
    let balloons = |a: &AgentRig| {
        overlay.read_with(&a.rig.cx, |o, _| o.balloons().iter().map(|b| b.text.clone()).collect::<Vec<_>>())
    };
    assert_eq!(a.read(|p, _| p.selected.clone()), None, "the call has not returned yet");
    assert!(balloons(&a).is_empty(), "{:?}", balloons(&a));
    release.send(()).unwrap();
    a.wait("the task on screen", |p| p.selected.is_some());
    a.wait("the reply read", |p| p.tasks.first().is_some_and(|t| !t.unread));
    assert!(balloons(&a).is_empty(), "{:?}", balloons(&a));
}

#[gpui_kit::test]
fn a_late_file_search_does_not_reopen_completion_after_deleting_the_token(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.cx().update(|_, cx| ide_gpui::keymap::bind(cx));
    a.type_keys("@REA");
    a.wait("the file", |p| p.completion.as_ref().is_some_and(|c| c.items.iter().any(|i| i.label == "README.md")));
    let (ready, mut waiting) = futures::channel::oneshot::channel();
    let (release, gate) = futures::channel::oneshot::channel();
    a.update(|p, _, _| p.file_completion_gate = Some((ready, gate)));
    a.type_keys("D");
    a.rig.until("the held response", |_| waiting.try_recv().unwrap().is_some());
    a.cx().simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a backspace" } else { "ctrl-a backspace" });
    assert_eq!(a.composer_text(), "");
    assert!(a.read(|p, _| p.completion.is_none()));
    release.send(()).unwrap();
    a.cx().run_until_parked();
    assert!(a.read(|p, _| p.completion.is_none()));
}

/// `@` typed while the project is still being scanned lists the file once the scan is over, unless it was closed.
#[gpui_kit::test]
fn a_file_found_by_a_later_scan_appears_in_the_open_completion(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.cx().update(|_, cx| ide_gpui::keymap::bind(cx));
    let backend = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    let index = backend.host.project(&backend.window).unwrap().index.clone();
    let scan = |hidden: bool| {
        index.set_scope(Vec::new(), if hidden { vec!["**/README.md".into()] } else { Vec::new() });
        assert!(index.wait_idle(std::time::Duration::from_secs(20)));
        assert_eq!(index.files_named("README.md").is_empty(), hidden);
    };
    for closed in [false, true] {
        scan(true);
        a.rig.settle(std::time::Duration::from_millis(300));
        a.type_keys("@REA");
        a.rig.settle(std::time::Duration::from_millis(300));
        assert!(a.read(|p, _| p.completion.is_none()), "the file is not known yet");
        if closed {
            a.update(|p, _, cx| p.cancel_completion(cx));
        }
        scan(false);
        if closed {
            a.rig.settle(std::time::Duration::from_millis(300));
            assert!(a.read(|p, _| p.completion.is_none()), "a closed list stays closed");
        } else {
            a.wait("the file", |p| p.completion.as_ref().is_some_and(|c| c.items[0].label == "README.md"));
            a.cx().simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a backspace" } else { "ctrl-a backspace" });
        }
    }
}

/// #247: `/` and `@` complete in the composer; the session's model and effort change through the agent; `!` runs a
/// command in the task; a message sent during a turn is queued, and Remove / Send Now act on it; Up recalls.
#[gpui_kit::test]
fn the_composer_completes_sets_the_session_runs_commands_and_queues(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.cx().update(|_, cx| ide_gpui::keymap::bind(cx));
    a.new_task("echo start");

    // `/` lists the agent's commands; Enter puts the highlighted one in.
    a.type_keys("/ex");
    a.wait("the commands", |p| p.completion.as_ref().is_some_and(|c| c.items.iter().any(|i| i.label == "/explain")));
    assert!(rig::shown(a.cx(), "agent-completion-0"));
    a.cx().simulate_keystrokes("enter");
    assert_eq!(a.composer_text(), "/explain ");
    assert!(a.read(|p, _| p.completion.is_none()));

    // `@READ` completes README.md as a chip, and the prompt sends it as a file.
    a.type_text("");
    a.type_keys("echo see @READ");
    a.wait("the files", |p| p.completion.as_ref().is_some_and(|c| c.items.iter().any(|i| i.label == "README.md")));
    click(a.cx(), "agent-completion-0");
    assert_eq!(a.composer_text(), "echo see @README.md ");
    assert!(rig::shown(a.cx(), "agent-chip-0"));
    a.turn_typed("the mention");
    assert!(said(&a, "You said: see @README.md (files: "), "{:?}", a.replies());
    assert!(a.replies().last().unwrap().contains("README.md"));

    // Model and effort: the picker sets the option on the agent's session and shows the new value.
    click(a.cx(), "agent-config-model");
    click(a.cx(), "agent-config-value-smart");
    a.wait("the model", |p| {
        p.selected_task()
            .is_some_and(|t| t.config.iter().any(|o| o.id == "model" && o.current.as_deref() == Some("smart")))
    });
    // The picker shows the choice before the agent has it.
    let log = a.log.clone();
    a.wait("the option at the agent", |_| {
        std::fs::read_to_string(&log).unwrap_or_default().contains("session/set_config_option")
    });
    let set = a.received("session/set_config_option");
    assert_eq!(set.last().unwrap()["params"]["value"], "smart", "{set:?}");
    assert!(rig::shown(a.cx(), "agent-config-model"));
    // The settings that depend on the model come back with the agent's answer.
    a.wait("the model's settings", |p| p.config_options().iter().any(|o| o.id == "ultracode"));
    // A switch flips in place.
    click(a.cx(), "agent-config-ultracode");
    a.wait("the switch", |p| {
        p.selected_task()
            .is_some_and(|t| t.config.iter().any(|o| o.id == "ultracode" && o.current.as_deref() == Some("true")))
    });
    // Shown before the agent has it, as the model above.
    let log = a.log.clone();
    a.wait("the switch at the agent", |_| {
        let sent = std::fs::read_to_string(&log).unwrap_or_default();
        sent.lines().any(|l| l.contains("session/set_config_option") && l.contains("ultracode"))
    });
    assert_eq!(a.received("session/set_config_option").last().unwrap()["params"]["value"], true);
    a.type_keys("");
    a.cx().simulate_keystrokes("alt-t");
    a.wait("the effort", |p| {
        p.selected_task()
            .is_some_and(|t| t.config.iter().any(|o| o.id == "effort" && o.current.as_deref() == Some("high")))
    });

    // `!echo hi` runs in the task's folder and its output shows in the conversation.
    let before = a.entries().len();
    a.send("!echo hi");
    a.wait("the command's output", |p| {
        p.selected_task().is_some()
            && p.shell.is_empty()
            && p.entries.get(p.selected.as_deref().unwrap()).is_some_and(|e| {
                e.len() > before
                    && e[before..]
                        .iter()
                        .any(|e| ide_gpui::agent::timeline::searchable(e).iter().any(|t| t.contains("hi")))
            })
    });

    // A message sent during a slow turn waits in the queue: Remove takes it out, Send Now sends it.
    let release = hold_turn(&a);
    a.send("slow 30");
    a.wait("the slow turn", |p| p.selected_task().is_some_and(|t| t.status == AgentStatus::Running));
    a.send("echo dropped");
    a.wait("queued", |p| p.selected_task().is_some_and(|t| t.queue.len() == 1));
    click(a.cx(), "agent-queued-remove-0");
    a.wait("unqueued", |p| p.selected_task().is_some_and(|t| t.queue.is_empty()));
    a.send("echo later");
    a.wait("queued again", |p| p.selected_task().is_some_and(|t| t.queue.len() == 1));
    click(a.cx(), "agent-queued-now-0");
    a.wait("sent now", |p| {
        p.selected
            .as_ref()
            .and_then(|id| p.entries.get(id))
            .is_some_and(|e| replies(e).iter().any(|r| r.contains("You said: later")))
    });
    release();
    a.settled("the queued message");
    assert!(!said(&a, "dropped"));

    // Up in the empty composer recalls the last message, then the one before.
    a.type_text("");
    a.type_keys("");
    a.cx().simulate_keystrokes("up");
    assert_eq!(a.composer_text(), "echo later");
    a.cx().simulate_keystrokes("up");
    assert_eq!(a.composer_text(), "echo dropped");
}

/// The model picker of an agent that takes any model uses a typed ID, finds it again, and keeps it until removed.
#[gpui_kit::test]
fn a_model_the_agent_does_not_list_is_typed_in(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    // Claude Code takes any model, and needs no CLI for a new task's settings.
    a.update(|p, _, cx| {
        assert!(p.providers.iter().any(|p| p.id == "claude" && p.accepts_any_model));
        p.provider = Some("claude".into());
        p.load_catalog(cx);
        cx.notify();
    });
    // Where its CLI is installed, a first answer is followed by the settings the CLI lists, which move the buttons.
    a.wait("the settings of Claude Code", |p| {
        p.catalog.as_ref().is_some_and(|c| c.provider == "claude" && !c.refreshing)
    });
    let model = |a: &rig::AgentRig| a.read(|p, _| p.new_config.get("model").cloned()).unwrap_or_default();
    let kept =
        |p: &ide_gpui::agent::AgentPanel| p.display.custom_models.values().flatten().cloned().collect::<Vec<_>>();
    // An installed Claude Code can report its own settings meanwhile, which move the button and lengthen the list.
    let open = |a: &mut AgentRig| a.click_until("agent-config-model", "the model picker", |p, _| p.picker.is_some());
    open(&mut a);
    a.cx().simulate_input("relay/glm-6");
    click(a.cx(), "agent-model-use");
    assert_eq!(model(&a), "relay/glm-6");
    assert!(!rig::shown(a.cx(), "agent-model-search"));
    a.wait("the setting", |p| kept(p) == ["relay/glm-6"]);

    // Enter uses the ID as typed when nothing matches, else the first match.
    open(&mut a);
    a.cx().simulate_input("other-model");
    a.cx().simulate_keystrokes("enter");
    assert_eq!(model(&a), "other-model");
    a.wait("both settings", |p| kept(p) == ["relay/glm-6", "other-model"]);
    open(&mut a);
    a.cx().simulate_input("GLM");
    assert!(rig::shown(a.cx(), "agent-config-value-relay/glm-6"));
    assert!(!rig::shown(a.cx(), "agent-config-value-other-model"));
    a.cx().simulate_keystrokes("enter");
    assert_eq!(model(&a), "relay/glm-6");

    // The one in use stays; another can go.
    open(&mut a);
    assert!(!rig::shown(a.cx(), "agent-model-remove-relay/glm-6"));
    a.cx().simulate_input("other");
    a.click_until("agent-model-remove-other-model", "one model less", |p, _| kept(p) == ["relay/glm-6"]);
    a.wait("forgotten", |p| kept(p) == ["relay/glm-6"]);
    a.cx().simulate_keystrokes("escape");
    assert!(a.read(|p, _| p.picker.is_none()));
}

/// Display settings changed in quick succession are saved in that order, so the last choice stays.
#[gpui_kit::test]
fn quick_display_changes_keep_the_last_one(cx: &mut TestAppContext) {
    use ide_core::settings::ThinkingDisplay;
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    let backend = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    let stored = || backend.host.global_settings.effective().agents.thinking;
    let choices = [ThinkingDisplay::Auto, ThinkingDisplay::Expanded, ThinkingDisplay::Collapsed];
    for last in [2, 0, 1] {
        a.update(|p, _, cx| {
            for n in 0..40 {
                p.view_command(10 + (last + 1 + n % 2) % 3, cx);
            }
            p.view_command(10 + last, cx);
        });
        until(a.cx(), "the last choice", |_| stored() == choices[last]);
        // An overtaken save would land about now.
        std::thread::sleep(std::time::Duration::from_millis(300));
        a.cx().run_until_parked();
        assert_eq!(stored(), choices[last]);
        a.wait("the last choice shown", |p| p.display.thinking == choices[last]);
    }
}

/// A message handed to an agent that takes it only at its next step stays above the composer until then.
#[gpui_kit::test]
fn a_steered_message_waits_until_the_agent_takes_it(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.new_task("echo start");
    let release = hold_turn(&a);
    a.send("slow 8");
    a.wait("the slow turn", |p| p.selected_task().is_some_and(|t| t.status == AgentStatus::Running));
    a.send("wait for it");
    a.wait("queued", |p| p.selected_task().is_some_and(|t| t.queue.len() == 1));
    assert!(!rig::shown(a.cx(), "agent-queued-waiting-0"));
    click(a.cx(), "agent-queued-now-0");
    a.wait("waiting", |p| p.selected_task().is_some_and(|t| t.queue.is_empty() && t.steering.len() == 1));
    assert!(rig::shown(a.cx(), "agent-queued-waiting-0"));
    assert!(!rig::shown(a.cx(), "agent-queued-remove-0"));
    let steered = |p: &ide_gpui::agent::AgentPanel| {
        p.selected.as_ref().and_then(|id| p.entries.get(id)).is_some_and(|e| {
            e.iter().any(|e| matches!(e, AgentEntry::User { text, steered: true, .. } if text == "wait for it"))
        })
    };
    assert!(!a.read(|p, _| steered(p)));
    release();
    a.wait("taken", steered);
    a.settled("the turn");
    assert!(!rig::shown(a.cx(), "agent-queued-0"));
}

/// #247: a Worktree task works in a new `agent/…` worktree started from the chosen branch.
#[gpui_kit::test]
fn a_worktree_task_starts_from_the_chosen_branch(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], true);
    let project = a.rig.project();
    let git = |args: &[&str]| {
        common::git_cli(&project, args);
    };
    git(&["branch", "feature"]);
    a.click_until("agent-isolation", "a worktree task", |p, _| p.isolation == ide_agent::Isolation::Worktree);
    a.wait("the branches", |p| p.branches.as_ref().is_some_and(|b| b.len() == 2));
    // Late settings of the agent can still re-flow the wrapping row under the pointer.
    a.click_until("agent-base", "the branch picker", |p, _| p.picker == Some(ide_gpui::agent::Picker::Branch));
    a.click_until("agent-branch-feature", "the base branch", |p, _| p.base.as_deref() == Some("feature"));
    a.turn("echo in a worktree");
    let task = a.task().unwrap();
    assert_eq!(task.isolation, ide_agent::Isolation::Worktree);
    assert!(task.branch.as_deref().is_some_and(|b| b.starts_with("agent/")), "{:?}", task.branch);
    assert_ne!(task.cwd.0, project);
    assert!(task.cwd.0.join("README.md").exists());
    assert_eq!(task.base.as_deref(), Some("feature"));

    // Deleting the task warns about files outside the agent's own edits, including untracked files.
    let readme = task.cwd.0.join("README.md");
    let notes = task.cwd.0.join("local notes.txt");
    std::fs::write(&readme, "unsaved work").unwrap();
    std::fs::write(&notes, "local notes").unwrap();
    let overlay = a.rig.ws.read_with(&a.rig.cx, |w, _| w.overlay().clone());
    a.update(|p, window, cx| p.delete(&task.id, window, cx));
    a.rig.until("the worktree preview", |cx| overlay.read_with(cx, |o, _| o.title() == Some("Delete Agent Task")));
    let body = overlay.read_with(&a.rig.cx, |o, _| o.body().unwrap().to_owned());
    assert!(body.contains("README.md") && body.contains("local notes.txt"), "{body}");
    a.answer(None, "Delete");
    a.wait("task deleted", |p| p.task(&task.id).is_none());
    assert_eq!(std::fs::read_to_string(readme).unwrap(), "unsaved work");
    assert_eq!(std::fs::read_to_string(notes).unwrap(), "local notes");
}

/// Files, images and deferred picker results belong to the task that requested them.
#[gpui_kit::test]
fn the_composer_draft_and_its_references_stay_with_their_task(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    let first = a.new_task("echo one");
    let second = a.new_task("echo two");
    a.update(|p, _, cx| p.select(Some(first.clone()), cx));
    a.cx().run_until_parked();
    a.type_text("draft for one");
    let readme = a.rig.project().join("README.md");
    let image = a.rig.project().join("one.png");
    std::fs::write(&image, [1u8, 2, 3]).unwrap();
    click(a.cx(), "agent-attach");
    a.cx().simulate_path_prompt_response(|options| {
        assert!(options.files && options.multiple);
        assert!(options.directories, "the test platform picks files and folders together");
        Some(vec![readme.clone(), image.clone()])
    });
    a.wait("the first attachment", |p| p.images.len() == 1 && p.files.len() == 1);

    // A second chooser returns after the user has moved to a different task.
    click(a.cx(), "agent-attach");
    a.update(|p, _, cx| p.select(Some(second.clone()), cx));
    a.cx().simulate_path_prompt_response(|_| Some(vec![image]));
    a.cx().run_until_parked();
    assert_eq!(a.composer_text(), "");
    assert!(a.read(|p, _| p.files.is_empty() && p.images.is_empty()), "the other task gets no attachments");
    a.turn("echo second only");
    let sent = a.received("session/prompt");
    let blocks = sent.last().unwrap()["params"]["prompt"].as_array().unwrap();
    assert!(!blocks.iter().any(|b| b["type"] == "image"));

    a.update(|p, _, cx| p.select(None, cx));
    a.cx().run_until_parked();
    assert_eq!(a.composer_text(), "");
    assert!(a.read(|p, _| p.files.is_empty() && p.images.is_empty()));
    a.type_text("draft for a new task");
    {
        let folder = a.rig.project();
        click(a.cx(), "agent-attach");
        a.cx().simulate_path_prompt_response(|options| {
            assert!(options.directories && options.files);
            Some(vec![folder])
        });
        a.wait("the new task's folder", |p| p.files.len() == 1);
    }
    a.update(|p, _, cx| p.select(Some(first.clone()), cx));
    a.cx().run_until_parked();
    assert_eq!(a.composer_text(), "draft for one");
    assert_eq!(a.read(|p, _| p.files.clone()), [readme]);
    assert_eq!(a.read(|p, _| p.images.iter().map(|i| i.data.clone()).collect::<Vec<_>>()), ["AQID"]);
    a.update(|p, _, cx| p.select(None, cx));
    a.cx().run_until_parked();
    assert_eq!(a.composer_text(), "draft for a new task");
    assert!(a.read(|p, _| p.images.is_empty()));
    assert_eq!(a.read(|p, _| p.files.clone()), [a.rig.project()]);
}

/// Whether one chooser takes files and folders together is the platform's answer, not the OS name's.
#[gpui_kit::test]
fn attach_offers_folders_in_its_own_chooser_only_where_the_platform_cannot_mix_them(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    assert!(a.cx().update(|_, cx| cx.can_select_mixed_files_and_dirs()));
    a.cx().update(|window, _| window.refresh());
    a.cx().run_until_parked();
    assert!(a.cx().debug_bounds("agent-attach").is_some());
    assert!(a.cx().debug_bounds("agent-attach-folder").is_none(), "Attach\u{2026} already picks folders");
    let folder = a.rig.project();
    click(a.cx(), "agent-attach");
    a.cx().simulate_path_prompt_response(|options| {
        assert!(options.files && options.directories);
        Some(vec![folder.clone()])
    });
    a.wait("the folder", |p| p.files == [folder.clone()]);
}

#[gpui_kit::test]
fn where_one_chooser_cannot_pick_both_folders_have_their_own(cx: &mut TestAppContext) {
    cx.set_can_select_mixed_files_and_dirs(false);
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.cx().update(|window, _| window.refresh());
    a.cx().run_until_parked();
    assert!(a.cx().debug_bounds("agent-attach-folder").is_some(), "Folder\u{2026} picks folders");
    let (folder, file) = (a.rig.project(), a.rig.project().join("README.md"));
    click(a.cx(), "agent-attach");
    a.cx().simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories, "Attach\u{2026} asks for files");
        Some(vec![file.clone()])
    });
    a.wait("the file", |p| p.files == [file.clone()]);
    click(a.cx(), "agent-attach-folder");
    a.cx().simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files, "Folder\u{2026} asks for folders");
        Some(vec![folder.clone()])
    });
    a.wait("the folder", |p| p.files == [file.clone(), folder.clone()]);
}

#[gpui_kit::test]
fn a_failed_new_task_restores_its_draft_after_the_agent_was_changed(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], true);
    let image = a.rig.project().join("draft.png");
    std::fs::write(&image, [1u8, 2, 3]).unwrap();
    a.type_text("private draft");
    a.update(|p, window, cx| {
        p.isolation = ide_agent::Isolation::Worktree;
        p.base = Some("no-such-branch".into());
        p.attach_paths(vec![image], cx);
        p.send(window, cx);
        p.provider = Some("another-agent".into());
    });
    let panel = a.panel.clone();
    // The made-up agent's model catalog fails on its own, maybe first: only the failed creation gives the image back.
    until(a.cx(), "the draft back", |cx| panel.read_with(cx, |p, _| !p.images.is_empty()));
    assert_eq!(a.composer_text(), "private draft");
    assert_eq!(a.read(|p, _| p.images.len()), 1);
}

#[gpui_kit::test]
fn a_failed_new_task_restores_its_image_only_to_its_own_draft(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], true);
    let existing = a.new_task("echo existing");
    let image = a.rig.project().join("draft.png");
    std::fs::write(&image, [1u8, 2, 3]).unwrap();
    a.update(|p, _, cx| p.select(None, cx));
    a.cx().run_until_parked();
    a.type_text("private draft");
    a.update(|p, window, cx| {
        p.isolation = ide_agent::Isolation::Worktree;
        p.base = Some("no-such-branch".into());
        p.attach_paths(vec![image], cx);
        p.send(window, cx);
        p.select(Some(existing), cx);
    });
    let panel = a.panel.clone();
    until(a.cx(), "failed creation", |cx| panel.read_with(cx, |p, _| p.error.is_some()));
    assert_eq!(a.composer_text(), "");
    assert!(a.read(|p, _| p.images.is_empty()));
    a.update(|p, _, cx| p.select(None, cx));
    a.cx().run_until_parked();
    assert_eq!(a.composer_text(), "private draft");
    assert_eq!(a.read(|p, _| p.images.len()), 1);
    a.update(|p, window, cx| p.send(window, cx));
    until(a.cx(), "failed retry", |cx| panel.read_with(cx, |p, _| p.error.is_some()));
    assert_eq!(a.composer_text(), "private draft");
    assert_eq!(a.read(|p, _| p.images.len()), 1);
}

/// A new task that fails to start leaves the settings chosen for it: the retry gets them.
#[gpui_kit::test]
fn a_failed_task_creation_keeps_the_next_tasks_settings(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], true);
    let off = std::collections::BTreeMap::from([("fake".to_owned(), false)]);
    a.update(|p, _, cx| {
        p.set_session_mcp(off.clone(), cx);
        p.isolation = ide_agent::Isolation::Worktree;
        p.base = Some("no-such-branch".into());
    });
    a.send("!echo hi");
    let panel = a.panel.clone();
    until(a.cx(), "the failed creation", |cx| panel.read_with(cx, |p, _| p.error.is_some()));
    assert!(a.read(|p, _| p.selected_task().is_none()));
    assert_eq!(a.read(|p, _| p.mcp_overrides()), off, "the MCP choice is still the next task's");
}

/// The index of the first unanswered question or form in the shown task.
fn open_ask(a: &AgentRig) -> Option<usize> {
    a.entries().iter().position(|e| match e {
        AgentEntry::Permission { questions, form, chosen: None, .. } => !questions.is_empty() || form.is_some(),
        AgentEntry::Question { chosen: None, .. } => true,
        _ => false,
    })
}

fn wait_ask(a: &mut AgentRig, what: &str) -> usize {
    a.wait(what, |p| {
        p.selected.as_ref().and_then(|id| p.entries.get(id)).is_some_and(|e| {
            e.iter().any(|e| match e {
                AgentEntry::Permission { questions, form, chosen: None, .. } => !questions.is_empty() || form.is_some(),
                AgentEntry::Question { chosen: None, .. } => true,
                _ => false,
            })
        })
    });
    rig::refresh(a.cx());
    open_ask(a).unwrap()
}

/// #248: the agent's questions are answered by picking options (with the mouse or number keys and Enter) or skipped;
/// a non-blocking question is answered while the turn runs; a form is filled in and submitted, or declined.
#[gpui_kit::test]
fn questions_and_forms_are_answered_in_the_conversation(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.cx().update(|_, cx| ide_gpui::keymap::bind(cx));

    // AskUserQuestion: Blue is clicked, then 1 picks Red instead and Enter submits; the agent names the answer.
    a.send("ask");
    let i = wait_ask(&mut a, "the question");
    assert!(rig::shown(a.cx(), &format!("agent-question-{i}-0-1")));
    click(a.cx(), &format!("agent-question-{i}-0-1"));
    a.cx().simulate_keystrokes("1 enter");
    a.settled("the answered question");
    assert!(said(&a, "Red"), "{:?}", a.replies());
    assert!(!said(&a, "Blue"), "{:?}", a.replies());
    let answered = a.entries()[i].clone();
    assert!(matches!(answered, AgentEntry::Permission { chosen: Some(_), .. }), "{answered:?}");

    // Other takes an answer of several lines: digits and Enter are part of it, the chat's send key submits.
    a.send("ask");
    let i = wait_ask(&mut a, "the question to answer freely");
    click(a.cx(), &format!("agent-question-{i}-0-other"));
    a.cx().simulate_input("1 green");
    a.cx().simulate_keystrokes("enter");
    a.cx().simulate_input("2 grey");
    assert!(matches!(&a.entries()[i], AgentEntry::Permission { chosen: None, .. }), "{:?}", a.entries()[i]);
    a.cx().simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-enter" } else { "ctrl-enter" });
    a.settled("the free answer");
    assert!(said(&a, "1 green\\n2 grey"), "{:?}", a.replies());

    // Skip answers without a choice.
    a.send("ask");
    let i = wait_ask(&mut a, "the second question");
    click(a.cx(), &format!("agent-question-skip-{i}"));
    a.settled("the skipped question");
    assert!(said(&a, "reject"), "{:?}", a.replies());

    // A non-blocking question is answered while the turn runs, and the agent gets the answer.
    let release = hold_turn(&a);
    a.send("async 80");
    let i = wait_ask(&mut a, "the async question");
    assert_eq!(a.status(), Some(AgentStatus::Running));
    click(a.cx(), &format!("agent-question-{i}-0-1"));
    click(a.cx(), &format!("agent-question-submit-{i}"));
    a.wait("the answer", |p| {
        p.selected
            .as_ref()
            .and_then(|id| p.entries.get(id))
            .is_some_and(|e| replies(e).iter().any(|r| r.contains("Answer:") && r.contains("Blue")))
    });
    assert_eq!(a.status(), Some(AgentStatus::Running), "answered while the turn runs");
    release();
    a.settled("the async turn");

    // Skip marks it Skipped.
    let release = hold_turn(&a);
    a.send("async 20");
    let i = wait_ask(&mut a, "the second async question");
    click(a.cx(), &format!("agent-question-skip-{i}"));
    a.wait("skipped", |p| {
        p.selected
            .as_ref()
            .and_then(|id| p.entries.get(id))
            .and_then(|e| e.get(i))
            .is_some_and(|e| matches!(e, AgentEntry::Question { chosen: Some(c), .. } if c == "Skipped"))
    });
    release();
    a.settled("the second async turn");

    // A form: Submit waits for the required name; the answers reach the agent.
    a.send("form");
    let i = wait_ask(&mut a, "the form");
    click(a.cx(), &format!("agent-form-submit-{i}"));
    assert_eq!(open_ask(&a), Some(i), "a required field is empty");
    click(a.cx(), &format!("agent-form-{i}-0"));
    a.cx().simulate_input("demo");
    click(a.cx(), &format!("agent-form-{i}-1-large"));
    click(a.cx(), &format!("agent-form-submit-{i}"));
    a.settled("the submitted form");
    let form = a.replies().into_iter().rfind(|r| r.contains("Form:")).unwrap();
    assert!(form.contains("accept") && form.contains("demo") && form.contains("large"), "{form}");

    // Decline answers `decline`.
    a.send("form");
    let i = wait_ask(&mut a, "the second form");
    click(a.cx(), &format!("agent-form-decline-{i}"));
    a.settled("the declined form");
    let form = a.replies().into_iter().rfind(|r| r.contains("Form:")).unwrap();
    assert!(form.contains("decline"), "{form}");
}

fn reply_index(a: &AgentRig, text: &str) -> usize {
    a.entries().iter().position(|e| matches!(e, AgentEntry::Agent { text: t, .. } if t.contains(text))).unwrap()
}

fn user_texts(a: &AgentRig) -> Vec<String> {
    a.entries()
        .iter()
        .filter_map(|e| match e {
            AgentEntry::User { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// #249: a reply is copied as Markdown, quoted into the composer, regenerated and forked from; a sent message is
/// rolled back to from its context menu, which puts it back in the composer.
#[gpui_kit::test]
fn replies_are_copied_quoted_regenerated_forked_and_rolled_back(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    let task = a.new_task("echo one");
    a.turn("echo two");
    assert_eq!(user_texts(&a), ["echo one", "echo two"]);

    // An earlier reply offers Copy, Quote and Fork; only the latest one can be regenerated.
    let first = reply_index(&a, "You said: one");
    rig::hover(a.cx(), &format!("agent-entry-{first}"));
    assert!(rig::shown(a.cx(), &format!("agent-fork-{first}")));
    assert!(!rig::shown(a.cx(), &format!("agent-regenerate-{first}")));
    click(a.cx(), &format!("agent-copy-{first}"));
    let copied = a.cx().read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("You said: one"));
    rig::hover(a.cx(), &format!("agent-entry-{first}"));
    click(a.cx(), &format!("agent-quote-{first}"));
    assert_eq!(a.composer_text(), "> You said: one\n\n");
    a.type_text("");

    // Regenerate drops the latest turn and sends its message again.
    let prompts = a.received("session/prompt").len();
    let latest = reply_index(&a, "You said: two");
    rig::hover(a.cx(), &format!("agent-entry-{latest}"));
    click(a.cx(), &format!("agent-regenerate-{latest}"));
    // The message sent again is a new entry: its turn has ended once it has an end time.
    let sent = |e: &[AgentEntry]| {
        e.iter()
            .filter_map(|e| match e {
                AgentEntry::User { sent_ms, done_ms, .. } => Some((*sent_ms, *done_ms)),
                _ => None,
            })
            .nth(1)
    };
    let before = sent(&a.entries()).and_then(|(s, _)| s);
    a.answer(None, "Roll Back");
    a.wait("the message sent again and answered", |p| {
        p.entries.get(&task).and_then(|e| sent(e)).is_some_and(|(s, done)| s != before && done.is_some())
    });
    assert!(a.received("session/prompt").len() > prompts);
    a.settled("the regenerated turn");
    assert!(said(&a, "You said: two"), "{:?}", a.replies());
    assert_eq!(a.received("_openidea/rollback").len(), 1);
    assert_eq!(user_texts(&a), ["echo one", "echo two"]);

    // Fork from the first reply: a new task with the conversation up to there.
    let first = reply_index(&a, "You said: one");
    rig::hover(a.cx(), &format!("agent-entry-{first}"));
    click(a.cx(), &format!("agent-fork-{first}"));
    a.wait("the fork", |p| p.selected.as_deref().is_some_and(|s| s != task));
    a.wait("the forked conversation", |p| {
        p.selected.as_ref().and_then(|id| p.entries.get(id)).is_some_and(|e| !e.is_empty())
    });
    assert_eq!(user_texts(&a), ["echo one"]);

    // Roll Back to Here on the second message, from its context menu: it returns to the composer.
    a.update(|p, _, cx| p.select(Some(task.clone()), cx));
    a.wait("the task's conversation", |p| p.entries.get(&task).is_some_and(|e| e.len() > 2));
    let second = a.entries().iter().rposition(|e| matches!(e, AgentEntry::User { .. })).unwrap();
    rig::right_click(a.cx(), &format!("agent-entry-{second}"));
    click(a.cx(), "agent-message-menu-4");
    a.answer(None, "Roll Back");
    a.wait("the rolled-back turn", |p| {
        p.entries.get(&task).is_some_and(|e| e.iter().filter(|e| matches!(e, AgentEntry::User { .. })).count() == 1)
    });
    assert_eq!(user_texts(&a), ["echo one"]);
    let composer = a.read(|p, _| p.composer().clone());
    until(a.cx(), "the message back in the composer", |cx| composer.read_with(cx, |c, _| c.value() == "echo two"));
}

/// #250: a running turn shows its elapsed time and the agent's API retry; the context meter fills from the agent's
/// usage and opens its breakdown; the account's usage limits show; a background task is listed and stopped.
#[gpui_kit::test]
fn the_working_row_meters_limits_and_background_tasks_show_what_the_agent_does(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    let task = a.new_task("echo hi");

    // A slow turn counts up its seconds.
    let release = hold_turn(&a);
    a.send("slow 40");
    a.wait("the working row", |p| p.working_text().is_some_and(|t| t.starts_with("Working")));
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-working"));
    let seconds = |a: &AgentRig| {
        a.read(|p, _| p.working_text())
            .and_then(|t| t.rsplit(' ').next().and_then(|s| s.strip_suffix('s')?.parse::<u32>().ok()))
    };
    a.wait("a second of work", |p| p.working_text().is_some_and(|t| t.ends_with("1s")));
    let first = seconds(&a).unwrap();
    a.wait("more seconds", |p| p.working_text().is_some_and(|t| t.ends_with("2s") || t.ends_with("3s")));
    assert!(seconds(&a).unwrap() > first);
    // Quiet for a minute, it says when the last news came; the next one takes that away.
    a.update(|p, _, _| {
        let long_ago = p.news[&task] - 90_000.;
        p.news.insert(task.clone(), long_ago);
        for entry in p.entries.get_mut(&task).unwrap().iter_mut().rev() {
            match entry {
                AgentEntry::User { .. } => break,
                AgentEntry::Agent { sent_ms, .. } => *sent_ms = Some(long_ago),
                _ => {}
            }
        }
    });
    assert!(a.read(|p, _| p.working_text()).unwrap().ends_with("\u{b7} Updated 1m ago"));
    // A step long after the one before it has the time between them.
    let last = a.entries().len() - 1;
    a.update(|p, _, cx| {
        let entries = p.entries.get_mut(&task).unwrap();
        let Some(AgentEntry::Agent { sent_ms, .. }) = entries.last_mut() else { panic!("{entries:?}") };
        *sent_ms = sent_ms.map(|ms| ms + 3_600_000.);
        cx.notify();
    });
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), &format!("agent-time-{last}")));
    release();
    a.settled("the slow turn");
    assert_eq!(a.read(|p, _| p.working_text()), None);

    // A retry says so until the agent's next output.
    a.send("retry 3");
    a.wait("the retry", |p| p.working_text().is_some_and(|t| t.contains("retrying in") && t.contains("attempt 2/5")));
    a.settled("the recovered turn");

    // The context meter and cost fill from `usage_update`; a click shows the breakdown.
    a.turn("usage");
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-context") && rig::shown(a.cx(), "agent-cost"));
    assert_eq!(a.task().unwrap().usage.map(|u| (u.used, u.size)), Some((150_000, 200_000)));
    click(a.cx(), "agent-context");
    a.wait("the breakdown", |p| matches!(p.context, Some(ide_gpui::agent::status::ContextDetails::Loaded(_))));
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-context-System prompt") && rig::shown(a.cx(), "agent-context-Messages"));
    assert!(!rig::shown(a.cx(), "agent-context-Free space"));
    click(a.cx(), "agent-context");
    assert!(a.read(|p, _| p.context.is_none()));

    // The account's limits show beside it.
    a.turn("limits");
    a.wait("the limits", |p| p.limits.values().any(|l| l.len() == 2));
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-limit-five_hour") && rig::shown(a.cx(), "agent-limit-seven_day"));

    // A background task is listed and stopped.
    a.turn("background");
    a.wait("the background task", |p| p.task(&task).is_some_and(|t| t.background.len() == 1));
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-background"));
    click(a.cx(), "agent-background-stop-bg1");
    a.wait("the stopped task", |p| p.task(&task).is_some_and(|t| t.background.is_empty()));
    assert_eq!(a.received("_openidea/stop_task").len(), 1);
    rig::refresh(a.cx());
    assert!(!rig::shown(a.cx(), "agent-background"));
}

/// A plan and a compaction are one line each: the plan opens to its goal and steps, a failed compaction to its reason.
#[gpui_kit::test]
fn plans_and_compactions_are_rows_that_open(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.turn("plan Ship the goal view");
    let plan = index_of(&a, |e| matches!(e, AgentEntry::Plan { .. }));
    assert!(
        matches!(&a.entries()[plan], AgentEntry::Plan { explanation: Some(g), .. } if g == "Ship the goal view"),
        "{:?}",
        a.entries()
    );
    let goal = format!("agent-plan-goal-{plan}");
    assert!(!rig::shown(a.cx(), &goal), "folded at first");
    click(a.cx(), &format!("agent-plan-{plan}"));
    assert!(rig::shown(a.cx(), &goal));

    a.turn("compact");
    let row = index_of(&a, |e| matches!(e, AgentEntry::Tool { compaction: Some(_), .. }));
    let entries = a.entries();
    assert!(
        matches!(&entries[row], AgentEntry::Tool { status: AgentToolStatus::Completed, compaction: Some(c), .. }
            if c.pre_tokens == Some(120_000) && c.post_tokens == Some(32_000)),
        "{entries:?}"
    );
    assert!(rig::shown(a.cx(), &format!("agent-compaction-{row}")));
    let failed = format!("agent-compaction-{}", row + 1);
    click(a.cx(), &failed);
    assert!(a.read(|p, _| p.expanded.iter().any(|(_, i)| *i == row + 1)), "the reason shows");
}

/// Several background tasks share one row with their count until it is opened; one alone is listed as it is.
#[gpui_kit::test]
fn several_background_tasks_fold_into_one_row(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    let task = a.new_task("background two");
    a.wait("both tasks", |p| p.task(&task).is_some_and(|t| t.background.len() == 2));
    assert!(rig::shown(a.cx(), "agent-background"));
    assert!(!rig::shown(a.cx(), "agent-background-stop-bg1"));
    click(a.cx(), "agent-background-toggle");
    assert!(rig::shown(a.cx(), "agent-background-stop-bg1") && rig::shown(a.cx(), "agent-background-stop-bg2"));
    click(a.cx(), "agent-background-stop-bg1");
    a.wait("one task", |p| p.task(&task).is_some_and(|t| t.background.len() == 1));
    a.update(|p, _, cx| {
        p.background_open = false;
        cx.notify()
    });
    assert!(rig::shown(a.cx(), "agent-background-stop-bg2"), "one task is never folded");
}

/// The task menu copies the agent's session id; a file an edit names has a context menu with its path.
#[gpui_kit::test]
fn the_session_id_and_a_files_path_are_copied_from_menus(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    let task = a.new_task("edit notes.txt hi");
    let edit = index_of(&a, |e| matches!(e, AgentEntry::Tool { kind, .. } if kind == "edit"));
    rig::right_click(a.cx(), &format!("agent-diff-{edit}-0"));
    let path = a.read(|p, _| p.file_menu.as_ref().map(|(path, _)| path.clone())).expect("the file menu");
    assert_eq!(path, a.rig.project().join("notes.txt"));
    click(a.cx(), "agent-file-menu-2");
    let copied = |a: &mut AgentRig| a.cx().update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied(&mut a), Some(path.display().to_string()));
    assert!(a.read(|p, _| p.file_menu.is_none()));

    let host = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    let id = ide_host::ops::agent::agent_session_id(&host.host, &host.window, task.clone()).unwrap().expect("an id");
    a.update(|p, _, cx| p.copy_session_id(&task, cx));
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while copied(&mut a).as_deref() != Some(&id) {
        assert!(std::time::Instant::now() < end, "the session id was not copied");
        a.cx().run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn changes(a: &AgentRig) -> Vec<(String, u32, u32)> {
    a.read(|p, _| {
        p.changes
            .as_ref()
            .map_or(Vec::new(), |c| c.files.iter().map(|f| (f.rel_path.clone(), f.added, f.removed)).collect())
    })
}

/// #251: the files a task changed are listed with their counts, open in a diff against the task's start, roll back
/// on disk, and a worktree task's change is accepted into the project's checkout.
#[gpui_kit::test]
fn a_tasks_changes_are_listed_diffed_rolled_back_and_accepted(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("src/a.txt", b"old\n")], true);
    let project = a.rig.project();
    let file = project.join("src/a.txt");
    let task = a.new_task("edit src/a.txt new");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new\n");

    // The Changes view lists the file with +1 −1.
    click(a.cx(), "agent-changes-toggle");
    a.wait("the changes", |p| p.changes.as_ref().is_some_and(|c| !c.loading));
    assert_eq!(changes(&a), [("src/a.txt".to_owned(), 1, 1)]);
    a.update(|p, _, cx| p.set_changes_view(ide_agent::AgentChangesView::LastTurn, cx));
    a.wait("the last turn's changes", |p| p.changes.as_ref().is_some_and(|c| !c.loading && c.files.len() == 1));

    // Its context menu has the file's own actions.
    rig::right_click(a.cx(), "agent-change-src/a.txt");
    assert_eq!(a.read(|p, _| p.file_menu.as_ref().map(|(path, _)| path.clone())), Some(file.clone()));
    click(a.cx(), "agent-file-menu-2");
    let copied = a.cx().update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied, Some(file.display().to_string()));

    // Enter opens it: the old line on the left, the new one on the right.
    a.cx().simulate_keystrokes("enter");
    let ws = a.rig.ws.clone();
    until(a.cx(), "the diff", |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab()).is_some_and(|(tab, _)| {
            tab.read_with(cx, |t, _| t.sides().is_some_and(|s| s.0 == "old\n" && s.1 == "new\n"))
        })
    });

    // Roll Back asks, then puts the file back and empties the list.
    click(a.cx(), "agent-changes-rollback");
    a.answer(None, "Roll Back");
    a.wait("the rolled-back list", |p| p.changes.as_ref().is_some_and(|c| !c.loading && c.files.is_empty()));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "old\n");
    assert!(a.read(|p, _| p.task(&task).is_some()));

    // A worktree task's change is accepted into the project's checkout.
    click(a.cx(), "agent-changes-toggle");
    a.update(|p, _, cx| p.select(None, cx));
    a.update(|p, _, cx| p.set_isolation(ide_agent::Isolation::Worktree, cx));
    a.wait("the branches", |p| p.branches.is_some());
    let worktree = a.new_task("edit src/a.txt accepted");
    let cwd = a.task().unwrap().cwd.0;
    assert_ne!(cwd, project);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "old\n", "the worktree has the change, not the project");
    click(a.cx(), "agent-changes-toggle");
    a.wait("the worktree's changes", |p| p.changes.as_ref().is_some_and(|c| !c.loading && c.files.len() == 1));
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-changes-commits"), "a worktree task groups its changes by commit");
    click(a.cx(), "agent-changes-accept");
    a.wait("the accepted change", |p| p.changes.as_ref().is_some_and(|c| c.outcome.is_some()));
    let outcome = a.read(|p, _| p.changes.as_ref().and_then(|c| c.outcome.clone())).unwrap();
    assert!(outcome.starts_with("Accepted 1 file"), "{outcome}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "accepted\n");
    assert_eq!(a.task().unwrap().id, worktree);
}

fn last_permission(a: &AgentRig) -> Option<String> {
    a.entries().iter().rev().find_map(|e| match e {
        AgentEntry::Permission { chosen, .. } => Some(chosen.clone().unwrap_or_default()),
        _ => None,
    })
}

/// Types `text` in the composer and sends it with Cmd+Enter, the focus staying there.
fn send_typed(a: &mut AgentRig, text: &str) {
    a.type_text("");
    a.type_keys(text);
    a.cx().simulate_keystrokes("cmd-enter");
    assert!(a.composer_text().is_empty(), "the message is taken");
}

/// Waits out the moment after a request appears, when keys don't answer it yet.
fn past_key_grace(a: &mut AgentRig) {
    std::thread::sleep(std::time::Duration::from_millis(450));
    a.cx().run_until_parked();
}

/// #252: the pending request is pinned above the composer and answered from the keyboard; Command Rules allow or block
/// the agent's shell command without asking.
#[gpui_kit::test]
fn requests_are_pinned_answered_by_keys_and_follow_command_rules(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.cx().update(|_, cx| ide_gpui::keymap::bind(cx));
    a.new_task("slow 60");

    // Pinned below the conversation, which scrolls on its own, and focused as it came from the composer; Enter allows
    // once.
    send_typed(&mut a, "Say hi");
    a.wait("the permission request", asking);
    rig::refresh(a.cx());
    let timeline = a.cx().debug_bounds("agent-timeline").expect("the conversation");
    let pinned = a.cx().debug_bounds("agent-pending").expect("the pinned request");
    assert!(pinned.top() >= timeline.bottom(), "{pinned:?} below {timeline:?}");
    assert!(rig::shown(a.cx(), "agent-pending-command"));
    a.cx().simulate_event(ScrollEvent {
        position: timeline.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(2000.))),
        ..Default::default()
    });
    rig::refresh(a.cx());
    assert_eq!(a.cx().debug_bounds("agent-pending"), Some(pinned), "the request stays put while the timeline scrolls");
    past_key_grace(&mut a);
    a.cx().simulate_keystrokes("enter");
    a.settled("the allowed turn");
    assert!(said(&a, "Done."), "{:?}", a.replies());
    assert_eq!(last_permission(&a).as_deref(), Some("Allow"));

    // What the user's own hook wants confirmed says why.
    send_typed(&mut a, "confirm");
    a.wait("the hook's request", asking);
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-pending-reason"));
    assert_eq!(a.read(|p, _| p.pending().and_then(|p| p.reason)).as_deref(), Some("confirm this command"));
    past_key_grace(&mut a);
    a.cx().simulate_keystrokes("enter");
    a.settled("the confirmed turn");
    assert!(said(&a, "Confirmed: allow."), "{:?}", a.replies());

    // Escape rejects.
    send_typed(&mut a, "Say hi");
    a.wait("the second request", asking);
    past_key_grace(&mut a);
    a.cx().simulate_keystrokes("escape");
    a.settled("the denied turn");
    assert!(said(&a, "denied"), "{:?}", a.replies());

    // An allow rule approves `echo hi` without asking.
    a.update(|p, _, cx| p.select(None, cx));
    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-settings-tab-rules");
    a.wait("the rules", |p| p.rules.as_ref().is_some_and(|r| r.security.is_some()));
    click(a.cx(), "agent-rules-allowed-input");
    a.cx().simulate_input("echo *");
    click(a.cx(), "agent-rules-allowed-add");
    let backend = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    let security = |backend: &ide_gpui::backend::Backend| backend.host.global_settings.effective().agent_security;
    until(a.cx(), "the saved rule", |_| security(&backend).allowed_commands == ["echo *"]);
    let task = a.new_task("Say hi");
    assert!(said(&a, "Done."), "{:?}", a.replies());
    assert_eq!(last_permission(&a), None, "an approved command is not shown as a request");

    // A block rule rejects it, even though it is allowed.
    a.update(|p, _, cx| p.select(None, cx));
    rig::refresh(a.cx());
    click(a.cx(), "agent-rules-blocked-input");
    a.cx().simulate_input("echo *");
    click(a.cx(), "agent-rules-blocked-add");
    until(a.cx(), "the block rule", |_| security(&backend).blocked_commands.iter().any(|b| b == "echo *"));
    a.update(|p, _, cx| p.select(Some(task.clone()), cx));
    a.turn("Say hi");
    assert_eq!(last_permission(&a).as_deref(), Some("Blocked by policy (echo *)"));
    assert!(said(&a, "denied"), "{:?}", a.replies());

    // The project's own block list is kept in its settings file and leaves the user's alone.
    a.update(|p, _, cx| p.select(None, cx));
    rig::refresh(a.cx());
    click(a.cx(), "agent-rules-project-blocked-input");
    a.cx().simulate_input("curl *");
    click(a.cx(), "agent-rules-project-blocked-add");
    let own = a.rig.project().join(".openidea/settings.toml");
    until(a.cx(), "the project's rule", |_| std::fs::read_to_string(&own).is_ok_and(|t| t.contains("curl *")));
    assert!(!security(&backend).blocked_commands.iter().any(|b| b == "curl *"));
    a.wait("the shown rule", |p| {
        p.rules.as_ref().is_some_and(|r| matches!(&r.project, Some(Ok(own)) if *own == ["curl *"]))
    });
    rig::refresh(a.cx());
    click(a.cx(), "agent-rules-project-blocked-remove-0");
    a.wait("no project rule", |p| {
        p.rules.as_ref().is_some_and(|r| matches!(&r.project, Some(Ok(own)) if own.is_empty()))
    });

    // Removing the rules leaves the defaults.
    a.update(|p, _, cx| p.select(None, cx));
    rig::refresh(a.cx());
    click(a.cx(), "agent-rules-allowed-remove-0");
    until(a.cx(), "no allow rule", |_| security(&backend).allowed_commands.is_empty());
}

/// #255: turns cut off by closing the window are reported when the project opens again. A balloon offers Resume All
/// and Review, the Interrupted section offers Resume All, and the task shows a banner with the reason. The banner sets
/// the task's recovery window; Resume finishes the turn after a divider; Dismiss clears the banner and keeps the
/// conversation.
#[gpui_kit::test]
fn interrupted_tasks_are_reported_resumed_and_dismissed(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    let mut slow = Vec::new();
    for _ in 0..2 {
        a.update(|p, _, cx| p.select(None, cx));
        a.send("slow 400");
        a.wait("running", |p| p.selected_task().is_some_and(|t| t.status == AgentStatus::Running));
        slow.push(a.task().unwrap().id);
    }
    let (resumed, dismissed) = (slow[0].clone(), slow[1].clone());
    a.update(|p, _, cx| p.select(Some(dismissed.clone()), cx));
    a.wait("ticks", |p| p.entries.get(&dismissed).is_some_and(|e| replies(e).iter().any(|r| r.contains("tick"))));

    // Close the window during the turns, then open the project again.
    let project = a.rig.project();
    a.cx().update(|window, _| window.remove_window());
    a.cx().run_until_parked();
    let AgentRig { rig, panel, .. } = a;
    let common::Rig { dir: _dir, ws: closed, cx: _closed } = rig;
    drop((closed, panel));
    // The old workspace is released, and its project closed, before the project opens again.
    cx.run_until_parked();
    cx.update(|_| {});
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(project), window, cx))
        })
        .unwrap()
    });
    common::dismiss_slow_sync(&ws, cx);
    let mut cx2 = VisualTestContext::from_window(handle, cx);
    let panel = ws.read_with(&cx2, |w, _| w.agent_panel());
    let overlay = ws.read_with(&cx2, |w, _| w.overlay().clone());
    // A startup warning (for example, a watcher falling back to polling) may arrive first.
    let recovery = |cx: &VisualTestContext| {
        overlay.read_with(cx, |o, _| {
            o.balloons()
                .into_iter()
                .find(|b| b.text.contains("agent tasks were interrupted"))
                .map(|b| (b.id, b.text.clone(), b.actions.iter().map(|(l, _)| *l).collect::<Vec<_>>()))
        })
    };
    until(&mut cx2, "the recovery balloon", |cx| recovery(cx).is_some());
    let balloon = recovery(&cx2).unwrap();
    assert_eq!(balloon.1, "2 agent tasks were interrupted");
    assert_eq!(balloon.2, ["Resume All", "Review"]);
    let interrupted = |cx: &VisualTestContext, id: &str| {
        panel.read_with(cx, |p, _| p.task(id).and_then(|t| t.interrupted.as_ref().map(|i| i.reason)))
    };
    assert_eq!(interrupted(&cx2, &resumed), Some(ide_agent::InterruptionReason::WindowClose));
    assert_eq!(panel.read_with(&cx2, |p, _| p.task(&resumed).map(|t| t.status)), Some(AgentStatus::Ready));
    cx2.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Agent, window, cx)));
    rig::refresh(&mut cx2);
    assert!(rig::shown(&mut cx2, "agent-group-interrupted"));
    assert!(rig::shown(&mut cx2, "agent-resume-all"));

    // Review shows a task with its banner.
    let review = overlay
        .update(&mut cx2, |o, cx| {
            // Mirror the notification button, which dismisses its card before running
            // the action. Otherwise the card can intercept the recovery picker click.
            o.dismiss_balloon(balloon.0, cx);
            o.take_action(balloon.0, 1)
        })
        .unwrap();
    cx2.update(|window, cx| review(window, cx));
    let first = panel.read_with(&cx2, |p, _| p.selected.clone()).expect("Review shows a task");
    assert!(slow.contains(&first));
    let probe = panel.clone();
    until(&mut cx2, "the conversation", |cx| probe.read_with(cx, |p, _| p.entries.contains_key(&first)));
    rig::refresh(&mut cx2);
    assert!(rig::shown(&mut cx2, "agent-interrupted"));

    // The banner's window picker sets the task's recovery window.
    cx2.update(|_, cx| panel.update(cx, |p, cx| p.select(Some(resumed.clone()), cx)));
    let probe = panel.clone();
    until(&mut cx2, "the conversation", |cx| probe.read_with(cx, |p, _| p.entries.contains_key(&resumed)));
    rig::refresh(&mut cx2);
    click(&mut cx2, "agent-recovery-window");
    click(&mut cx2, "agent-recovery-window-menu-3");
    let probe = panel.clone();
    let id = resumed.clone();
    until(&mut cx2, "the 1h window", |cx| {
        probe.read_with(cx, |p, _| p.task(&id).is_some_and(|t| t.recovery_window_mins == Some(60)))
    });

    // Resume sends the continuation turn, shown as a divider, and the agent finishes it.
    let before = panel.read_with(&cx2, |p, _| p.entries[&resumed].len());
    click(&mut cx2, "agent-resume");
    let probe = panel.clone();
    let id = resumed.clone();
    until(&mut cx2, "the resumed turn", |cx| {
        probe.read_with(cx, |p, _| {
            p.task(&id).is_some_and(|t| t.status == AgentStatus::Ready && t.interrupted.is_none())
                && p.entries[&id].len() > before + 1
        })
    });
    let entries = panel.read_with(&cx2, |p, _| p.entries[&resumed].clone());
    let divider = entries
        .iter()
        .position(|e| matches!(e, AgentEntry::User { recovery: Some(ide_agent::InterruptionReason::WindowClose), .. }));
    let divider = divider.unwrap_or_else(|| panic!("{entries:?}"));
    assert_eq!(replies(&entries[divider..]), ["Picked up where I left off."]);
    rig::refresh(&mut cx2);
    assert!(!rig::shown(&mut cx2, "agent-interrupted"));

    // Dismiss clears the other task's banner and keeps its conversation.
    cx2.update(|_, cx| panel.update(cx, |p, cx| p.select(Some(dismissed.clone()), cx)));
    let probe = panel.clone();
    until(&mut cx2, "the conversation", |cx| probe.read_with(cx, |p, _| p.entries.contains_key(&dismissed)));
    let kept = panel.read_with(&cx2, |p, _| p.entries[&dismissed].clone());
    assert!(replies(&kept).iter().any(|r| r.contains("tick")), "{kept:?}");
    rig::refresh(&mut cx2);
    click(&mut cx2, "agent-dismiss");
    let probe = panel.clone();
    let id = dismissed.clone();
    until(&mut cx2, "dismissed", |cx| probe.read_with(cx, |p, _| p.task(&id).is_some_and(|t| t.interrupted.is_none())));
    assert_eq!(panel.read_with(&cx2, |p, _| p.entries[&dismissed].len()), kept.len());
    assert_eq!(panel.read_with(&cx2, |p, _| p.task(&dismissed).map(|t| t.status)), Some(AgentStatus::Ready));
}

/// The files under `dir`.
fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() { out.extend(walk(&path)) } else { out.push(path) }
    }
    out
}

/// A Claude Code transcript of session `id` in `cwd`, titled `title`: one prompt and its reply.
fn claude_transcript(
    config: &std::path::Path,
    cwd: &std::path::Path,
    id: &str,
    title: &str,
    prompt: &str,
    reply: &str,
) {
    let escaped: String =
        cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let dir = config.join("projects").join(escaped);
    std::fs::create_dir_all(&dir).unwrap();
    let cwd = cwd.display().to_string();
    let lines = [
        serde_json::json!({"type": "user", "uuid": "u1", "parentUuid": null, "sessionId": id, "cwd": cwd,
            "message": {"role": "user", "content": prompt}}),
        serde_json::json!({"type": "assistant", "uuid": "a1", "parentUuid": "u1", "sessionId": id, "cwd": cwd,
            "message": {"role": "assistant", "content": [{"type": "text", "text": reply}]}}),
        serde_json::json!({"type": "ai-title", "aiTitle": title, "sessionId": id}),
    ];
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(dir.join(format!("{id}.jsonl")), text).unwrap();
}

/// #254: Claude Code sessions run outside OpenIDEA are listed under Import Sessions, newest first, and filtered.
/// Import turns one into a task that holds its conversation, and it leaves the list. Fork copies another into a new
/// task. A session another app has open offers Fork only.
#[gpui_kit::test]
fn sessions_from_other_apps_are_imported_and_forked(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    let config = a.rig.dir.path().join("claude-config");
    // As the host spells the project: `std` gives a `\\?\` path on Windows, which names another transcript folder.
    let root = dunce::canonicalize(a.rig.project()).unwrap();
    let (older, newer) = ("0b7f6a52-3c1e-4d8a-9f21-6c5e2a1d4b01", "6d2e9c41-8a7b-4f3e-b2d1-9e8f7a6b5c02");
    claude_transcript(&config, &root, older, "Fix the parser", "Fix the parser please", "The parser is fixed.");
    claude_transcript(&config, &root, newer, "Write the docs", "Write the docs", "The docs are written.");
    let old_file = std::fs::read_dir(config.join("projects")).unwrap().next().unwrap().unwrap().path();
    let old_file = old_file.join(format!("{older}.jsonl"));
    let earlier = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    std::fs::File::options().write(true).open(&old_file).unwrap().set_modified(earlier).unwrap();
    // The built-in Claude Code runs the scripted agent here (over ACP), which reads its transcripts from `config`: its
    // agent file, next to the scripted agent's own, names the driver.
    let scripted = walk(a.rig.dir.path()).into_iter().find(|p| p.ends_with("agents/scripted.toml")).unwrap();
    let mut table: toml::Table = std::fs::read_to_string(&scripted).unwrap().parse().unwrap();
    table.insert("name".into(), "Claude Code".into());
    table.insert("driver".into(), "acp".into());
    let mut env = toml::Table::new();
    env.insert("CLAUDE_CONFIG_DIR".into(), config.display().to_string().into());
    table.insert("env".into(), env.into());
    std::fs::write(scripted.with_file_name("claude.toml"), toml::to_string(&table).unwrap()).unwrap();
    a.update(|p, _, cx| p.load_providers(cx));
    a.wait("Claude Code runs the scripted agent", |p| {
        p.providers.iter().any(|pr| pr.id == "claude" && pr.env.contains_key("CLAUDE_CONFIG_DIR"))
    });

    // Both sessions are listed, newest first; the filter narrows them.
    click(a.cx(), "agent-import-sessions");
    a.wait("the sessions", |p| p.import.as_ref().is_some_and(|i| i.sessions.is_some()));
    let titles = |a: &AgentRig| a.read(|p, cx| p.import_rows(cx).iter().map(|s| s.title.clone()).collect::<Vec<_>>());
    assert_eq!(titles(&a), ["Write the docs", "Fix the parser"]);
    let filter = a.read(|p, _| p.import.as_ref().unwrap().filter.clone());
    a.cx().update(|window, cx| filter.update(cx, |f, cx| f.set_value("parser", window, cx)));
    assert_eq!(titles(&a), ["Fix the parser"]);
    a.cx().update(|window, cx| filter.update(cx, |f, cx| f.set_value("", window, cx)));
    rig::refresh(a.cx());

    // Import: the task holds the session's conversation and opens.
    click(a.cx(), "agent-import-1");
    click(a.cx(), "agent-import-run");
    a.wait("the imported task", |p| {
        p.import.is_none()
            && p.selected_task().is_some_and(|t| t.title == "Fix the parser" && t.provider == "claude")
            && p.selected.as_ref().and_then(|id| p.entries.get(id)).is_some_and(|e| {
                e.iter().any(|e| matches!(e, AgentEntry::User { text, .. } if text == "Fix the parser please"))
                    && replies(e).iter().any(|r| r == "The parser is fixed.")
            })
    });

    // The imported session leaves the list; Fork copies the other one into a new task.
    a.update(|p, _, cx| p.select(None, cx));
    rig::refresh(a.cx());
    click(a.cx(), "agent-import-sessions");
    a.wait("the sessions", |p| p.import.as_ref().is_some_and(|i| i.sessions.is_some()));
    assert_eq!(titles(&a), ["Write the docs"]);
    let tasks = a.read(|p, _| p.tasks.len());
    click(a.cx(), "agent-import-fork");
    a.wait("the forked task", |p| {
        p.import.is_none()
            && p.tasks.len() == tasks + 1
            && p.selected_task().is_some_and(|t| t.title == "Write the docs" && t.provider == "claude")
    });

    // The original of a fork stays listed. A session another app has open: Fork is the default and Import is off.
    a.update(|p, _, cx| p.select(None, cx));
    rig::refresh(a.cx());
    click(a.cx(), "agent-import-sessions");
    a.wait("the sessions", |p| p.import.as_ref().is_some_and(|i| i.sessions.is_some()));
    assert_eq!(titles(&a), ["Write the docs"], "a fork leaves the original session as it was");
    a.update(|p, _, cx| {
        p.import.as_mut().unwrap().sessions = Some(Ok(vec![ide_agent::ExternalSession {
            provider: "copilot".into(),
            session_id: "in-use".into(),
            title: "Open elsewhere".into(),
            cwd: None,
            updated_ms: 0.,
            in_use: true,
        }]));
        cx.notify();
    });
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-import-in-use-0"));
    click(a.cx(), "agent-import-run");
    assert!(a.read(|p, _| p.import.as_ref().is_some_and(|i| i.progress.is_none())), "Import is off for it");
    click(a.cx(), "agent-import-close");
    assert!(a.read(|p, _| p.import.is_none()));

    // Copy Session ID gives the CLI's own id. Deleting the task keeps the transcript unless its option is ticked.
    let task = a.read(|p, _| p.tasks.iter().find(|t| t.title == "Fix the parser").unwrap().id.clone());
    a.update(|p, window, cx| p.task_command(&task, 10, window, cx));
    until(a.cx(), "the copied id", |cx| {
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())).as_deref() == Some(older)
    });
    // Export as Markdown writes the conversation, never a tool's output.
    let exported = old_file.with_file_name("exported.md");
    let target = exported.clone();
    a.update(|p, window, cx| p.task_command(&task, 11, window, cx));
    until(a.cx(), "the save dialog", |cx| cx.did_prompt_for_new_path());
    a.cx().simulate_new_path_selection(move |_| Some(target));
    until(a.cx(), "the exported file", |_| exported.exists());
    let text = std::fs::read_to_string(&exported).unwrap();
    assert!(text.starts_with("# Fix the parser\n\n- **Agent:** ") && text.contains("\n\n## You\n\n"), "{text}");
    a.update(|p, window, cx| p.delete(&task, window, cx));
    rig::refresh(a.cx());
    click(a.cx(), "prompt-option");
    a.answer(None, "Delete");
    a.wait("the deletion", |p| p.tasks.iter().all(|t| t.id != task));
    until(a.cx(), "the transcript in the Trash", |_| !old_file.exists());
}

/// #256: Open in Editor (task menu) shows the task in an editor tab. A message sent from the tab streams there and in
/// the Agent window, and the tab's dot shows the running turn. Closing the tab leaves the turn running.
#[gpui_kit::test]
fn a_task_opens_in_an_editor_tab_in_step_with_the_agent_window(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    let task = a.new_task("echo first");
    a.update(|p, _, cx| p.select(None, cx));
    rig::right_click(a.cx(), &format!("agent-task-{task}"));
    click(a.cx(), "agent-task-menu-7");
    let key = ide_gpui::agent::tab::tab_key(&task);
    let editors = a.rig.ws.read_with(&a.rig.cx, |w, _| w.editors().clone());
    let tab =
        editors.read_with(&a.rig.cx, |e, _| e.extra(&key)).expect("the task's tab").downcast::<AgentPanel>().unwrap();
    assert_eq!(tab.read_with(&a.rig.cx, |p, _| p.pinned_task().map(str::to_owned)), Some(task.clone()));
    let probe = tab.clone();
    until(a.cx(), "the conversation in the tab", |cx| {
        probe.read_with(cx, |p, _| p.entries.get(&task).is_some_and(|e| replies(e) == ["You said: first"]))
    });
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), &format!("extra-tab-{key}")));

    // The tab's own menu renames the task.
    rig::right_click(a.cx(), &format!("extra-tab-{key}"));
    click(a.cx(), "extra-tab-menu-1");
    a.answer(Some("Named in the tab"), "Rename");
    a.wait("the new title", |p| p.task(&task).is_some_and(|t| t.title == "Named in the tab"));

    // A message sent from the tab streams in both places, and the dot shows the running turn.
    let release = hold_turn(&a);
    let composer = tab.read_with(&a.rig.cx, |p, _| p.composer().clone());
    a.cx().update(|window, cx| composer.update(cx, |c, cx| c.set_value("slow 30", window, cx)));
    a.cx().update(|window, cx| tab.update(cx, |p, cx| p.send(window, cx)));
    let id = task.clone();
    until(a.cx(), "the turn running in the tab", |cx| {
        probe.read_with(cx, |p, _| p.task(&id).is_some_and(|t| t.status == AgentStatus::Running))
    });
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), &format!("extra-tab-mark-{key}-busy")));
    let ticks =
        |p: &AgentPanel, n: &str| p.entries.get(&task).is_some_and(|e| replies(e).iter().any(|r| r.contains(n)));
    until(a.cx(), "ticks in the tab", |cx| probe.read_with(cx, |p, _| ticks(p, "tick 3")));
    a.wait("ticks in the Agent window", |p| ticks(p, "tick 3"));
    a.wait("the message in the Agent window", |p| {
        p.entries
            .get(&task)
            .is_some_and(|e| e.iter().any(|e| matches!(e, AgentEntry::User { text, .. } if text == "slow 30")))
    });

    // Closing the tab doesn't stop the task: the turn ends in the Agent window.
    editors.update(&mut a.rig.cx, |e, cx| e.close_extra(&key, cx));
    a.cx().run_until_parked();
    assert!(editors.read_with(&a.rig.cx, |e, _| e.extra(&key).is_none()));
    release();
    a.wait("the turn's end", |p| p.task(&task).is_some_and(|t| t.status == AgentStatus::Ready) && ticks(p, "tick 30"));
    let tab_gone = tab.downgrade();
    drop(tab);
    drop(probe);
    rig::refresh(a.cx());
    assert!(tab_gone.upgrade().is_none(), "the closed tab's panel is released");
}

/// The names of the MCP servers the last `session/new` handed the agent.
fn session_servers(a: &AgentRig) -> Vec<String> {
    let sessions = a.received("session/new");
    let last = sessions.last().expect("a session/new");
    last["params"]["mcpServers"]
        .as_array()
        .map(|s| s.iter().filter_map(|s| s["name"].as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

fn probe(a: &AgentRig, id: &str) -> Option<ide_agent::McpProbeResult> {
    a.read(|p, _| p.mcp.as_ref().and_then(|m| m.probes.get(id).cloned().flatten()))
}

/// #257: Agent Settings lists a Project server written into `.openidea/settings.toml` by hand as needing approval,
/// and a server added from the form; Test lists the scripted server's tools, and is refused until the hand-written one
/// is turned on. The composer's MCP picker turns a server off for the next task, whose `session/new` leaves it out,
/// and back on for that task.
#[gpui_kit::test]
fn mcp_servers_are_added_tested_approved_and_turned_off_for_a_session(cx: &mut TestAppContext) {
    let fake = rig::script("fake_mcp.py");
    let settings = format!(
        "[agents.mcpServers.hand]\ntransport = \"stdio\"\nenabled = true\ncommand = \"python3\"\nargs = [{fake:?}]\n"
    );
    let mut a = agent_rig(cx, &[(".openidea/settings.toml", settings.as_bytes())], false);

    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-settings-tab-mcp");
    a.wait("the MCP servers", |p| p.mcp.as_ref().is_some_and(|m| matches!(m.servers, Some(Ok(_)))));
    let hand = |a: &AgentRig| a.read(|p, _| p.mcp_servers().iter().find(|s| s.name == "hand").cloned());
    assert!(hand(&a).is_some_and(|s| s.unapproved), "{:?}", hand(&a));
    assert!(rig::shown(a.cx(), "agent-mcp-server-workspace::hand"));

    // Added from the form, then tested.
    click(a.cx(), "agent-mcp-add");
    click(a.cx(), "agent-mcp-form-name");
    a.cx().simulate_input("fake");
    click(a.cx(), "agent-mcp-form-command");
    a.cx().simulate_input("python3");
    click(a.cx(), "agent-mcp-form-args");
    a.cx().simulate_input(&ide_gpui::agent::mcp::join_args(&[fake]));
    click(a.cx(), "agent-mcp-form-save");
    a.wait("the added server", |p| p.mcp.as_ref().is_some_and(|m| m.form.is_none()));
    let added = a.read(|p, _| p.mcp_servers().iter().find(|s| s.id == "user::fake").cloned()).expect("the server");
    assert_eq!((added.command.as_deref(), added.args.len(), added.enabled), (Some("python3"), 1, true));
    click(a.cx(), "agent-mcp-test-user::fake");
    a.wait("the probe", |p| p.mcp.as_ref().is_some_and(|m| m.probes.get("user::fake").is_some_and(Option::is_some)));
    let result = probe(&a, "user::fake").unwrap();
    assert!(result.ok, "{result:?}");
    let tools: Vec<_> = result.tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(tools, ["echo", "add"]);

    // The hand-written server is tested only once turned on, which approves it.
    click(a.cx(), "agent-mcp-test-workspace::hand");
    a.wait("the refused probe", |p| {
        p.mcp.as_ref().is_some_and(|m| m.probes.get("workspace::hand").is_some_and(Option::is_some))
    });
    assert!(probe(&a, "workspace::hand").is_some_and(|r| !r.ok), "{:?}", probe(&a, "workspace::hand"));
    click(a.cx(), "agent-mcp-toggle-workspace::hand");
    a.answer(None, "Approve and Enable");
    a.wait("the approval", |p| p.mcp_servers().iter().any(|s| s.name == "hand" && !s.unapproved && s.enabled));
    click(a.cx(), "agent-mcp-test-workspace::hand");
    a.wait("the second probe", |p| {
        p.mcp.as_ref().and_then(|m| m.probes.get("workspace::hand")).is_some_and(|r| r.as_ref().is_some_and(|r| r.ok))
    });

    // Both servers start with a new task.
    click(a.cx(), "agent-settings");
    a.new_task("echo one");
    let servers = session_servers(&a);
    assert!(servers.iter().any(|s| s == "fake") && servers.iter().any(|s| s == "hand"), "{servers:?}");

    // Turned off in the picker, `fake` is left out of the next task's session.
    a.update(|p, _, cx| p.select(None, cx));
    click(a.cx(), "agent-mcp");
    a.wait("the session's servers", |p| p.session_mcp().is_some());
    rig::refresh(a.cx());
    click(a.cx(), "agent-mcp-session-fake");
    assert_eq!(a.read(|p, _| p.mcp_overrides()), [("fake".to_owned(), false)].into());
    click(a.cx(), "agent-mcp");
    a.turn("echo two");
    let servers = session_servers(&a);
    assert!(!servers.iter().any(|s| s == "fake") && servers.iter().any(|s| s == "hand"), "{servers:?}");
    assert_eq!(a.task().unwrap().mcp_overrides, [("fake".to_owned(), false)].into());

    // Back on for that task, and Reset is the defaults again.
    click(a.cx(), "agent-mcp");
    a.wait("the session's servers", |p| p.session_mcp().is_some());
    rig::refresh(a.cx());
    click(a.cx(), "agent-mcp-session-fake");
    a.wait("the cleared override", |p| {
        p.task(p.selected.as_deref().unwrap()).is_some_and(|t| t.mcp_overrides.is_empty())
    });
    let (on, all) = a.read(|p, _| ide_gpui::agent::mcp::session_counts(&p.session_mcp().unwrap()));
    assert_eq!((on, a.read(|p, _| p.mcp_button_label())), (all, format!("MCP {all}/{all}")));
}

/// #259: Agent Settings › Agents lists the agents. Testing the scripted agent shows its name, version and protocol. A
/// custom agent added from the form is offered by the composer's agent picker until it is removed. A built-in agent's
/// executable set to a missing path makes it not installed until Reset to Defaults is applied. Sign In opens a
/// Terminal tab.
#[gpui_kit::test]
fn agents_are_tested_added_configured_removed_and_signed_in(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    click(a.cx(), "agent-settings");
    a.wait("the agents page", |p| p.agents.is_some() && !p.providers.is_empty());
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-agents-agent-scripted"));

    // Test: the agent's own name and version, and the protocol it speaks.
    click(a.cx(), "agent-agents-test-scripted");
    a.wait("the probe", |p| p.agents.as_ref().is_some_and(|g| g.probes.get("scripted").is_some_and(Option::is_some)));
    let probe =
        a.read(|p, _| p.agents.as_ref().unwrap().probes["scripted"].clone()).unwrap().expect("the agent starts");
    assert_eq!((probe.name.as_deref(), probe.version.as_deref()), (Some("fake-acp"), Some("1.2.3")), "{probe:?}");
    assert!(probe.protocol.starts_with("ACP"), "{probe:?}");
    let summary = ide_gpui::agent::agents::probe_summary(&probe);
    assert!(summary.starts_with("fake-acp 1.2.3 \u{b7} ACP"), "{summary}");

    // Add Custom Agent: it joins the composer's picker.
    let log = a.rig.dir.path().join("second.log");
    click(a.cx(), "agent-agents-add");
    click(a.cx(), "agent-agents-custom-name");
    a.cx().simulate_input("Second Agent");
    click(a.cx(), "agent-agents-custom-command");
    a.cx().simulate_input("python3");
    click(a.cx(), "agent-agents-custom-args");
    let args = [rig::script("fake_acp.py"), log.display().to_string()];
    a.cx().simulate_input(&ide_gpui::agent::mcp::join_args(&args));
    click(a.cx(), "agent-agents-custom-save");
    a.wait("the custom agent", |p| p.providers.iter().any(|q| q.id == "second-agent" && q.installed));
    let saved = a.read(|p, _| p.providers.iter().find(|q| q.id == "second-agent").cloned()).unwrap();
    assert_eq!((saved.name.as_str(), saved.args.as_slice()), ("Second Agent", &args[..]));
    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-provider");
    assert!(rig::shown(a.cx(), "agent-provider-second-agent"));
    click(a.cx(), "agent-provider");

    // Remove asks first, then the picker no longer offers it.
    click(a.cx(), "agent-settings");
    rig::refresh(a.cx());
    click(a.cx(), "agent-agents-remove-second-agent");
    a.answer(None, "Remove");
    a.wait("the removal", |p| !p.providers.iter().any(|q| q.id == "second-agent"));
    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-provider");
    assert!(!rig::shown(a.cx(), "agent-provider-second-agent"));
    click(a.cx(), "agent-provider");

    // A built-in agent's executable, staged until Apply: a missing path makes it not installed; Reset restores it.
    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-agents-search");
    a.cx().simulate_input("codex");
    rig::refresh(a.cx());
    let codex = |a: &AgentRig| a.read(|p, _| p.providers.iter().find(|q| q.id == "codex").cloned().unwrap());
    let section = if codex(&a).installed { "agent-agents-section-installed" } else { "agent-agents-section-available" };
    assert!(rig::shown(a.cx(), section));
    assert!(!rig::shown(a.cx(), "agent-agents-agent-scripted"));
    configure(&mut a, "codex");
    a.wait("the launch settings", |p| p.agents.as_ref().is_some_and(|g| g.details.is_some()));
    click(a.cx(), "agent-agents-details-command");
    a.cx().simulate_input("/nonexistent/codex");
    assert!(!codex(&a).command_overridden, "nothing is saved before Apply");
    click(a.cx(), "agent-agents-details-apply");
    a.wait("the missing executable", |p| p.providers.iter().any(|q| q.id == "codex" && q.command_overridden));
    let missing = codex(&a);
    assert!(!missing.installed, "{missing:?}");
    assert_eq!(missing.program, "/nonexistent/codex");
    rig::refresh(a.cx());
    let status =
        a.read(|p, _| ide_gpui::agent::agents::provider_status(p.providers.iter().find(|q| q.id == "codex").unwrap()));
    assert_eq!(status, "Custom executable");
    configure(&mut a, "codex");
    click(a.cx(), "agent-agents-details-reset");
    click(a.cx(), "agent-agents-details-apply");
    a.wait("the reset", |p| p.providers.iter().any(|q| q.id == "codex" && !q.command_overridden));
    assert_eq!(codex(&a).program.rsplit('/').next(), Some("codex"));

    // Sign In runs the agent's sign-in (`codex login`) in a Terminal tab; the fake agent is a sh script.
    #[cfg(unix)]
    {
        let fake = a.rig.dir.path().join("fake-codex");
        std::fs::write(&fake, "#!/bin/sh\necho \"signing in with $*\"\n").unwrap();
        common::make_executable(&fake);
        configure(&mut a, "codex");
        click(a.cx(), "agent-agents-details-command");
        a.cx().simulate_input(&fake.display().to_string());
        click(a.cx(), "agent-agents-details-apply");
        a.wait("the installed agent", |p| p.providers.iter().any(|q| q.id == "codex" && q.installed && q.can_sign_in));
        rig::refresh(a.cx());
        click(a.cx(), "agent-agents-sign-in-codex");
        let term = a.rig.ws.read_with(&a.rig.cx, |w, _| w.terminal().clone());
        let t = term.clone();
        until(a.cx(), "the sign-in output", |cx| {
            t.read_with(cx, |t, cx| {
                t.active_view().is_some_and(|v| v.read(cx).text().contains("signing in with login"))
            })
        });
        let title = term.read_with(&a.rig.cx, |t, _| t.tab_title(t.active_tab()).map(str::to_owned));
        assert_eq!(title.as_deref(), Some("Sign In: Codex"));
    }
}

/// Opens Configure of agent `id`. The providers and the installs come in on their own and move the page's buttons, so a
/// click before that can miss.
fn configure(a: &mut AgentRig, id: &str) {
    click(a.cx(), &format!("agent-agents-configure-{id}"));
    a.wait("the agent's settings", |p| {
        let Some(details) = p.agents.as_ref().and_then(|g| g.details.as_ref()) else { return false };
        let editable = p.providers.iter().any(|q| q.id == details.id && q.command_editable);
        (!editable || details.executables.is_some()) && p.model_providers.as_ref().is_some_and(|m| m.catalog.is_some())
    });
}

/// A signed-in Claude Code names its account on its card, whose Sign In then switches it; the account is read again
/// when the sign-in tab ends.
#[cfg(unix)]
#[gpui_kit::test]
fn a_claude_card_shows_the_account_its_sessions_use(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    let fake = a.rig.dir.path().join("fake-claude");
    let account = a.rig.dir.path().join("account");
    std::fs::write(&account, "one@example.org").unwrap();
    let script = format!(
        "#!/bin/sh\nif [ \"$*\" = \"auth status\" ]; then\n  \
         printf '{{\"loggedIn\": true, \"email\": \"%s\"}}' \"$(cat {0:?})\"\nelse\n  \
         printf two@example.org > {0:?}\nfi\n",
        account.display().to_string()
    );
    std::fs::write(&fake, script).unwrap();
    common::make_executable(&fake);
    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-agents-search");
    a.cx().simulate_input("claude");
    rig::refresh(a.cx());
    configure(&mut a, "claude");
    click(a.cx(), "agent-agents-details-reset");
    click(a.cx(), "agent-agents-details-command");
    a.cx().simulate_input(&fake.display().to_string());
    click(a.cx(), "agent-agents-details-apply");
    let email = |p: &ide_gpui::agent::AgentPanel| {
        p.agents.as_ref().and_then(|g| g.accounts.get("claude")).and_then(|s| s.email.clone())
    };
    a.wait("the account", |p| email(p).as_deref() == Some("one@example.org"));
    rig::refresh(a.cx());
    click(a.cx(), "agent-agents-sign-in-claude");
    a.wait("the account signed in to", |p| email(p).as_deref() == Some("two@example.org"));
}

/// Duplicate adds a copy of a built-in agent under a free name with its own environment; the copy runs its base's
/// command, its environment is edited in Configure, and Remove takes only the copy away.
#[gpui_kit::test]
fn a_built_in_agent_is_duplicated_with_its_own_environment(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    click(a.cx(), "agent-settings");
    a.wait("the agents page", |p| p.agents.is_some() && !p.providers.is_empty());
    click(a.cx(), "agent-agents-search");
    a.cx().simulate_input("claude");
    rig::refresh(a.cx());
    assert!(!rig::shown(a.cx(), "agent-agents-duplicate-scripted"), "only built-in agents have copies");
    click(a.cx(), "agent-agents-duplicate-claude");
    assert!(!rig::shown(a.cx(), "agent-agents-custom-command"), "a copy has no command of its own");
    click(a.cx(), "agent-agents-custom-env");
    a.cx().simulate_input("CLAUDE_CONFIG_DIR=/work/claude");
    click(a.cx(), "agent-agents-custom-save");
    a.wait("the copy", |p| p.providers.iter().any(|q| q.id == "claude-code-2"));
    let find = |a: &AgentRig, id: &str| a.read(|p, _| p.providers.iter().find(|q| q.id == id).cloned());
    let (base, copy) = (find(&a, "claude").unwrap(), find(&a, "claude-code-2").unwrap());
    assert_eq!((copy.name.as_str(), copy.base.as_deref()), ("Claude Code 2", Some("claude")));
    assert_eq!((&copy.command, copy.installed), (&base.command, base.installed));
    assert_eq!(copy.env, [("CLAUDE_CONFIG_DIR".to_owned(), "/work/claude".to_owned())].into());
    assert!(base.env.is_empty(), "the built-in agent keeps its own environment");

    rig::refresh(a.cx());
    configure(&mut a, "claude-code-2");
    click(a.cx(), "agent-agents-details-reset");
    click(a.cx(), "agent-agents-details-apply");
    a.wait("the cleared environment", |p| p.providers.iter().any(|q| q.id == "claude-code-2" && q.env.is_empty()));

    click(a.cx(), "agent-agents-remove-claude-code-2");
    a.answer(None, "Remove");
    a.wait("the removal", |p| !p.providers.iter().any(|q| q.id == "claude-code-2"));
    assert!(find(&a, "claude").is_some());
}

/// Providers adds a provider, lists its models with the key and keeps the key out of what the app reads back. A Claude
/// Code copy then runs on one of the models, and removing the provider names the agent and frees it.
#[gpui_kit::test]
fn a_provider_is_added_tested_chosen_by_an_agent_and_removed(cx: &mut TestAppContext) {
    use std::io::{BufRead as _, Write as _};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    let (seen, requests) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let lines = std::io::BufReader::new(stream.try_clone().unwrap()).lines();
            let head: Vec<String> = lines.map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
            seen.send(head.join("\n").to_lowercase()).ok();
            let body = r#"{"data":[{"id":"big-model"},{"id":"small-model"}]}"#;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close";
            write!(stream, "{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).ok();
        }
    });
    let mut a = agent_rig(cx, &[], false);
    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-settings-tab-providers");
    let catalog =
        |p: &AgentPanel| p.model_providers.as_ref()?.catalog.as_ref()?.as_ref().ok().map(|c| c.services.len());
    a.wait("the providers", |p| catalog(p) == Some(0));
    a.update(|p, window, cx| p.provider_add("custom", window, cx));
    rig::refresh(a.cx());
    // The address is what a custom provider lacks, so it has the focus.
    a.cx().simulate_input(&url);
    click(a.cx(), "agent-providers-key");
    a.cx().simulate_input("sk-test-only");
    a.update(|p, _, cx| {
        let form = p.model_providers.as_mut().unwrap().form.as_mut().unwrap();
        form.protocol = ide_ai::AiProtocol::Anthropic;
        cx.notify();
    });
    rig::refresh(a.cx());
    click(a.cx(), "agent-providers-test");
    a.wait("the models found", |p| {
        let form = p.model_providers.as_ref().unwrap().form.as_ref().unwrap();
        assert_eq!(form.error, None);
        !form.found.is_empty()
    });
    let request = requests.recv().unwrap();
    assert!(request.starts_with("get /v1/models") && request.contains("x-api-key: sk-test-only"), "{request}");
    rig::refresh(a.cx());
    for model in ["big-model", "small-model"] {
        click(a.cx(), &format!("agent-providers-found-{model}"));
        rig::refresh(a.cx());
        assert!(!rig::shown(a.cx(), &format!("agent-providers-found-{model}")), "a listed model is not offered again");
    }
    click(a.cx(), "agent-providers-apply");
    a.wait("the saved provider", |p| catalog(p) == Some(1));
    let saved = |a: &AgentRig| {
        a.read(|p, _| {
            let catalog = p.model_providers.as_ref().unwrap().catalog.as_ref().unwrap().as_ref().unwrap();
            serde_json::to_value(catalog).unwrap()
        })
    };
    let service = saved(&a)["services"][0].clone();
    assert_eq!((&service["hasKey"], &service["apiKey"]), (&true.into(), &serde_json::Value::Null));
    assert_eq!(service["models"][1]["id"], "small-model");

    // Configure offers the models; Apply saves the choice.
    click(a.cx(), "agent-settings-tab-agents");
    a.wait("the agents", |p| p.agents.is_some() && !p.providers.is_empty());
    click(a.cx(), "agent-agents-search");
    a.cx().simulate_input("claude");
    rig::refresh(a.cx());
    configure(&mut a, "claude");
    a.wait("the providers for Configure", |p| catalog(p) == Some(1));
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-agents-details-provider"));
    let offered = a.read(|p, _| {
        let claude = p.providers.iter().find(|q| q.id == "claude").unwrap();
        let catalog = p.model_providers.as_ref().unwrap().catalog.as_ref().unwrap().as_ref().unwrap();
        ide_gpui::agent::providers::choices(catalog, claude)
    });
    let labels: Vec<&str> = offered.iter().map(|(label, _)| label.as_str()).collect();
    assert_eq!(labels, ["Custom \u{b7} big-model", "Custom \u{b7} small-model"]);
    let model = offered[0].1.clone();
    a.update(|p, _, cx| p.agent_choose_model(Some(model), cx));
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-agents-details-alias-haiku"));
    a.update(|p, _, cx| p.agent_choose_alias("haiku", Some("small-model".into()), cx));
    assert!(saved(&a)["bindings"].as_object().unwrap().is_empty(), "nothing is saved before Apply");
    click(a.cx(), "agent-agents-details-apply");
    a.wait("the applied settings", |p| p.agents.as_ref().is_some_and(|g| g.details.is_none()));

    click(a.cx(), "agent-settings-tab-providers");
    a.wait("the choice", |p| {
        let catalog = p.model_providers.as_ref().unwrap().catalog.as_ref().unwrap().as_ref().unwrap();
        catalog
            .bindings
            .get("agent/claude")
            .is_some_and(|b| b.model == "big-model" && b.overrides["haiku"] == "small-model")
    });
    rig::refresh(a.cx());
    click(a.cx(), "agent-providers-remove-Custom");
    let asked = a.rig.ws.read_with(&a.rig.cx, |w, cx| w.overlay().read(cx).body().unwrap_or_default().to_owned());
    assert!(asked.contains("Claude Code"), "{asked}");
    a.answer(None, "Remove");
    a.wait("the removal", |p| catalog(p) == Some(0));
    assert!(saved(&a)["bindings"].as_object().unwrap().is_empty());
}

/// #260: with a local ACP Registry index, Agents offers its agent under Available. Install runs npm on the agent's
/// package (a local folder), after which the agent starts and the composer's picker offers it; Remove asks, then takes
/// it away again.
#[gpui_kit::test]
fn registry_agents_are_installed_and_removed(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    let dir = a.rig.dir.path().to_path_buf();
    let package = dir.join("registry-package");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        package.join("package.json"),
        r#"{ "name": "fake-registry-agent", "version": "0.1.0", "bin": { "fake-registry-agent": "agent.js" } }"#,
    )
    .unwrap();
    let log = dir.join("registry.log");
    // A Node bin, as registry agents ship: npm's Windows shim would run a `#!/bin/sh` one with `/bin/sh`.
    let script = format!(
        "#!/usr/bin/env node\nconst run = require(\"child_process\").spawnSync(\"python3\", [{}, {}, ...process.argv.slice(2)], {{ stdio: \"inherit\" }});\nprocess.exit(run.status ?? 1);\n",
        serde_json::Value::from(rig::script("fake_acp.py")),
        serde_json::Value::from(log.display().to_string()),
    );
    std::fs::write(package.join("agent.js"), script).unwrap();
    common::make_executable(&package.join("agent.js"));
    let index = dir.join("registry-index.json");
    let entry = serde_json::json!({ "agents": [{
        "id": "fake-registry-agent",
        "name": "Registry Agent",
        "version": "0.1.0",
        "description": "A scripted agent from a local registry",
        "distribution": { "npx": { "package": format!("fake-registry-agent@file:{}", package.display()) } },
    }]});
    std::fs::write(&index, entry.to_string()).unwrap();
    ide_agent::registry::use_local_index(Some(index));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ide_agent::registry::use_local_index(None);
        }
    }
    let _reset = Reset;

    click(a.cx(), "agent-settings");
    a.wait("the registry", |p| p.agents.as_ref().is_some_and(|g| matches!(g.registry, Some(Ok(_)))));
    click(a.cx(), "agent-agents-search");
    a.cx().simulate_input("registry");
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-agents-registry-fake-registry-agent"));
    click(a.cx(), "agent-agents-registry-install-fake-registry-agent");
    a.wait("the install", |p| {
        p.agents.as_ref().is_some_and(|g| g.installs.is_empty() && g.notice.is_some())
            && p.providers.iter().any(|q| q.id == "fake-registry-agent")
    });
    let notice = a.read(|p, _| p.agents.as_ref().unwrap().notice.clone()).unwrap();
    assert_eq!(notice, ("Installed Registry Agent.".to_owned(), false));
    let installed = a.read(|p, _| p.providers.iter().find(|q| q.id == "fake-registry-agent").cloned()).unwrap();
    assert!(installed.installed, "{installed:?}");
    assert!(matches!(installed.source, ide_agent::AgentSource::Registry { ref version, .. } if version == "0.1.0"));

    // It starts, and the composer's picker offers it.
    rig::refresh(a.cx());
    click(a.cx(), "agent-agents-test-fake-registry-agent");
    a.wait("the probe", |p| {
        p.agents.as_ref().is_some_and(|g| g.probes.get("fake-registry-agent").is_some_and(Option::is_some))
    });
    let probe = a.read(|p, _| p.agents.as_ref().unwrap().probes["fake-registry-agent"].clone()).unwrap().unwrap();
    assert_eq!(probe.name.as_deref(), Some("fake-acp"), "{probe:?}");
    // The gear closes the settings again (its title must not push the gear out of a narrow panel).
    click(a.cx(), "agent-settings");
    assert_eq!(a.read(|p, _| p.settings), None);
    click(a.cx(), "agent-provider");
    assert!(rig::shown(a.cx(), "agent-provider-fake-registry-agent"));
    click(a.cx(), "agent-provider");

    // Remove asks, then the agent is gone from the picker and offered for install again.
    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-agents-search");
    a.cx().simulate_input("registry");
    rig::refresh(a.cx());
    click(a.cx(), "agent-agents-remove-fake-registry-agent");
    a.answer(None, "Remove");
    a.wait("the removal", |p| !p.providers.iter().any(|q| q.id == "fake-registry-agent"));
    a.wait("the registry offering it again", |p| {
        p.agents
            .as_ref()
            .and_then(|g| g.registry.as_ref())
            .and_then(|r| r.as_ref().ok())
            .is_some_and(|r| r.agents.iter().any(|x| x.id == "fake-registry-agent" && x.installed.is_none()))
    });
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-agents-registry-install-fake-registry-agent"));
    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-provider");
    assert!(!rig::shown(a.cx(), "agent-provider-fake-registry-agent"));
}

/// #261: Agent Settings › Skills lists the project's skill, sets it Off in the workspace's settings, and opens its
/// SKILL.md; the composer's picker turns it back on for the session; Install Skill… installs one from a local source
/// after its scan warnings are reviewed, and the list shows it.
#[gpui_kit::test]
fn skills_are_listed_set_off_installed_and_picked_per_session(cx: &mut TestAppContext) {
    let skill = b"---\nname: demo\ndescription: A demo skill\n---\nSay hello.\n";
    let mut a = agent_rig(cx, &[(".agents/skills/demo/SKILL.md", skill)], false);
    let dir = a.rig.dir.path().to_path_buf();
    let repo = dir.join("source/acme/skills/helper");
    std::fs::create_dir_all(repo.join("scripts")).unwrap();
    std::fs::write(repo.join("SKILL.md"), "---\nname: helper\ndescription: Helps out\n---\nRun the script.\n").unwrap();
    std::fs::write(repo.join("scripts/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    common::make_executable(&repo.join("scripts/run.sh"));
    ide_agent::skill_installer::use_local_source(Some(dir.join("source")));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ide_agent::skill_installer::use_local_source(None);
        }
    }
    let _reset = Reset;
    let mode = |a: &AgentRig, name: &str| {
        a.read(|p, _| {
            p.skills_page
                .as_ref()
                .and_then(|g| g.skills.as_ref())
                .and_then(|s| s.as_ref().ok())
                .and_then(|s| s.iter().find(|s| s.skill.name == name).map(|s| s.mode))
        })
    };

    // The project's skill is listed under Workspace.
    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-settings-tab-skills");
    a.wait("the skills", |p| p.skills_page.as_ref().is_some_and(|g| matches!(g.skills, Some(Ok(_)))));
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-skills-group-workspace"));
    assert!(rig::shown(a.cx(), "agent-skills-skill-demo"));
    assert_eq!(mode(&a, "demo"), Some(AgentSkillMode::Auto));

    // Off, written to the workspace's settings, and still Off when the page is opened again.
    click(a.cx(), "agent-skills-expand-demo");
    click(a.cx(), "agent-skills-scope-demo-workspace");
    click(a.cx(), "agent-skills-mode-demo-off");
    a.wait("the mode", |p| {
        p.skills_page
            .as_ref()
            .and_then(|g| g.skills.as_ref())
            .and_then(|s| s.as_ref().ok())
            .is_some_and(|s| s.iter().any(|s| s.skill.name == "demo" && s.mode == AgentSkillMode::Off))
    });
    let settings = std::fs::read_to_string(a.rig.project().join(".openidea/settings.toml")).unwrap();
    assert!(settings.contains(r#"demo = { mode = "off" }"#), "{settings}");
    click(a.cx(), "agent-settings-tab-agents");
    click(a.cx(), "agent-settings-tab-skills");
    a.wait("the skills again", |p| p.skills_page.as_ref().is_some_and(|g| matches!(g.skills, Some(Ok(_)))));
    assert_eq!(mode(&a, "demo"), Some(AgentSkillMode::Off));

    // Install Skill…: the local source's one skill is previewed; its executable script must be reviewed first.
    click(a.cx(), "agent-skills-install");
    click(a.cx(), "agent-skills-install-source");
    a.cx().simulate_input("acme/skills");
    click(a.cx(), "agent-skills-install-fetch");
    a.wait("the preview", |p| {
        p.skills_page.as_ref().and_then(|g| g.install.as_ref()).is_some_and(|f| matches!(f.preview, Some(Some(_))))
    });
    let preview = a.read(|p, _| match &p.skills_page.as_ref().unwrap().install.as_ref().unwrap().preview {
        Some(Some(r)) => r.clone(),
        _ => unreachable!(),
    });
    let preview = preview.expect("a preview");
    assert_eq!(preview.skill_name, "helper");
    assert!(!preview.scan_warnings.is_empty());
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-skills-install-warnings"));
    click(a.cx(), "agent-skills-install-workspace");
    assert!(
        !a.read(|p, _| ide_gpui::agent::skills::can_install(p.skills_page.as_ref().unwrap().install.as_ref().unwrap()))
    );
    click(a.cx(), "agent-skills-install-reviewed");
    click(a.cx(), "agent-skills-install-run");
    a.wait("the install", |p| p.skills_page.as_ref().is_some_and(|g| g.install.is_none()));
    let notice = a.read(|p, _| p.skills_page.as_ref().unwrap().notice.clone());
    assert_eq!(notice, Some(("Installed helper.".to_owned(), false)));
    assert!(a.rig.project().join(".agents/skills/helper/scripts/run.sh").is_file());
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-skills-skill-helper"));

    // The session's picker: demo is off by the settings; picking it turns it on for this session only.
    click(a.cx(), "agent-settings");
    a.click_until("agent-skills", "the skills picker", |p, _| p.picker == Some(ide_gpui::agent::Picker::Skills));
    a.wait("the picker's skills", |p| p.skills.as_ref().is_some_and(|s| s.iter().any(|s| s.skill.name == "helper")));
    click(a.cx(), "agent-skill-demo");
    let overrides = a.read(|p, _| p.skill_overrides());
    assert_eq!(overrides.get("demo"), Some(&AgentSkillMode::Auto));
    click(a.cx(), "agent-skill-reset");
    assert!(a.read(|p, _| p.skill_overrides()).is_empty());
    assert_eq!(mode(&a, "demo"), None, "the settings page closed with the gear");

    // Open SKILL.md opens it in an editor tab (last: opening Markdown can raise a balloon over the composer).
    a.click_until("agent-skill-settings", "the Skills tab", |p, _| p.skills_page.is_some());
    a.wait("the skills", |p| p.skills_page.as_ref().is_some_and(|g| matches!(g.skills, Some(Ok(_)))));
    click(a.cx(), "agent-skills-expand-demo");
    click(a.cx(), "agent-skills-open-demo");
    let ws = a.rig.ws.clone();
    a.rig.until("the SKILL.md tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
}

/// Scrolls `page` until `selector` is inside it.
fn reveal(a: &mut AgentRig, page: &str, selector: &str) {
    let page: &'static str = Box::leak(page.to_owned().into_boxed_str());
    let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    for _ in 0..20 {
        rig::refresh(a.cx());
        let (Some(view), Some(target)) = (a.cx().debug_bounds(page), a.cx().debug_bounds(selector)) else {
            panic!("{page} and {selector} are on screen")
        };
        if target.bottom() <= view.bottom() {
            return;
        }
        a.cx().simulate_event(ScrollEvent {
            position: view.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-200.))),
            ..Default::default()
        });
    }
    panic!("{selector} scrolled into {page}");
}

/// #262: Agent Settings › Memory lists the project's `AGENTS.md` and sets it Off in the workspace's settings; Add
/// Memory… writes a Claude rule that is then listed; the auto-memory policy is set for the workspace; an agent's
/// learned note is promoted into `AGENTS.md`, and another is deleted.
#[gpui_kit::test]
fn memory_is_listed_set_off_added_promoted_and_deleted(cx: &mut TestAppContext) {
    use ide_agent::{AgentMemorySource, AgentMemoryState};
    use ide_core::settings::{AgentMemoryMode, AutoMemoryMode};
    use ide_gpui::agent::memory::entry_key;
    let mut a = agent_rig(cx, &[("AGENTS.md", b"Use tabs.\n")], false);
    // Claude Code keeps this project's learned notes under the home folder; the rig's home is its own.
    let home = a.rig.dir.path().join("home");
    let project = a.rig.project().to_path_buf();
    // The folder the host knows the project by (macOS puts the temp folder behind a symlink).
    let escaped: String = dunce::canonicalize(&project)
        .unwrap()
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let store = home.join(".claude/projects").join(escaped);
    std::fs::create_dir_all(store.join("memory")).unwrap();
    std::fs::write(store.join("memory/build.md"), "Run the build with make.\n").unwrap();
    std::fs::write(store.join("memory/stale.md"), "An old note.\n").unwrap();
    let entries = |a: &AgentRig| -> Vec<AgentMemoryState> {
        a.read(|p, _| {
            p.memory_page
                .as_ref()
                .and_then(|g| g.catalog.as_ref())
                .and_then(|c| c.as_ref().ok())
                .map(|c| c.entries.clone())
                .unwrap_or_default()
        })
    };
    let find = |a: &AgentRig, file: &str| entries(a).into_iter().find(|s| s.entry.path.0.ends_with(file));
    let loaded = |p: &AgentPanel| p.memory_page.as_ref().is_some_and(|g| matches!(g.catalog, Some(Ok(_))));

    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-settings-tab-memory");
    a.wait("the memory", loaded);
    let agents = find(&a, "AGENTS.md").expect("AGENTS.md is listed");
    assert_eq!((agents.entry.source, agents.mode), (AgentMemorySource::Workspace, AgentMemoryMode::Auto));
    let key = entry_key(&agents.entry.id);
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-memory-group-workspace"));
    assert!(rig::shown(a.cx(), &format!("agent-memory-entry-{key}")));

    // Off, in the workspace's settings.
    click(a.cx(), &format!("agent-memory-expand-{key}"));
    click(a.cx(), &format!("agent-memory-scope-{key}-workspace"));
    click(a.cx(), &format!("agent-memory-mode-{key}-off"));
    let id = agents.entry.id.clone();
    a.wait("AGENTS.md off", |p| {
        p.memory_page
            .as_ref()
            .and_then(|g| g.catalog.as_ref())
            .and_then(|c| c.as_ref().ok())
            .is_some_and(|c| c.entries.iter().any(|s| s.entry.id == id && s.mode == AgentMemoryMode::Off))
    });
    let settings = std::fs::read_to_string(project.join(".openidea/settings.toml")).unwrap();
    assert!(settings.contains(&id) && settings.contains(r#"mode = "off""#), "{settings}");

    // The auto-memory policy, for the workspace.
    click(a.cx(), "agent-memory-auto-scope-workspace");
    click(a.cx(), "agent-memory-auto-read-only");
    a.wait("the policy", |p| {
        p.memory_page
            .as_ref()
            .and_then(|g| g.catalog.as_ref())
            .and_then(|c| c.as_ref().ok())
            .is_some_and(|c| c.auto_memory == AutoMemoryMode::ReadOnly)
    });
    let settings = std::fs::read_to_string(project.join(".openidea/settings.toml")).unwrap();
    assert!(settings.contains("readOnly"), "{settings}");

    // Add Memory…: a Claude rule in the workspace.
    click(a.cx(), "agent-memory-add");
    click(a.cx(), "agent-memory-create-format-claude-rule");
    click(a.cx(), "agent-memory-create-name");
    a.cx().simulate_input("style");
    click(a.cx(), "agent-memory-create-content");
    a.cx().simulate_input("Prefer short functions.");
    click(a.cx(), "agent-memory-create-save");
    a.wait("the new rule", |p| p.memory_page.as_ref().is_some_and(|g| g.create.is_none()));
    let rule = project.join(".claude/rules/style.md");
    assert!(std::fs::read_to_string(&rule).unwrap().contains("Prefer short functions."));
    let style = find(&a, "style.md").expect("the rule is listed");
    assert_eq!(style.entry.source, AgentMemorySource::ClaudeWorkspace);

    // Promote a learned note into AGENTS.md, removing the note.
    let build = find(&a, "build.md").expect("the learned note is listed");
    assert_eq!(build.entry.source, AgentMemorySource::ClaudeAuto);
    let build_key = entry_key(&build.entry.id);
    click(a.cx(), "agent-memory-tab-auto");
    click(a.cx(), &format!("agent-memory-expand-{build_key}"));
    reveal(&mut a, "agent-memory-page", &format!("agent-memory-promote-{build_key}"));
    click(a.cx(), &format!("agent-memory-promote-{build_key}"));
    click(a.cx(), "agent-memory-promote-remove");
    click(a.cx(), "agent-memory-promote-run");
    a.wait("the promotion", |p| p.memory_page.as_ref().is_some_and(|g| g.promote.is_none()));
    let text = std::fs::read_to_string(project.join("AGENTS.md")).unwrap();
    assert!(text.contains("Use tabs.") && text.contains("Run the build with make."), "{text}");
    assert!(!store.join("memory/build.md").exists());

    // Delete asks, then removes the other note's file.
    let stale = find(&a, "stale.md").expect("the other note is listed");
    let stale_key = entry_key(&stale.entry.id);
    click(a.cx(), &format!("agent-memory-expand-{stale_key}"));
    reveal(&mut a, "agent-memory-page", &format!("agent-memory-delete-{stale_key}"));
    let overlay = a.rig.ws.read_with(&a.rig.cx, |w, _| w.overlay().clone());
    let title = format!("Delete {}", stale.entry.title);
    a.click_until(&format!("agent-memory-delete-{stale_key}"), "the delete confirmation", |_, cx| {
        overlay.read(cx).title() == Some(title.as_str())
    });
    a.answer(None, "Delete");
    a.wait("the deletion", |p| {
        p.memory_page
            .as_ref()
            .and_then(|g| g.catalog.as_ref())
            .and_then(|c| c.as_ref().ok())
            .is_some_and(|c| !c.entries.iter().any(|s| s.entry.path.0.ends_with("stale.md")))
    });
    assert!(!store.join("memory/stale.md").exists());
}

/// #263: Agent Settings › Plugins registers a local marketplace in the workspace and browses it; previewing its
/// plugin lists the MCP server it runs and Install waits for that to be approved; installed for Copilot in the
/// workspace, the plugin is on and its server is on the MCP Servers page. Off and On again; once its server's command
/// changes it needs approving again, which asks; the marketplace is removed.
#[gpui_kit::test]
fn plugins_are_installed_from_a_marketplace_with_consent_and_project_their_servers(cx: &mut TestAppContext) {
    use ide_agent::{AgentPluginCatalog, AgentPluginState};
    use ide_gpui::agent::memory::entry_key;
    let mut a = agent_rig(cx, &[], false);
    let market = a.rig.dir.path().join("market");
    let plugin = market.join("plugins/demo");
    std::fs::create_dir_all(market.join(".claude-plugin")).unwrap();
    std::fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
    std::fs::write(
        market.join(".claude-plugin/marketplace.json"),
        r#"{"name":"loc","owner":{"name":"Acme"},"plugins":[{"name":"demo","source":"./plugins/demo","description":"Says hello"}]}"#,
    )
    .unwrap();
    std::fs::write(
        plugin.join(".claude-plugin/plugin.json"),
        r#"{"name":"demo","version":"1.0.0","description":"Says hello"}"#,
    )
    .unwrap();
    let server = |arg: &str| format!(r#"{{"mcpServers":{{"demo-server":{{"command":"demo-mcp","args":["{arg}"]}}}}}}"#);
    std::fs::write(plugin.join(".mcp.json"), server("--stdio")).unwrap();
    let catalog = |a: &AgentRig| -> AgentPluginCatalog {
        a.read(|p, _| p.plugins_page.as_ref().and_then(|g| g.catalog.clone()).and_then(Result::ok).unwrap_or_default())
    };
    let demo =
        |a: &AgentRig| -> Option<AgentPluginState> { catalog(a).plugins.into_iter().find(|s| s.plugin.name == "demo") };
    let loaded = |p: &AgentPanel| p.plugins_page.as_ref().is_some_and(|g| matches!(g.catalog, Some(Ok(_))));

    click(a.cx(), "agent-settings");
    click(a.cx(), "agent-settings-tab-plugins");
    a.wait("the plugins", loaded);
    assert!(demo(&a).is_none());

    // Marketplaces…: the local marketplace, in the workspace's settings.
    click(a.cx(), "agent-plugins-marketplaces");
    click(a.cx(), "agent-plugins-marketplace-scope-workspace");
    click(a.cx(), "agent-plugins-marketplace-source");
    a.cx().simulate_input(&market.to_string_lossy());
    click(a.cx(), "agent-plugins-marketplace-add");
    a.wait("the marketplace", |p| {
        p.plugins_page
            .as_ref()
            .and_then(|g| g.catalog.as_ref())
            .and_then(|c| c.as_ref().ok())
            .is_some_and(|c| !c.marketplaces.is_empty())
    });
    let marketplace = catalog(&a).marketplaces[0].clone();
    assert_eq!(marketplace.scope, ide_agent::McpScope::Workspace);
    let mkey = entry_key(&marketplace.id);
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), &format!("agent-plugins-marketplace-{mkey}")));

    // Browse it, and preview its plugin: the server's command is listed and must be approved.
    click(a.cx(), &format!("agent-plugins-marketplace-browse-{mkey}"));
    a.wait("the listing", |p| {
        p.plugins_page.as_ref().and_then(|g| g.install.as_ref()).is_some_and(|f| matches!(f.found, Some(Some(_))))
    });
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-plugins-install-candidate-demo"));
    click(a.cx(), "agent-plugins-install-preview-demo");
    a.wait("the preview", |p| {
        p.plugins_page.as_ref().and_then(|g| g.install.as_ref()).is_some_and(|f| f.preview.is_some())
    });
    let preview = a.read(|p, _| p.plugins_page.as_ref().unwrap().install.as_ref().unwrap().preview.clone().unwrap());
    assert!(preview.capabilities.requires_consent);
    assert_eq!(preview.capabilities.mcp_names, vec!["demo-server".to_owned()]);
    assert!(preview.capabilities.stdio_commands.iter().any(|c| c.contains("demo-mcp")), "{preview:?}");
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-plugins-install-capabilities"));
    click(a.cx(), "agent-plugins-install-scope-workspace");
    click(a.cx(), "agent-plugins-install-harness-copilot");
    let can = |a: &AgentRig| {
        a.read(|p, _| ide_gpui::agent::plugins::can_install(p.plugins_page.as_ref().unwrap().install.as_ref().unwrap()))
    };
    assert!(!can(&a), "not before the server is approved");
    click(a.cx(), "agent-plugins-install-approve");
    assert!(can(&a));
    click(a.cx(), "agent-plugins-install-run");
    a.wait("the install", |p| p.plugins_page.as_ref().is_some_and(|g| g.install.is_none()));
    let notice = a.read(|p, _| p.plugins_page.as_ref().unwrap().notice.clone());
    assert_eq!(notice, Some(("Installed demo.".to_owned(), false)));
    let state = demo(&a).expect("the plugin is listed");
    assert!(state.enabled && !state.consent_required, "{state:?}");
    assert_eq!(state.plugin.scope, ide_agent::McpScope::Workspace);
    assert!(a.rig.project().join(".github/copilot/settings.json").is_file());
    let key = entry_key(&state.plugin.id);
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-plugins-group-copilotuser-workspace"));
    assert!(rig::shown(a.cx(), &format!("agent-plugins-plugin-{key}")));
    assert_eq!(catalog(&a).projected_mcp_servers, 1);

    // Its server is on the MCP Servers page.
    click(a.cx(), "agent-plugins-projection-mcp");
    a.wait("the plugin's server", |p| p.mcp_servers().iter().any(|s| s.name == "demo-server" && s.plugin_id.is_some()));

    // Off, and On again.
    click(a.cx(), "agent-settings-tab-plugins");
    a.wait("the plugins", loaded);
    click(a.cx(), &format!("agent-plugins-enable-{key}-off"));
    a.wait("the plugin off", |p| {
        p.plugins_page
            .as_ref()
            .and_then(|g| g.catalog.as_ref())
            .and_then(|c| c.as_ref().ok())
            .is_some_and(|c| c.plugins.iter().any(|s| s.plugin.name == "demo" && !s.enabled))
    });
    a.wait("the server gone", |p| !p.mcp_servers().iter().any(|s| s.name == "demo-server"));
    click(a.cx(), &format!("agent-plugins-enable-{key}-on"));
    a.wait("the plugin on", |p| {
        p.plugins_page
            .as_ref()
            .and_then(|g| g.catalog.as_ref())
            .and_then(|c| c.as_ref().ok())
            .is_some_and(|c| c.plugins.iter().any(|s| s.plugin.name == "demo" && s.enabled))
    });

    // The server's command changes in the marketplace's folder: the plugin waits for approval, which asks.
    std::fs::write(plugin.join(".mcp.json"), server("--verbose")).unwrap();
    click(a.cx(), "agent-plugins-rescan");
    a.wait("approval required", |p| {
        p.plugins_page
            .as_ref()
            .and_then(|g| g.catalog.as_ref())
            .and_then(|c| c.as_ref().ok())
            .is_some_and(|c| c.plugins.iter().any(|s| s.plugin.name == "demo" && s.consent_required))
    });
    let key = entry_key(&demo(&a).unwrap().plugin.id);
    rig::refresh(a.cx());
    click(a.cx(), &format!("agent-plugins-review-{key}"));
    a.answer(None, "Trust & Enable Plugin");
    a.wait("the plugin approved", |p| {
        p.plugins_page
            .as_ref()
            .and_then(|g| g.catalog.as_ref())
            .and_then(|c| c.as_ref().ok())
            .is_some_and(|c| c.plugins.iter().any(|s| s.plugin.name == "demo" && s.enabled && !s.consent_required))
    });

    // Remove the marketplace.
    click(a.cx(), "agent-plugins-marketplaces");
    click(a.cx(), &format!("agent-plugins-marketplace-remove-{mkey}"));
    a.wait("the marketplace removed", |p| {
        p.plugins_page
            .as_ref()
            .and_then(|g| g.catalog.as_ref())
            .and_then(|c| c.as_ref().ok())
            .is_some_and(|c| !c.marketplaces.iter().any(|m| m.source == marketplace.source))
    });
}

fn automations(a: &AgentRig) -> Option<ide_agent::AutomationSnapshot> {
    a.read(|p, _| p.automation_snapshot.clone().and_then(Result::ok))
}

fn task_said(p: &AgentPanel, task: &str, what: &str) -> bool {
    p.entries.get(task).is_some_and(|e| replies(e).iter().any(|r| r.contains(what)))
}

/// #264: the Automations page offers starter templates while there are none; New Automation… creates a manual one in
/// the project's checkout, and Run Now starts a task marked with the automation and its run, listed in Run History,
/// whose Open Task shows it. In that task `/after 10s …` sends the message ten seconds later and the schedule goes;
/// `/loop 1h …` lists a schedule whose Send Now sends it at once and Cancel Schedule removes it.
#[gpui_kit::test]
fn automations_start_marked_tasks_and_session_schedules_send_later(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    click(a.cx(), "agent-automations");
    a.wait("the automations", |p| p.automations_page.is_some() && matches!(p.automation_snapshot, Some(Ok(_))));
    assert!(automations(&a).unwrap().automations.is_empty());
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-automations-template-0"));

    // New Automation…: a manual one, in the project's own checkout.
    click(a.cx(), "agent-automations-new");
    a.wait("the form", |p| p.automations_page.as_ref().is_some_and(|g| g.form.is_some()));
    // They move the form's buttons when they come in, so a click before that can miss.
    let offers = |p: &AgentPanel| {
        let form = p.automations_page.as_ref().unwrap().form.as_ref().unwrap();
        form.catalog.as_ref().is_some_and(|c| c.config.iter().any(|o| o.id == "model"))
    };
    a.wait("the agent's settings", offers);
    // An answer from before they were read, which comes late, does not take them away.
    a.update(|p, _, cx| {
        let form = p.automations_page.as_ref().unwrap().form.as_ref().unwrap();
        let mut early = form.catalog.clone().unwrap();
        (early.config, early.refreshing) = (Vec::new(), true);
        p.automation_catalog_answered(&early, cx);
    });
    assert!(a.read(|p, _| offers(p)));
    rig::refresh(a.cx());
    click(a.cx(), "agent-automation-form-name");
    a.cx().simulate_input("Echo check");
    click(a.cx(), "agent-automation-form-prompt");
    a.cx().simulate_input("echo automated");
    click(a.cx(), "agent-automation-form-schedule-manual");
    click(a.cx(), "agent-automation-form-local");
    // The agent's model and effort are offered; its approval mode is not (Unattended permissions sets it).
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-automation-form-config-model"));
    assert!(rig::shown(a.cx(), "agent-automation-form-config-effort"));
    assert!(!rig::shown(a.cx(), "agent-automation-form-config-mode"));
    a.update(|p, _, cx| p.automation_choose_config("effort", Some("high".into()), cx));
    a.update(|p, _, _| p.automations_page.as_mut().unwrap().form.as_mut().unwrap().allow_agent_schedule = true);
    rig::refresh(a.cx());
    click(a.cx(), "agent-automation-form-save");
    a.wait("the automation", |p| {
        p.automations_page.as_ref().is_some_and(|g| g.form.is_none())
            && p.automation_snapshot.as_ref().and_then(|s| s.as_ref().ok()).is_some_and(|s| s.automations.len() == 1)
    });
    let auto = automations(&a).unwrap().automations[0].clone();
    assert_eq!((auto.name.as_str(), auto.prompt.text.as_str()), ("Echo check", "echo automated"));
    assert_eq!(auto.trigger, ide_agent::AutomationTrigger::Manual);
    assert!(auto.config.iter().any(|c| c.id == "effort" && c.value == "high"), "{:?}", auto.config);
    assert!(auto.allow_agent_schedule);
    assert!(matches!(
        auto.workspace,
        ide_agent::AutomationWorkspace::Project { isolation: ide_agent::Isolation::Local, .. }
    ));
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), &format!("agent-automation-{}", auto.id)));

    // Run Now: a task marked with the automation and its first run.
    click(a.cx(), &format!("agent-automation-run-{}", auto.id));
    a.wait("the automated task", |p| p.tasks.iter().any(|t| t.automation.is_some()));
    let task = a.read(|p, _| p.tasks.iter().find(|t| t.automation.is_some()).cloned().unwrap());
    let meta = task.automation.clone().unwrap();
    assert_eq!((meta.automation_id.as_str(), meta.run_number), (auto.id.as_str(), 1));
    a.wait("the run", |p| {
        p.automation_snapshot
            .as_ref()
            .and_then(|s| s.as_ref().ok())
            .is_some_and(|s| s.runs.len() == 1 && s.runs[0].task_id.is_some())
    });
    let run = automations(&a).unwrap().runs[0].clone();
    assert_eq!(run.task_id.as_deref(), Some(task.id.as_str()));
    click(a.cx(), "agent-automations-tab-runs");
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), &format!("agent-automation-run-row-{}", run.id)));
    click(a.cx(), &format!("agent-automation-open-{}", run.id));
    a.wait("the task shown", |p| p.automations_page.is_none() && p.selected.as_deref() == Some(task.id.as_str()));
    a.wait("the automated reply", |p| task_said(p, &task.id, "You said: automated"));
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-automation-banner"));
    a.settled("the automated turn");

    // The list keeps the run in its own section, and its menu leads back to the automation.
    a.update(|p, _, cx| p.select(None, cx));
    assert!(rig::shown(a.cx(), "agent-group-automations"));
    assert!(!rig::shown(a.cx(), "agent-group-ready"));
    a.update(|p, window, cx| p.task_command(&task.id, 9, window, cx));
    a.wait("the paused schedule", |p| {
        p.automation_snapshot.as_ref().and_then(|s| s.as_ref().ok()).is_some_and(|s| !s.automations[0].enabled)
    });
    a.update(|p, window, cx| p.task_command(&task.id, 8, window, cx));
    assert!(rig::shown(a.cx(), &format!("agent-automation-{}", auto.id)));
    click(a.cx(), "agent-automations");
    a.update(|p, _, cx| p.select(Some(task.id.clone()), cx));
    rig::refresh(a.cx());

    // `/after 10s`: the message waits in the strip above the composer, then is sent, and the schedule goes.
    a.send("/after 10s echo later");
    a.wait("the schedule", |p| p.task_schedules().len() == 1);
    let later = a.read(|p, _| p.task_schedules()[0].clone());
    assert!(matches!(later.kind, ide_agent::SessionScheduleKind::SendLater { .. }));
    assert_eq!(later.prompt.text, "echo later");
    assert!(!a.read(|p, _| task_said(p, &task.id, "You said: later")), "not before its time");
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-schedules"));
    assert!(rig::shown(a.cx(), &format!("agent-schedule-{}", later.id)));
    a.wait("the later message", |p| task_said(p, &task.id, "You said: later"));
    a.wait("the schedule gone", |p| p.task_schedules().is_empty());
    a.settled("the later turn");

    // `/loop 1h`: Send Now sends it at once; Cancel Schedule removes it.
    a.send("/loop 1h echo again");
    a.wait("the loop", |p| p.task_schedules().len() == 1);
    let looped = a.read(|p, _| p.task_schedules()[0].clone());
    assert_eq!(looped.kind, ide_agent::SessionScheduleKind::Loop { interval_secs: 3600 });
    rig::refresh(a.cx());
    click(a.cx(), &format!("agent-schedule-run-{}", looped.id));
    a.wait("the loop's message", |p| task_said(p, &task.id, "You said: again"));
    a.settled("the loop's turn");
    assert_eq!(a.read(|p, _| p.task_schedules().len()), 1, "a loop stays");
    rig::refresh(a.cx());
    click(a.cx(), &format!("agent-schedule-delete-{}", looped.id));
    a.wait("the loop cancelled", |p| p.task_schedules().is_empty());

    // `/automate` opens New Automation… with the prompt, in place of the task.
    a.send("/automate echo nightly");
    a.wait("the form", |p| p.selected.is_none() && p.automations_page.as_ref().is_some_and(|g| g.form.is_some()));
    let prompt =
        a.read(|p, cx| p.automations_page.as_ref().unwrap().form.as_ref().unwrap().prompt.read(cx).value().to_string());
    assert_eq!(prompt, "echo nightly");
    rig::refresh(a.cx());
    assert!(rig::shown(a.cx(), "agent-automation-form"));
}

/// Quitting ends a turn with the Quit reason even when the task has a session schedule, which keeps a closed window's
/// agents alive.
#[gpui_kit::test]
fn quitting_interrupts_a_task_that_has_a_session_schedule(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    a.send("echo hi");
    a.settled("the first turn");
    a.send("/loop 1h echo x");
    a.wait("the loop", |p| p.task_schedules().len() == 1);
    a.send("slow 400");
    a.wait("running", |p| p.selected_task().is_some_and(|t| t.status == AgentStatus::Running));
    let id = a.task().unwrap().id;

    let backend = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        futures::executor::block_on(backend.shutdown());
        done.send(()).unwrap();
    });
    a.rig.until("the shutdown", |_| finished.try_recv().is_ok());
    let project = a.rig.project();
    a.cx().update(|window, _| window.remove_window());
    a.cx().run_until_parked();
    let AgentRig { rig, panel, .. } = a;
    let common::Rig { dir: _dir, ws: closed, cx: _closed } = rig;
    drop((closed, panel));
    // The old workspace is released, and its project closed, before the project opens again.
    cx.run_until_parked();
    cx.update(|_| {});
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(project), window, cx))
        })
        .unwrap()
    });
    let mut cx2 = VisualTestContext::from_window(handle, cx);
    let panel = ws.read_with(&cx2, |w, _| w.agent_panel());
    until(&mut cx2, "the turn ended by the quit", |cx| {
        panel.read_with(cx, |p, _| {
            p.task(&id).and_then(|t| t.interrupted.as_ref().map(|i| i.reason))
                == Some(ide_agent::InterruptionReason::Quit)
        })
    });
}

/// Editing an imported automation keeps what the form does not show: its run limit and end date.
#[gpui_kit::test]
fn editing_an_automation_keeps_its_limits(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    click(a.cx(), "agent-automations");
    a.wait("the automations", |p| p.automations_page.is_some() && matches!(p.automation_snapshot, Some(Ok(_))));
    click(a.cx(), "agent-automations-import");
    a.wait("the import", |p| p.automations_page.as_ref().is_some_and(|g| g.import.is_some()));
    let markdown = "---\nversion: 2\nname: \"Limited\"\nschedule:\n  kind: manual\ndisableConditions:\n  - kind: afterDate\n    date: \"2099-01-01T00:00:00Z\"\n  - kind: afterRuns\n    count: 3\n---\n\necho limited\n";
    a.update(|p, window, cx| {
        let text = p.automations_page.as_ref().unwrap().import.as_ref().unwrap().text.clone();
        text.update(cx, |t, cx| t.set_value(markdown, window, cx));
    });
    rig::refresh(a.cx());
    click(a.cx(), "agent-automations-import-run");
    a.wait("the automation", |p| {
        p.automation_snapshot.as_ref().and_then(|s| s.as_ref().ok()).is_some_and(|s| s.automations.len() == 1)
    });
    let imported = automations(&a).unwrap().automations[0].clone();
    assert_eq!(imported.max_runs, Some(3));
    rig::refresh(a.cx());
    click(a.cx(), &format!("agent-automation-edit-{}", imported.id));
    a.wait("the form", |p| p.automations_page.as_ref().is_some_and(|g| g.form.is_some()));
    rig::refresh(a.cx());
    a.click_until("agent-automation-form-save", "the save request", |p, _| {
        p.automations_page.as_ref().is_some_and(|page| page.form.as_ref().is_none_or(|form| form.saving))
    });
    a.wait("the form closed", |p| p.automations_page.as_ref().is_some_and(|g| g.form.is_none()));
    let saved = automations(&a).unwrap().automations[0].clone();
    assert_eq!(saved.max_runs, Some(3));
    assert_eq!(saved.disable_after_ms, imported.disable_after_ms);
    assert!(saved.disable_after_ms.is_some());
}

#[gpui_kit::test]
fn a_second_send_before_the_first_settles_starts_no_second_task(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    let panel = a.panel.clone();
    let composer = panel.read_with(a.cx(), |p, _| p.composer().clone());
    a.cx().update(|window, cx| {
        composer.update(cx, |c, cx| c.set_value("Say hi", window, cx));
        panel.update(cx, |p, cx| {
            p.send(window, cx);
            p.send(window, cx);
        })
    });
    a.wait("the task", |p| !p.tasks.is_empty());
    std::thread::sleep(std::time::Duration::from_millis(300));
    a.cx().run_until_parked();
    assert_eq!(panel.read_with(a.cx(), |p, _| p.tasks.len()), 1);
}

/// A provider list asked for before an agent was added can be answered after the one asked for since; it must not
/// reset the agent picked for new tasks.
#[gpui_kit::test]
fn an_older_provider_list_does_not_reset_the_picked_agent(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    let picked = a.read(|p, _| p.provider.clone());
    assert!(picked.is_some());
    let stale = a.read(|p, _| p.providers_asked);
    a.update(|p, _, cx| {
        p.load_providers(cx);
        p.providers_answered(stale, Vec::new(), cx);
    });
    assert_eq!(a.read(|p, _| p.provider.clone()), picked);
    assert!(a.read(|p, _| !p.providers.is_empty()));
}

/// The schedules are read again on every change; an answer from before a schedule went must not bring it back.
#[gpui_kit::test]
fn an_older_list_of_schedules_does_not_replace_a_newer_one(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    a.update(|p, _, cx| p.load_automations(cx));
    a.wait("the automations", |p| p.automation_snapshot.is_some());
    let stale = a.read(|p, _| p.automations_asked);
    a.update(|p, _, cx| {
        p.load_automations(cx);
        p.automations_answered(stale, Err("overtaken".into()), cx);
    });
    a.rig.cx.run_until_parked();
    assert!(a.read(|p, _| p.automation_snapshot.as_ref().is_some_and(Result::is_ok)));
}

/// Generate Commit Message with Agent: the scripted agent reads the changes in a throwaway task, its reply fills
/// the commit message box without the code fence, and the task is deleted.
#[gpui_kit::test]
fn generate_commit_message_fills_the_message_box_and_leaves_no_task(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], true);
    std::fs::write(a.rig.project().join("README.md"), "# demo\n\nMore notes.\n").unwrap();
    let ws = a.rig.ws.clone();
    let git = ws.read_with(a.cx(), |w, cx| w.git_bar().read(cx).git().clone());
    a.cx().update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    let probe = git.clone();
    until(a.cx(), "the change", |cx| probe.read_with(cx, |g, _| g.busy.is_none() && !g.changes.is_empty()));
    a.cx().update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Commit, window, cx)));
    let commit = ws.read_with(a.cx(), |w, _| w.commit_panel());
    rig::refresh(a.cx());
    assert_eq!(commit.read_with(a.cx(), |p, _| p.checked().len()), 1);

    click(a.cx(), "commit-generate-message");
    let message = |cx: &VisualTestContext| commit.read_with(cx, |p, cx| p.message().read(cx).value().to_string());
    until(a.cx(), "the generated message", |cx| !message(cx).is_empty());
    assert_eq!(message(a.cx()), "Add the scripted notes\n\nThe agent read 1 file diff(s).");
    assert!(!commit.read_with(a.cx(), |p, _| p.generating_message()));
    a.wait("the task deleted", |p| p.tasks.is_empty());

    let prompts = a.received("session/prompt");
    let text = prompts[0]["params"]["prompt"][0]["text"].as_str().unwrap().to_owned();
    assert!(text.starts_with("Write a commit message\n") && text.contains("+More notes."), "{text}");
    // The Agent window's own session reads the agent's settings; the commit message's is the one not kept.
    let sessions = a.received("session/new");
    assert_eq!(sessions.last().unwrap()["params"]["_meta"]["openidea"]["ephemeral"], true, "{sessions:?}");
}

#[gpui_kit::test]
fn provider_history_pages_keep_the_oldest_selection_across_a_failed_import(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    a.update(|p, window, cx| {
        p.toggle_import(window, cx);
        p.load_history(Some("scripted".into()), cx);
    });
    a.wait("both provider pages", |p| {
        p.import.as_ref().is_some_and(|i| matches!(&i.sessions, Some(Ok(s)) if s.len() == 125))
    });
    assert_eq!(a.received("session/list")[1]["params"]["cursor"], "older");
    let ids = |a: &AgentRig| a.read(|p, cx| p.import_rows(cx).into_iter().map(|s| s.session_id).collect::<Vec<_>>());
    assert_eq!(ids(&a).len(), 50);
    a.update(|p, _, cx| p.choose_session(1, false, false, cx));
    a.click_until("agent-import-more", "the second page", |p, cx| p.import_rows(cx).len() == 100);
    assert_eq!(a.read(|p, cx| p.import_chosen(cx)[0].session_id.clone()), "saved-001");
    let filter = a.read(|p, _| p.import.as_ref().unwrap().filter.clone());
    a.cx().update(|window, cx| filter.update(cx, |f, cx| f.focus(window, cx)));
    a.cx().simulate_input("history");
    assert_eq!(a.read(|_, cx| filter.read(cx).value().to_string()), "history");
    assert_eq!(ids(&a).len(), 50);
    a.click_until("agent-import-more", "100 records", |p, cx| p.import_rows(cx).len() == 100);
    a.click_until("agent-import-more", "all records", |p, cx| p.import_rows(cx).len() == 125);
    assert_eq!(ids(&a), (0..125).map(|i| format!("saved-{i:03}")).collect::<Vec<_>>());
    let offline = a.log.with_extension("log.offline");
    std::fs::write(&offline, b"").unwrap();
    a.update(|p, window, cx| {
        p.choose_session(124, false, false, cx);
        p.run_import(None, window, cx);
    });
    a.wait("retry offered", |p| p.import.as_ref().is_some_and(|i| i.failure.is_some() && i.progress.is_none()));
    assert_eq!(ids(&a).len(), 125);
    assert_eq!(a.read(|p, cx| p.import_chosen(cx)[0].session_id.clone()), "saved-124");
    std::fs::remove_file(offline).unwrap();
    let rejected = a.log.with_extension("log.reject-load");
    std::fs::write(&rejected, b"").unwrap();
    a.update(|p, window, cx| p.run_import(None, window, cx));
    a.wait("the rejected load", |p| p.import.as_ref().is_some_and(|i| i.failure.is_some() && i.progress.is_none()));
    assert_eq!(a.read(|p, cx| p.import_chosen(cx)[0].session_id.clone()), "saved-124");
    assert!(a.read(|p, _| p.tasks.is_empty()));
    std::fs::remove_file(rejected).unwrap();
    a.update(|p, window, cx| p.run_import(None, window, cx));
    a.wait("the selected provider session", |p| {
        p.selected_task().is_some_and(|t| t.provider == "scripted" && t.title == "History 124")
    });
    let log = a.log.clone();
    until(a.cx(), "a session/load", |_| std::fs::read_to_string(&log).unwrap_or_default().contains("session/load"));
    let loaded = a.received("session/load");
    assert_eq!(loaded.len(), 2);
    assert!(loaded.iter().all(|message| message["params"]["sessionId"] == "saved-124"));
}

fn another_scripted_provider(a: &mut AgentRig) -> std::path::PathBuf {
    let backend = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    let log = a.rig.dir.path().join("alternate.log");
    backend
        .host
        .project(&backend.window)
        .unwrap()
        .agents
        .save_custom_agent(ide_agent::CustomAgentInput {
            id: "alternate".into(),
            base: None,
            name: "Alternate".into(),
            command: "python3".into(),
            args: vec![rig::script("fake_acp.py"), log.display().to_string()],
            env: [("FAKE_ACP_NAME".into(), "second-script".into())].into_iter().collect(),
        })
        .unwrap();
    a.update(|p, _, cx| p.load_providers(cx));
    a.wait("the alternate agent", |p| p.providers.iter().any(|p| p.id == "alternate" && p.installed));
    log
}

#[gpui_kit::test]
fn handoff_transfers_only_the_reviewed_prose_to_a_new_provider(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("note.txt", b"private file")], false);
    let other_log = another_scripted_provider(&mut a);
    a.type_text("plan");
    a.update(|p, window, cx| p.send(window, cx));
    a.wait("the source conversation", |p| {
        p.selected_task().is_some_and(|t| t.status == AgentStatus::Ready)
            && p.selected.as_ref().and_then(|id| p.entries.get(id)).is_some_and(|e| replies(e) == ["Planned."])
    });
    let source = a.task().unwrap().id;
    let transcript = a.entries();
    a.update(|p, window, cx| p.review_attempt(window, cx));
    let preview = a.read(|p, cx| p.review.as_ref().unwrap().text.read(cx).value().to_string());
    assert!(preview.contains("Planned.") && preview.contains("plan"));
    assert!(!preview.contains("Thinking it over"));
    a.click_until("agent-review-cancel", "cancelled handoff", |p, _| p.review.is_none());
    assert_eq!(a.entries(), transcript);
    a.update(|p, window, cx| {
        p.review_attempt(window, cx);
        let review = p.review.as_mut().unwrap();
        review.target = Some("missing".into());
        review.text.update(cx, |t, cx| t.set_value("echo only approved text", window, cx));
        p.confirm_attempt(window, cx);
    });
    let panel = a.panel.clone();
    until(a.cx(), "unavailable provider error", |cx| {
        panel.read_with(cx, |p, _| p.review.is_some() && p.error.as_ref().is_some_and(|e| e.contains("unavailable")))
    });
    assert_eq!(a.entries(), transcript);
    a.update(|p, window, cx| {
        p.review.as_mut().unwrap().target = Some("alternate".into());
        p.confirm_attempt(window, cx);
    });
    a.wait("the new provider task", |p| {
        p.selected_task().is_some_and(|t| t.provider == "alternate" && t.id != source && t.status == AgentStatus::Ready)
    });
    let messages = std::fs::read_to_string(other_log).unwrap();
    assert!(messages.contains("echo only approved text"));
    assert!(!messages.contains("Planned.") && !messages.contains("private file") && !messages.contains("session/load"));
    assert_eq!(a.read(|p, _| p.entries.get(&source).unwrap().clone()), transcript);
    a.update(|p, window, cx| {
        p.select(Some(source.clone()), cx);
        p.composer().update(cx, |c, cx| c.set_value("echo still open", window, cx));
        p.send(window, cx);
    });
    a.wait("the source remains resumable", |p| {
        p.entries.get(&source).is_some_and(|e| replies(e).iter().any(|r| r.contains("still open")))
    });
}

#[gpui_kit::test]
fn comparing_agents_pins_the_commit_and_isolates_edits_and_cancellation(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("shared.txt", b"starting point\n")], true);
    let other = another_scripted_provider(&mut a);
    let first = hold_turn(&a);
    std::fs::write(other.with_extension("hold"), b"").unwrap();
    let checkout = a.rig.project().join("shared.txt");
    std::fs::write(&checkout, "user draft\n").unwrap();
    a.type_text("compete");
    a.update(|p, window, cx| {
        p.review_attempt(window, cx);
        p.review.as_mut().unwrap().target = Some("alternate".into());
        p.confirm_attempt(window, cx);
    });
    a.wait("both worktrees changed", |p| {
        p.tasks.len() == 2
            && p.tasks.iter().all(|t| {
                t.comparison.is_some()
                    && t.status == AgentStatus::Running
                    && std::fs::read_to_string(t.cwd.0.join("shared.txt")).ok().as_deref()
                        == Some(if t.provider == "alternate" { "second-script\n" } else { "fake-acp\n" })
            })
    });
    let tasks = a.read(|p, _| p.tasks.clone());
    let left = tasks.iter().find(|t| t.provider == "scripted").unwrap();
    let right = tasks.iter().find(|t| t.provider == "alternate").unwrap();
    assert_eq!(left.comparison, right.comparison);
    assert!(left.base_commit.is_some());
    assert_eq!(left.base_commit, right.base_commit);
    assert_ne!(left.cwd, right.cwd);
    assert_eq!(std::fs::read_to_string(&checkout).unwrap(), "user draft\n");
    a.update(|p, _, cx| p.stop_task(&left.id, cx));
    a.wait("one independently stopped attempt", |p| p.task(&left.id).is_some_and(|t| t.status != AgentStatus::Running));
    assert_eq!(a.read(|p, _| p.task(&right.id).unwrap().status), AgentStatus::Running);
    first();
    std::fs::remove_file(other.with_extension("hold")).unwrap();
    a.wait("the surviving attempt", |p| p.task(&right.id).is_some_and(|t| t.status == AgentStatus::Ready));
    for task in [left, right] {
        a.update(|p, window, cx| {
            p.select(Some(task.id.clone()), cx);
            p.toggle_changes(window, cx);
        });
        a.wait("a separate diff", |p| p.changes.as_ref().is_some_and(|c| !c.loading && !c.files.is_empty()));
        assert!(task.cwd.0.is_dir());
    }
    assert_eq!(std::fs::read_to_string(checkout).unwrap(), "user draft\n");
}

#[gpui_kit::test]
fn handoff_from_a_worktree_task_says_the_new_task_starts_in_the_project_folder(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("shared.txt", b"starting point\n")], true);
    a.update(|p, _, cx| p.set_isolation(ide_agent::Isolation::Worktree, cx));
    a.wait("the branches", |p| p.branches.is_some());
    a.new_task("plan");
    let task = a.task().unwrap();
    a.wait("the worktree task", |p| p.selected_task().is_some_and(|t| t.status == AgentStatus::Ready));
    a.update(|p, window, cx| p.review_attempt(window, cx));
    let worktree = a.read(|p, _| p.review.as_ref().unwrap().worktree.clone());
    assert!(task.branch.is_some());
    assert_eq!(worktree, task.branch);
    a.click_until("agent-review-cancel", "cancelled handoff", |p, _| p.review.is_none());
}

/// An edit shows the lines it changed: a few until "Show more", and each opens the file where the line is now.
#[gpui_kit::test]
fn an_edit_previews_its_lines_and_opens_them(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n"), ("n.txt", b"one\ntwo\n")], false);
    a.turn("edit n.txt one\\nTWO\\n3\\n4\\n5\\n6\\n7\\n8\\n9");
    let edit = index_of(&a, |e| matches!(e, AgentEntry::Tool { kind, .. } if kind == "edit"));
    let line = |n: usize| format!("agent-preview-{edit}-0-{n}");
    assert!(rig::shown(a.cx(), &line(0)), "the line before the change");
    assert!(!rig::shown(a.cx(), &line(9)), "folded");
    click(a.cx(), &format!("agent-preview-more-{edit}-0"));
    assert!(rig::shown(a.cx(), &line(9)), "opened");

    // Lines came in above the edit since: the click finds the line where it is now.
    let file = a.rig.dir.path().join("project/n.txt");
    let now = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("above\n{now}")).unwrap();
    click(a.cx(), &line(2));
    let ws = a.rig.ws.clone();
    until(a.cx(), "n.txt at TWO", |cx| {
        ws.read_with(cx, |w, cx| {
            w.editors().read(cx).active().is_some_and(|v| {
                let v = v.read(cx);
                v.path.ends_with("n.txt") && v.cursor(cx).line == 2
            })
        })
    });
}

/// A turn says what it changed under its message, and the strip above the composer lists the task's files, reviews
/// them, puts them all back and, for a worktree task, accepts them all.
#[gpui_kit::test]
fn changed_files_show_in_the_session_and_go_back_or_into_the_project_at_once(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("a.txt", b"old\n"), ("b.txt", b"b\n")], true);
    let project = a.rig.project();
    let read = |name: &str| std::fs::read_to_string(project.join(name)).unwrap();
    a.new_task("echo nothing yet");
    assert!(!rig::shown(a.cx(), "agent-strip"), "nothing changed");
    a.turn("edit a.txt new");
    a.wait("the first file", |p| p.strip.len() == 1);
    let users = |a: &AgentRig| -> Vec<usize> {
        let user = |(i, e): (usize, &AgentEntry)| matches!(e, AgentEntry::User { .. }).then_some(i);
        a.entries().iter().enumerate().filter_map(user).collect()
    };
    let summary = |a: &AgentRig, i: usize| match &a.entries()[i] {
        AgentEntry::User { turn_summary, .. } => turn_summary.map(|s| (s.files, s.added, s.removed)),
        _ => None,
    };
    let sent = users(&a);
    a.wait("the summary", |p| {
        let entries = p.selected.as_ref().and_then(|id| p.entries.get(id));
        entries.is_some_and(|e| matches!(e[sent[1]], AgentEntry::User { turn_summary: Some(_), .. }))
    });
    assert_eq!((summary(&a, sent[0]), summary(&a, sent[1])), (None, Some((1, 1, 1))));
    assert!(!rig::shown(a.cx(), &format!("agent-turn-summary-{}", sent[0])));

    // The last turn's summary opens the Changes view on that turn.
    click(a.cx(), &format!("agent-turn-summary-{}", sent[1]));
    a.wait("the last turn", |p| {
        p.changes.as_ref().is_some_and(|c| c.view == ide_agent::AgentChangesView::LastTurn && c.files.len() == 1)
    });
    assert!(!rig::shown(a.cx(), "agent-strip"), "the view lists them itself");
    click(a.cx(), "agent-changes-toggle");

    a.turn("edit b.txt newer");
    a.wait("both files", |p| p.strip.len() == 2);
    assert!(!rig::shown(a.cx(), "agent-strip-accept"), "a local task has nothing to accept");
    click(a.cx(), "agent-strip-toggle");
    click(a.cx(), "agent-strip-file-1");
    let ws = a.rig.ws.clone();
    until(a.cx(), "the diff", |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab()).is_some_and(|(tab, _)| {
            tab.read_with(cx, |t, _| t.sides().is_some_and(|s| s.0 == "b\n" && s.1 == "newer\n"))
        })
    });
    click(a.cx(), "agent-strip-rollback");
    a.answer(None, "Cancel");
    assert_eq!((read("a.txt"), read("b.txt")), ("new\n".into(), "newer\n".into()), "it asks first");
    click(a.cx(), "agent-strip-rollback");
    a.answer(None, "Roll Back");
    a.wait("an empty strip", |p| p.strip.is_empty());
    assert_eq!((read("a.txt"), read("b.txt")), ("old\n".into(), "b\n".into()));

    a.update(|p, _, cx| p.select(None, cx));
    a.update(|p, _, cx| p.set_isolation(ide_agent::Isolation::Worktree, cx));
    a.wait("the branches", |p| p.branches.is_some());
    a.new_task("edit a.txt accepted");
    a.wait("the worktree's file", |p| p.strip.len() == 1);
    assert_eq!(read("a.txt"), "old\n");
    click(a.cx(), "agent-strip-accept");
    a.answer(None, "Accept");
    until(a.cx(), "the accepted file", |_| std::fs::read_to_string(project.join("a.txt")).unwrap() == "accepted\n");
}

/// A notice of the agent is a row of its own, not part of its reply.
#[gpui_kit::test]
fn an_agents_notice_is_a_row(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    a.turn("notice 3 memories");
    let row = index_of(&a, |e| matches!(e, AgentEntry::Notice { .. }));
    assert_eq!(
        a.entries()[row],
        AgentEntry::Notice {
            title: "Memory injected".into(),
            description: "3 memories".into(),
            severity: "warning".into()
        }
    );
    assert!(rig::shown(a.cx(), &format!("agent-notice-{row}")));
    assert!(a.replies().is_empty(), "{:?}", a.replies());
}

/// View Options turns the meters and Claude Code's status line on and off; the line shows under the composer.
#[gpui_kit::test]
fn view_options_turn_meters_and_the_status_line_on_and_off(cx: &mut TestAppContext) {
    let settings = br#"{"statusLine": {"type": "command", "command": "printf '\\033[32mready\\033[0m now\\nmore'"}}"#;
    let mut a = agent_rig(cx, &[(".claude/settings.local.json", settings)], false);
    a.new_task("usage 50000 200000");
    assert!(rig::shown(a.cx(), "agent-context"));
    click(a.cx(), "agent-view-options");
    click(a.cx(), "agent-view-menu-0");
    a.wait("the setting", |p| !p.display.show_context_usage);
    assert!(!rig::shown(a.cx(), "agent-context"), "the meter is off");

    let backend = a.rig.ws.read_with(&a.rig.cx, |w, _| w.backend().clone());
    let call = a.update(|_, _, cx| {
        backend.call_trusted(cx, |host, w| async move {
            let agents = host.project(&w)?.agents.clone();
            let prompt = ide_agent::AgentPrompt { text: "status".into(), ..Default::default() };
            let new = ide_agent::NewAgentTask { prompt, provider: "claude".into(), idle: true, ..Default::default() };
            agents.create(new).await
        })
    });
    let created = std::rc::Rc::new(std::cell::RefCell::new(None));
    let slot = created.clone();
    a.cx().update(|_, cx| cx.spawn(async move |_| *slot.borrow_mut() = Some(call.await)).detach());
    until(a.cx(), "the Claude Code task", |_| created.borrow().is_some());
    let task = created.take().unwrap().unwrap().id;
    a.wait("the task listed", |p| p.task(&task).is_some());
    a.update(|p, _, cx| p.select(Some(task.clone()), cx));
    assert!(!rig::shown(a.cx(), "agent-statusline"), "off by default");
    a.update(|p, _, cx| p.view_command(3, cx));
    a.wait("the status line", |p| p.statusline_text().is_some());
    assert_eq!(a.read(|p, _| p.statusline_text()).as_deref(), Some("ready now"));
    assert!(rig::shown(a.cx(), "agent-statusline"));
    a.update(|p, _, cx| p.view_command(3, cx));
    a.wait("the setting", |p| !p.display.show_claude_status_line);
    assert!(!rig::shown(a.cx(), "agent-statusline"));
}

/// A task can be forked from a finished turn while its next one runs, and goes on.
#[gpui_kit::test]
fn a_running_task_forks_up_to_a_finished_turn(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[], false);
    let task = a.new_task("echo first");
    let reply = index_of(&a, |e| matches!(e, AgentEntry::Agent { .. }));
    let release = hold_turn(&a);
    a.send("stream 12");
    a.wait("the running turn", |p| {
        let entries = p.selected.as_ref().and_then(|id| p.entries.get(id));
        entries.is_some_and(|e| matches!(e.last(), Some(AgentEntry::Agent { text, .. }) if text.contains("tick")))
    });
    let running = a.entries().len() - 1;
    let offers = |a: &AgentRig, i: usize| {
        a.read(|p, _| p.message_actions(i).0.contains(&ide_gpui::agent::replies::MessageAction::Fork))
    };
    assert!(offers(&a, reply));
    assert!(!offers(&a, running), "the running turn has nothing finished to copy");
    a.update(|p, window, cx| {
        p.message_action(reply, ide_gpui::agent::replies::MessageAction::Fork, window, cx);
    });
    a.wait("the fork", |p| p.selected.as_deref().is_some_and(|s| s != task) && p.error.is_none());
    a.wait("its conversation", |p| p.selected.as_ref().is_some_and(|id| p.entries.contains_key(id)));
    assert_eq!(a.replies().len(), 1, "only the finished turn: {:?}", a.entries());
    let status = a.read(|p, _| p.task(&task).unwrap().status);
    assert_eq!(status, AgentStatus::Running, "the source goes on");
    release();
}

/// With "Attach Open File" on, the file in the editor is a chip in the composer and its path goes with the message,
/// unless the chip was removed.
#[gpui_kit::test]
fn the_open_file_goes_with_a_message(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("a.txt", b"a\n"), ("b.txt", b"b\n")], false);
    let open = |a: &mut AgentRig, name: &'static str| {
        let (ws, file) = (a.rig.ws.clone(), a.rig.project().join(name));
        a.cx().update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        let ws = a.rig.ws.clone();
        until(a.cx(), "the file open", |cx| {
            ws.read_with(cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path.ends_with(name)))
        });
        a.cx().run_until_parked();
    };
    open(&mut a, "a.txt");
    a.new_task("echo one");
    let sent = |a: &AgentRig| a.received("session/prompt").last().unwrap()["params"]["prompt"].to_string();
    assert!(!rig::shown(a.cx(), "agent-open-file"), "off by default");
    assert!(!sent(&a).contains("ide-context"));

    click(a.cx(), "agent-view-options");
    click(a.cx(), "agent-view-menu-5");
    a.wait("the setting", |p| p.display.attach_open_file);
    assert!(rig::shown(a.cx(), "agent-open-file"));
    a.turn("echo two");
    assert!(sent(&a).contains("<ide-context>") && sent(&a).contains("a.txt"), "{}", sent(&a));

    // Removed, it stays off until another file is shown.
    click(a.cx(), "agent-open-file-remove");
    a.turn("echo three");
    assert!(!sent(&a).contains("ide-context"), "{}", sent(&a));
    assert!(!rig::shown(a.cx(), "agent-open-file"));
    open(&mut a, "b.txt");
    assert!(rig::shown(a.cx(), "agent-open-file"));
    a.turn("echo four");
    assert!(sent(&a).contains("b.txt"), "{}", sent(&a));
}

/// Files dropped on the composer and files or pictures pasted into it are attached; copied text is still inserted.
#[gpui_kit::test]
fn dropped_and_pasted_files_are_attached(cx: &mut TestAppContext) {
    use gpui_kit::{ClipboardEntry, ClipboardItem, ExternalPaths, FileDropEvent, Image, ImageFormat};
    let mut a = agent_rig(cx, &[("a.txt", b"a\n"), ("b.txt", b"b\n")], true);
    let (one, two) = (a.rig.project().join("a.txt"), a.rig.project().join("b.txt"));
    let at = a.cx().debug_bounds("agent-composer").unwrap().center();
    a.cx().simulate_event(FileDropEvent::Entered { position: at, paths: ExternalPaths(vec![one.clone()].into()) });
    a.cx().simulate_event(FileDropEvent::Submit { position: at });
    a.cx().run_until_parked();
    assert_eq!(a.read(|p, _| p.files.clone()), std::slice::from_ref(&one));

    let paste = |a: &mut AgentRig, item: ClipboardItem| {
        a.cx().update(|_, cx| cx.write_to_clipboard(item));
        a.cx().dispatch_action(gpui_kit::component::input::Paste);
        a.cx().run_until_parked();
    };
    let paths = ExternalPaths(vec![two.clone()].into());
    paste(&mut a, ClipboardItem { entries: vec![ClipboardEntry::ExternalPaths(paths)] });
    assert_eq!(a.read(|p, _| p.files.clone()), [one, two]);
    paste(&mut a, ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, vec![1, 2, 3])));
    assert_eq!(a.read(|p, _| p.images.iter().map(|i| i.mime_type.clone()).collect::<Vec<_>>()), ["image/png"]);
    assert_eq!(a.composer_text(), "");
    paste(&mut a, ClipboardItem::new_string("plain".into()));
    assert_eq!(a.composer_text(), "plain");
}

/// A changed file dragged out of the Commit tool window onto the composer is attached.
#[gpui_kit::test]
fn a_changed_file_dragged_from_the_commit_window_is_attached(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, point};
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], true);
    let file = a.rig.project().join("README.md");
    std::fs::write(&file, "# demo\n\nMore notes.\n").unwrap();
    let ws = a.rig.ws.clone();
    let git = ws.read_with(a.cx(), |w, cx| w.git_bar().read(cx).git().clone());
    a.cx().update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    until(a.cx(), "the change", |cx| git.read_with(cx, |g, _| g.busy.is_none() && !g.changes.is_empty()));
    a.cx().update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Commit, window, cx)));
    rig::refresh(a.cx());

    let from = a.cx().debug_bounds("commit-file-README.md").unwrap().center();
    let to = a.cx().debug_bounds("agent-composer").unwrap().center();
    a.cx().simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    for step in 1..=4 {
        let part = step as f32 / 4.;
        let at = point(from.x + (to.x - from.x) * part, from.y + (to.y - from.y) * part);
        a.cx().simulate_mouse_move(at, MouseButton::Left, Modifiers::none());
    }
    a.cx().simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    a.cx().run_until_parked();
    assert_eq!(a.read(|p, _| p.files.clone()), [file]);
}

/// A new task's agent settings and Local or Worktree are there again the next time the project is opened.
#[gpui_kit::test]
fn new_task_settings_are_remembered(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], true);
    a.wait("the model picker", |p| p.config_options().iter().any(|o| o.id == "model"));
    a.update(|p, _, cx| p.choose_config("model", "smart".into(), cx));
    click(a.cx(), "agent-isolation");
    assert_eq!(a.read(|p, _| p.isolation), ide_agent::Isolation::Worktree);
    let provider = a.read(|p, _| p.provider.clone());

    let ws = a.rig.ws.clone();
    let (backend, overlay) = ws.read_with(a.cx(), |w, _| (w.backend().clone(), w.overlay().clone()));
    let next = a.cx().update(|window, cx| {
        let panel = cx.new(|cx| AgentPanel::new(backend, overlay, window, cx));
        panel.update(cx, |p, cx| p.attach(window, cx));
        panel
    });
    let probe = next.clone();
    until(a.cx(), "the agents", |cx| probe.read_with(cx, |p, _| !p.providers.is_empty()));
    next.update(a.cx(), |p, cx| p.load_catalog(cx));
    until(a.cx(), "the settings", |cx| {
        probe.read_with(cx, |p, _| {
            p.config_options().iter().any(|o| o.id == "model" && o.current.as_deref() == Some("smart"))
        })
    });
    assert_eq!(
        next.read_with(a.cx(), |p, _| (p.isolation, p.provider.clone())),
        (ide_agent::Isolation::Worktree, provider)
    );
}

/// The font size actions change the conversation's text while the Agent window has the focus, and the chat font
/// settings decide what it starts from.
#[gpui_kit::test]
fn the_conversation_text_has_its_own_size(cx: &mut TestAppContext) {
    use ide_gpui::viewopts::{IncreaseFontSize, ResetFontSize};
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], true);
    a.new_task("echo some words");
    let height = |a: &mut AgentRig| {
        rig::refresh(a.cx());
        a.cx().debug_bounds("agent-entry-1").unwrap().size.height
    };
    let normal = height(&mut a);
    a.type_keys("");
    for _ in 0..6 {
        a.cx().dispatch_action(IncreaseFontSize);
    }
    a.cx().run_until_parked();
    assert!(height(&mut a) > normal);
    a.cx().dispatch_action(ResetFontSize);
    a.cx().run_until_parked();
    assert_eq!(height(&mut a), normal);

    let ws = a.rig.ws.clone();
    let backend = ws.read_with(a.cx(), |w, _| w.backend().clone());
    for (key, value) in [("agents.chatUseUiFont", "false"), ("agents.chatFontSize", "24")] {
        use ide_workspace::SettingsScope::Global;
        ide_host::ops::project::settings_set(&backend.host, &backend.window, Global, key.into(), value.into()).unwrap();
    }
    a.update(|p, _, cx| p.load_display(cx));
    a.wait("the size", |p| p.chat_size() == gpui_kit::px(24.));
    assert!(height(&mut a) > normal);
}

/// Go to Turn lists the messages of the conversation and scrolls to the one picked.
#[gpui_kit::test]
fn a_turn_is_picked_from_the_outline(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], true);
    a.new_task("echo first question");
    for n in 0..12 {
        a.turn(&format!("echo question {n}"));
    }
    rig::refresh(a.cx());
    assert!(a.cx().debug_bounds("agent-entry-0").is_none(), "the start is scrolled away");
    click(a.cx(), "agent-view-options");
    click(a.cx(), "agent-view-menu-6");
    let ws = a.rig.ws.clone();
    let chooser = ws.read_with(a.cx(), |w, _| w.chooser().clone());
    assert!(chooser.read_with(a.cx(), |c, _| c.is_open()));
    a.cx().simulate_input("first");
    assert_eq!(
        chooser.read_with(a.cx(), |c, _| c.selected_label().map(str::to_owned)).as_deref(),
        Some("echo first question")
    );
    a.cx().simulate_keystrokes("enter");
    rig::refresh(a.cx());
    assert!(a.cx().debug_bounds("agent-entry-0").is_some());
}

#[gpui_kit::test]
fn a_task_a_plugin_starts_waits_with_its_prompt_in_the_message_field(cx: &mut TestAppContext) {
    let mut a = agent_rig(cx, &[("README.md", b"# demo\n")], false);
    // The fixture asks for no permission to start tasks: a copy that does.
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/misbehave");
    let plugin = a.rig.dir.path().join("starter");
    std::fs::create_dir_all(plugin.join("dist")).unwrap();
    std::fs::copy(from.join("dist/plugin.wasm"), plugin.join("dist/plugin.wasm")).unwrap();
    let manifest = std::fs::read_to_string(from.join("plugin.toml")).unwrap();
    let manifest = manifest
        .replace("required = [\"project.read\"]", "required = [\"project.read\", \"agents\"]")
        .replace("engines.openidea = \"^1.0\"", "engines.openidea = \"^1.21\"");
    std::fs::write(plugin.join("plugin.toml"), manifest).unwrap();
    let ws = a.rig.ws.clone();
    a.cx().update(|window, cx| ws.update(cx, |w, cx| w.install_plugin(plugin, window, cx)));
    let overlay = ws.read_with(a.cx(), |w, _| w.overlay().clone());
    let o = overlay.clone();
    until(a.cx(), "the consent question", |cx| o.read_with(cx, |o, _| o.title().is_some()));
    a.cx().update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install", window, cx)));
    until(a.cx(), "its commands", |cx| cx.read(|cx| !ide_gpui::plugins::commands(cx).is_empty()));

    a.type_text("a note for no task");
    let provider = a.read(|p, _| p.provider.clone()).unwrap();
    let run = ide_gpui::plugins::ui::RunCommand {
        plugin: "misbehave".into(),
        command: "start-task".into(),
        arg: Some(format!("{provider} look at the README")),
        ..Default::default()
    };
    a.cx().update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    a.wait("the plugin's task", |p| p.selected_task().is_some_and(|t| t.title == "look at the README"));
    a.cx().run_until_parked();
    assert_eq!(a.composer_text(), "look at the README");
    assert_eq!(a.status(), Some(AgentStatus::Ready));
    assert!(a.entries().is_empty(), "nothing is sent before the user does");
    a.update(|p, _, cx| p.select(None, cx));
    a.cx().run_until_parked();
    assert_eq!(a.composer_text(), "a note for no task", "what was being typed is kept");
}
