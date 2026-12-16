//! Debug a Go configuration on an SSH, Docker or Compose run target: see [`crate::godebugtarget`].
use super::*;
use crate::godebugtarget::{self as target, Event};
use crate::prompt::{Choice, Prompt};
use futures::StreamExt as _;
use ide_core::remote_settings::{RunTarget, RunTargetKind};
use std::cell::RefCell;

/// What a debug start of one configuration works with.
struct Go {
    config: ide_run::RunConfig,
    root: PathBuf,
    run: Entity<Run>,
    target: RunTarget,
}

/// How a start ends without a session.
enum End {
    /// The target has no Delve: the user is asked.
    Missing,
    /// The user ended it (Stop in Debug or in Run).
    Silent,
    Failed(IdeError),
}

impl Debugger {
    /// Stop in Debug can end this: a session is live, or a start on a run target is waiting.
    pub fn can_stop(&self) -> bool {
        self.is_live() || self.go_target.is_waiting()
    }

    pub(super) fn start_go_target(
        &mut self,
        config: ide_run::RunConfig,
        root: PathBuf,
        run: Entity<Run>,
        cx: &mut Context<Self>,
    ) {
        let id = target::target_of(&config).unwrap_or_default();
        let target = match ide_remote::service::run_target(&self.backend.effective(), id) {
            Ok(t) if t.kind == RunTargetKind::Wsl => {
                return self.fail("Go debugging on a WSL run target is not supported yet.".into(), cx);
            }
            Ok(t) => t,
            Err(e) => return self.fail(e.message, cx),
        };
        let plain = match target::run_config(&config, &root.to_string_lossy(), false) {
            Ok(plain) => plain,
            Err(why) => return self.fail(why, cx),
        };
        if self.go_target.approved(&config, &target) {
            return self.launch_go_target(Go { config, root, run, target }, false, cx);
        }
        let (answered, declined) = futures::channel::oneshot::channel();
        let report = Rc::new(RefCell::new(self.report.take()));
        let debugger = cx.entity();
        let prompt = target::first_run(&config, &plain, &target, {
            let (config, root, run, target, report) =
                (config.clone(), root.clone(), run.clone(), target.clone(), report.clone());
            Choice::new("Debug", move |_, _, cx| {
                answered.send(()).ok();
                debugger.update(cx, |d, cx| {
                    if d.starting {
                        return d.go_target_busy(&report, cx);
                    }
                    d.report = report.borrow_mut().take();
                    d.go_target.approve(&config, &target);
                    d.launch_go_target(Go { config, root, run, target }, false, cx)
                })
            })
        });
        self.ask_go_target(prompt, declined, report, cx);
    }

    /// Asks `prompt`, which keeps the agent's `report` until an answer hands it back; `declined` ends without a value
    /// when the answer that goes on was not chosen (Cancel, Escape), and the report is answered then.
    fn ask_go_target(
        &self,
        prompt: Prompt,
        declined: futures::channel::oneshot::Receiver<()>,
        report: Rc<RefCell<Option<DebugReport>>>,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.clone() else { return };
        let (Some(handle), Ok(overlay)) =
            (Workspace::window_of(&workspace, cx), workspace.read_with(cx, |w, _| w.overlay().clone()))
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            handle.update(cx, |_, window, cx| overlay.update(cx, |o, cx| o.ask(prompt, window, cx))).ok();
            if declined.await.is_err()
                && let Some(report) = report.borrow_mut().take()
            {
                this.update(cx, |_, cx| report(Err("Debugging was cancelled".into()), cx)).ok();
            }
        })
        .detach();
    }

    /// Another debug started while the prompt was open: its agent report stays, the prompt's own is answered.
    fn go_target_busy(&mut self, report: &RefCell<Option<DebugReport>>, cx: &mut Context<Self>) {
        if let Some(report) = report.borrow_mut().take() {
            report(Err("A debug session is already starting".into()), cx);
        }
    }

    /// Tells the agent that waits for this debug start (MCP), if one does, how it ended.
    fn go_target_answer(&mut self, result: Result<Option<DebugSessionId>, String>, cx: &mut Context<Self>) {
        if let Some(report) = self.report.take() {
            report(result, cx);
        }
    }

    /// Starts the run under Delve, waits for its port and attaches. `install`: the user allowed installing Delve.
    fn launch_go_target(&mut self, go: Go, install: bool, cx: &mut Context<Self>) {
        if self.starting {
            return;
        }
        let launch = match target::run_config(&go.config, &go.root.to_string_lossy(), install) {
            Ok(launch) => launch,
            Err(why) => return self.fail(why, cx),
        };
        self.starting = true;
        self.message = None;
        self.missing = None;
        self.show(cx);
        let stale: Vec<DebugSessionId> = self
            .sessions
            .iter()
            .filter(|s| s.config.as_ref().is_some_and(|c| c.id == go.config.id))
            .map(|s| s.id)
            .collect();
        let stopped =
            self.backend.call_trusted(cx, move |host, w| async move { stop_and_wait(&host, &w, &stale).await });
        let (events, mut announced, cancelled) = self.go_target.begin();
        let watch = target::Watch::new(events.clone(), launch, cancelled);
        cx.spawn(async move |this, cx| {
            // Started when the target names the project folder: Delve is about to build the program.
            let mut limit = None;
            if let Err(e) = stopped.await {
                this.update(cx, |d, cx| d.go_target_over(Err(End::Failed(e)), go, None, cx)).ok();
                return;
            }
            let Ok(stop) = this.update(cx, |d, cx| {
                d.intel.update(cx, |i, cx| i.show(ToolId::Run, cx));
                go.run.update(cx, |r, cx| r.start_delve(go.config.clone(), watch, cx))
            }) else {
                return;
            };
            let mut folder = None;
            let ready = loop {
                match announced.next().await {
                    Some(Event::Folder(f)) => {
                        folder = Some(f);
                        limit.get_or_insert_with(|| {
                            let timer = cx.background_executor().timer(target::READY_LIMIT);
                            let events = events.clone();
                            cx.background_executor().spawn(async move {
                                timer.await;
                                events.unbounded_send(Event::Timeout).ok();
                            })
                        });
                    }
                    Some(Event::Port(port)) => break Ok(port),
                    Some(Event::Missing) => break Err(End::Missing),
                    Some(Event::Ended(Some(exit))) if !exit.stopped => {
                        let code = exit.code.map_or(String::new(), |c| format!(" (exit code {c})"));
                        let why = format!("the run ended before Delve was ready{code}; see its output in Run");
                        break Err(End::Failed(IdeError::unavailable(why)));
                    }
                    Some(Event::Ended(_)) | Some(Event::Cancelled) | None => break Err(End::Silent),
                    Some(Event::Timeout) => {
                        let minutes = target::READY_LIMIT.as_secs() / 60;
                        let why = format!("Delve was not ready within {minutes} minutes; see its output in Run");
                        break Err(End::Failed(IdeError::unavailable(why)));
                    }
                }
            };
            drop(limit);
            let end = match (ready, folder) {
                (Ok(port), Some(folder)) => {
                    let launch = target::attach(&go.config, go.root.clone(), &folder, port);
                    match this.update(cx, |d, cx| d.attach_go_target(launch, cx)) {
                        Ok(attached) => attached.await.map_err(End::Failed),
                        Err(_) => return,
                    }
                }
                (Ok(_), None) => Err(End::Failed(IdeError::unavailable("the run did not name the project folder"))),
                (Err(end), _) => Err(end),
            };
            this.update(cx, |d, cx| d.go_target_over(end, go, Some(stop), cx)).ok();
        })
        .detach();
        cx.notify();
    }

    fn attach_go_target(
        &mut self,
        mut launch: ide_dap::LaunchConfig,
        cx: &mut Context<Self>,
    ) -> Task<IdeResult<Started>> {
        let files = self.breakpoints.read(cx).for_host();
        self.backend.call_trusted(cx, move |host, w| async move {
            crate::python::apply_debugger_settings(
                &mut launch,
                &crate::backend::effective_settings(&host, &w).debugger,
            );
            ops::debug::debug_replace_breakpoints(&host, &w, files).await?;
            ops::debug::debug_start(&host, &w, launch).await.map(|id| Started::Session(id, None, None))
        })
    }

    /// The start ended in `end`: a session owns the run from now on, else the run ends with the start.
    fn go_target_over(
        &mut self,
        end: Result<Started, End>,
        go: Go,
        stop: Option<crate::run::StopAndroidRun>,
        cx: &mut Context<Self>,
    ) {
        // Stop may have come while the attach was under way: that session is not wanted.
        let cancelled = self.go_target.finish();
        let end = match end {
            Ok(Started::Session(id, ..)) if cancelled => {
                self.stop_session(id, cx);
                Err(End::Silent)
            }
            Err(End::Failed(_)) if cancelled => {
                self.prune(cx);
                Err(End::Silent)
            }
            end => end,
        };
        let end = match (end, stop) {
            (Ok(Started::Session(id, ..)), Some(stop)) if !self.ended.contains(&id) => {
                self.session_mut(id).stop_run = Some(stop);
                self.show(cx);
                return self.started(Ok(Started::Session(id, None, None)), Some(go.config), cx);
            }
            (end, Some(stop)) => {
                stop(cx);
                end
            }
            (end, None) => end,
        };
        match end {
            Ok(started) => self.started(Ok(started), Some(go.config), cx),
            Err(End::Failed(e)) => self.started(Err(e), Some(go.config), cx),
            Err(End::Silent) => {
                self.starting = false;
                self.go_target_answer(Err("Debugging was stopped before it started".into()), cx);
                cx.notify();
            }
            Err(End::Missing) => {
                self.starting = false;
                cx.notify();
                let (answered, declined) = futures::channel::oneshot::channel();
                let report = Rc::new(RefCell::new(self.report.take()));
                let debugger = cx.entity();
                let prompt = {
                    let target = go.target.clone();
                    target::install_delve(
                        &target,
                        Choice::new("Install and Debug", {
                            let report = report.clone();
                            move |_, _, cx| {
                                answered.send(()).ok();
                                debugger.update(cx, |d, cx| {
                                    if d.starting {
                                        return d.go_target_busy(&report, cx);
                                    }
                                    d.report = report.borrow_mut().take();
                                    d.launch_go_target(go, true, cx)
                                })
                            }
                        }),
                    )
                };
                self.ask_go_target(prompt, declined, report, cx);
            }
        }
    }
}
