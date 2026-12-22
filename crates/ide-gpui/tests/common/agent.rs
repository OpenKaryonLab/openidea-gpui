//! The Agent window's test rig: a project with the scripted ACP agent (`fake_acp.py`) registered as a custom agent and
//! picked for new tasks, and helpers to send, wait and click.

use crate::common::{Rig, rig_prepared};
use gpui_kit::{App, Context, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, Window, point, px};
use ide_agent::{AgentEntry, AgentStatus, AgentTask, CustomAgentInput};
use ide_gpui::agent::AgentPanel;
use ide_gpui::workspace::ToolId;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

pub const AGENT: &str = "Scripted Agent";

pub struct AgentRig {
    pub rig: Rig,
    pub panel: Entity<AgentPanel>,
    /// Every message the scripted agent received, one JSON object a line.
    pub log: PathBuf,
}

pub fn script(name: &str) -> String {
    format!("{}/tests/common/{name}", env!("CARGO_MANIFEST_DIR"))
}

/// Makes `dir` a git repository with everything in it committed.
pub fn git_init(dir: &Path) {
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "initial"]);
}

/// A trusted project holding `files` (a git repository when `git`), with the Agent window open and the scripted agent
/// picked for new tasks.
pub fn agent_rig(cx: &mut TestAppContext, files: &[(&str, &[u8])], git: bool) -> AgentRig {
    let mut rig = rig_prepared(cx, files, false, |project| {
        if git {
            git_init(project);
        }
    });
    rig.trust();
    let log = rig.dir.path().join("fake_acp.log");
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    backend
        .host
        .runtime
        .block_on(ide_host::ops::agent::agent_custom_save(
            &backend.host,
            &backend.window,
            CustomAgentInput {
                id: "scripted".into(),
                base: None,
                name: AGENT.into(),
                command: "python3".into(),
                args: vec![script("fake_acp.py"), log.display().to_string()],
                env: Default::default(),
            },
        ))
        .unwrap();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Agent, window, cx)));
    let panel = ws.read_with(&rig.cx, |w, _| w.agent_panel());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.load_providers(cx)));
    let probe = panel.clone();
    rig.until("the scripted agent", |cx| probe.read_with(cx, |p, _| p.providers.iter().any(|a| a.name == AGENT)));
    let id = panel.read_with(&rig.cx, |p, _| p.providers.iter().find(|a| a.name == AGENT).unwrap().id.clone());
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.provider = Some(id);
            cx.notify()
        })
    });
    // The agent's settings come in on their own and re-flow the composer's rows; tests start once they are in.
    rig.cx.run_until_parked();
    let probe = panel.clone();
    rig.until("the scripted agent's settings", |cx| {
        probe.read_with(cx, |p, _| {
            p.catalog.as_ref().is_some_and(|catalog| Some(&catalog.provider) == p.provider.as_ref())
        })
    });
    // On shared Linux hosts a polling fallback warning can cover the composer
    // for the entire inactive test window. Dismiss just this startup balloon,
    // keeping its log entry and all agent notifications.
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|_, cx| {
        overlay.update(cx, |o, cx| {
            let warnings: Vec<_> = o
                .balloons()
                .into_iter()
                .filter(|b| b.text.starts_with("External file changes sync may be slow") && b.text.contains("inotify"))
                .map(|b| b.id)
                .collect();
            for id in warnings {
                o.dismiss_balloon(id, cx);
            }
        })
    });
    AgentRig { rig, panel, log }
}

pub fn until(cx: &mut VisualTestContext, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done(cx) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Lays the window out again so selectors of what just appeared are found.
pub fn refresh(cx: &mut VisualTestContext) {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

pub fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    refresh(cx);
    let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    cx.debug_bounds(selector).is_some()
}

pub fn right_click(cx: &mut VisualTestContext, selector: &str) {
    refresh(cx);
    let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
}

/// Puts the pointer over `selector`, so what shows on hover is drawn.
pub fn hover(cx: &mut VisualTestContext, selector: &str) {
    refresh(cx);
    let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.run_until_parked();
    refresh(cx);
}

pub fn click(cx: &mut VisualTestContext, selector: &str) {
    click_with(cx, selector, Modifiers::default());
}

pub fn click_with(cx: &mut VisualTestContext, selector: &str, modifiers: Modifiers) {
    refresh(cx);
    let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    cx.simulate_click(at, modifiers);
    // The pointer leaves for the empty editor area, so no tooltip of what it clicked covers the next target.
    cx.simulate_mouse_move(point(px(300.), px(500.)), None, Modifiers::default());
    cx.run_until_parked();
}

impl AgentRig {
    pub fn cx(&mut self) -> &mut VisualTestContext {
        &mut self.rig.cx
    }

    /// Reads the panel.
    pub fn read<R>(&self, f: impl FnOnce(&AgentPanel, &App) -> R) -> R {
        self.panel.read_with(&self.rig.cx, f)
    }

    /// Changes the panel.
    pub fn update<R>(&mut self, f: impl FnOnce(&mut AgentPanel, &mut Window, &mut Context<AgentPanel>) -> R) -> R {
        let panel = self.panel.clone();
        self.rig.cx.update(|window, cx| panel.update(cx, |p, cx| f(p, window, cx)))
    }

    pub fn entries(&self) -> Vec<AgentEntry> {
        self.panel.read_with(&self.rig.cx, |p, _| {
            p.selected.as_ref().and_then(|id| p.entries.get(id)).cloned().unwrap_or_default()
        })
    }

    pub fn task(&self) -> Option<AgentTask> {
        self.panel.read_with(&self.rig.cx, |p, _| p.selected.as_deref().and_then(|id| p.task(id)).cloned())
    }

    pub fn status(&self) -> Option<AgentStatus> {
        self.task().map(|t| t.status)
    }

    pub fn replies(&self) -> Vec<String> {
        replies(&self.entries())
    }

    /// Types `text` in the composer.
    pub fn type_text(&mut self, text: &str) {
        let composer = self.panel.read_with(&self.rig.cx, |p, _| p.composer().clone());
        self.rig.cx.update(|window, cx| composer.update(cx, |c, cx| c.set_value(text, window, cx)));
    }

    /// Puts the focus in the composer and types `text` as keystrokes would.
    pub fn type_keys(&mut self, text: &str) {
        let composer = self.panel.read_with(&self.rig.cx, |p, _| p.composer().clone());
        self.rig.cx.update(|window, cx| composer.update(cx, |c, cx| c.focus(window, cx)));
        self.rig.cx.simulate_input(text);
    }

    pub fn composer_text(&self) -> String {
        self.read(|p, cx| p.composer().read(cx).value().to_string())
    }

    /// Sends `text` from the composer: to the shown task, or as a new task.
    pub fn send(&mut self, text: &str) {
        self.type_text(text);
        self.press_send();
    }

    /// Clicks Send until the composer's text is taken (a late settings row can move the button under the pointer).
    fn press_send(&mut self) {
        self.click_until("agent-send", "the message taken", |p, cx| p.composer().read(cx).value().is_empty());
    }

    /// Waits until the shown task's turn ends and nothing waits for an answer.
    pub fn settled(&mut self, what: &str) {
        let panel = self.panel.clone();
        until(&mut self.rig.cx, what, |cx| {
            panel.read_with(cx, |p, _| {
                let Some(id) = p.selected.as_deref() else { return false };
                let ready = p.task(id).is_some_and(|t| t.status == AgentStatus::Ready);
                ready && !p.entries.get(id).is_some_and(|e| pending_permission(e))
            })
        });
    }

    /// Sends `text` and waits for the turn to end.
    pub fn turn(&mut self, text: &str) {
        self.type_text(text);
        self.turn_typed(text);
    }

    /// Sends what the composer holds and waits for the turn to end.
    pub fn turn_typed(&mut self, what: &str) {
        let before = self.entries().len();
        self.press_send();
        // The prompt and something after it: the task's earlier Ready no longer counts.
        self.wait("the turn to start", |p| {
            let Some(id) = p.selected.as_deref() else { return false };
            p.entries.get(id).is_some_and(|e| e.len() > before + 1)
                || p.task(id).is_some_and(|t| t.status == AgentStatus::Failed)
        });
        self.settled(what);
    }

    pub fn wait(&mut self, what: &str, mut done: impl FnMut(&AgentPanel) -> bool) {
        let panel = self.panel.clone();
        until(&mut self.rig.cx, what, |cx| {
            panel.read_with(cx, |p, _| {
                assert!(p.error.is_none(), "waiting for {what}: {:?}", p.error);
                done(p)
            })
        });
    }

    /// Clicks `selector` until `done` holds (a row that is still settling can move under the pointer).
    pub fn click_until(&mut self, selector: &str, what: &str, mut done: impl FnMut(&AgentPanel, &App) -> bool) {
        let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
        let deadline = Instant::now() + Duration::from_secs(60);
        let overlay = self.rig.ws.read_with(&self.rig.cx, |w, _| w.overlay().clone());
        loop {
            refresh(&mut self.rig.cx);
            if self.read(|p, cx| done(p, cx)) {
                return;
            }
            if Instant::now() >= deadline {
                let notices = overlay
                    .read_with(&self.rig.cx, |o, _| o.balloons().iter().map(|b| b.text.clone()).collect::<Vec<_>>());
                let error = self.read(|p, _| p.error.clone());
                panic!("clicking {selector} did not give {what}; error {error:?}, notifications {notices:?}");
            }
            // Hover can change the layout. Recheck the hit target before pressing the button,
            // and the result after draining events, before issuing a second click.
            if let Some(bounds) = self.rig.cx.debug_bounds(selector) {
                let at = bounds.center();
                self.rig.cx.simulate_mouse_move(at, None, Modifiers::default());
                refresh(&mut self.rig.cx);
                if self.read(|p, cx| done(p, cx)) {
                    return;
                }
                if self.rig.cx.debug_bounds(selector).is_some_and(|now| now.center() == at) {
                    self.rig.cx.simulate_click(at, Modifiers::default());
                    self.rig.cx.simulate_mouse_move(point(px(300.), px(500.)), None, Modifiers::default());
                    self.rig.cx.run_until_parked();
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Starts a new task with `text` from the task list and waits for its turn to end; its id.
    pub fn new_task(&mut self, text: &str) -> String {
        self.update(|p, _, cx| p.select(None, cx));
        self.turn(text);
        self.task().unwrap().id
    }

    /// The overlay's prompt is answered with `label` (and the text field set to `input`).
    pub fn answer(&mut self, input: Option<&str>, label: &str) {
        let overlay = self.rig.ws.read_with(&self.rig.cx, |w, _| w.overlay().clone());
        if let Some(text) = input {
            let field = overlay.read_with(&self.rig.cx, |o, _| o.input().cloned()).expect("a text field");
            self.rig.cx.update(|window, cx| field.update(cx, |f, cx| f.set_value(text, window, cx)));
        }
        self.rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
        self.rig.cx.run_until_parked();
    }

    /// The messages the scripted agent received with `method`.
    pub fn received(&self, method: &str) -> Vec<serde_json::Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|m| m["method"] == method)
            .collect()
    }
}

pub fn pending_permission(entries: &[AgentEntry]) -> bool {
    entries.iter().any(|e| matches!(e, AgentEntry::Permission { chosen: None, .. }))
}

pub fn replies(entries: &[AgentEntry]) -> Vec<String> {
    entries.iter().filter_map(|e| if let AgentEntry::Agent { text } = e { Some(text.clone()) } else { None }).collect()
}
