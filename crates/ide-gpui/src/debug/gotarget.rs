//! Debug a Go configuration on an SSH, Docker or Compose run target: see [`crate::godebugtarget`].
use super::*;
use crate::godebugtarget::{self as target, Event};
use crate::prompt::{Choice, Prompt};
use futures::StreamExt as _;
use ide_core::remote_settings::{RunTarget, RunTargetKind};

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
        let approved = self.go_target.approved(&config, &target);
        let prompt = target::first_run(&config, &plain, &target, {
            let debugger = cx.entity();
            let (config, root, run, target) = (config.clone(), root.clone(), run.clone(), target.clone());
            Choice::new("Debug", move |_, _, cx| {
                debugger.update(cx, |d, cx| {
                    d.go_target.approve(&config, &target);
                    d.launch_go_target(Go { config, root, run, target }, false, cx)
                })
            })
        });
        match approved {
            true => self.launch_go_target(Go { config, root, run, target }, false, cx),
            false => self.ask_go_target(prompt, cx),
        }
    }

    fn ask_go_target(&self, prompt: Prompt, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.clone() else { return };
        let (Some(handle), Ok(overlay)) =
            (Workspace::window_of(&workspace, cx), workspace.read_with(cx, |w, _| w.overlay().clone()))
        else {
            return;
        };
        cx.spawn(async move |_, cx| {
            handle.update(cx, |_, window, cx| overlay.update(cx, |o, cx| o.ask(prompt, window, cx))).ok();
        })
        .detach();
    }

    /// Starts the run under Delve, waits for its port and attaches. `install`: the user allowed installing Delve.
    fn launch_go_target(&mut self, go: Go, install: bool, cx: &mut Context<Self>) {
        if self.starting {
            return;
        }
        let plain = match target::run_config(&go.config, &go.root.to_string_lossy(), install) {
            Ok(plain) => plain,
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
        let (events, mut announced) = futures::channel::mpsc::unbounded();
        self.go_target.waiting(Some(events.clone()));
        let limit = {
            let events = events.clone();
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(target::READY_LIMIT).await;
                events.unbounded_send(Event::Timeout).ok();
            })
        };
        cx.spawn(async move |this, cx| {
            let _limit = limit;
            if let Err(e) = stopped.await {
                this.update(cx, |d, cx| d.go_target_over(Err(End::Failed(e)), go, None, cx)).ok();
                return;
            }
            let Ok(stop) = this.update(cx, |_, cx| go.run.update(cx, |r, cx| r.start_delve(plain, events, cx))) else {
                return;
            };
            let mut folder = None;
            let ready = loop {
                match announced.next().await {
                    Some(Event::Folder(f)) => folder = Some(f),
                    Some(Event::Port(port)) => break Ok(port),
                    Some(Event::Missing) => break Err(End::Missing),
                    Some(Event::Ended(Some(exit))) if !exit.stopped => {
                        let code = exit.code.map_or(String::new(), |c| format!(" (exit code {c})"));
                        let why = format!("the run ended before Delve was ready{code}; see its output in Run");
                        break Err(End::Failed(IdeError::unavailable(why)));
                    }
                    Some(Event::Ended(_)) | Some(Event::Cancelled) => break Err(End::Silent),
                    Some(Event::Timeout) | None => {
                        let limit = target::READY_LIMIT.as_secs();
                        let why = format!("Delve was not ready within {limit} seconds");
                        break Err(End::Failed(IdeError::unavailable(why)));
                    }
                }
            };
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
            match ops::debug::debug_start(&host, &w, launch).await {
                Ok(id) => Ok(Started::Session(id, None, None)),
                Err(e) => match missing_tool(&host, &w, "delve").await {
                    Some(info) => Ok(Started::Missing(Box::new(info))),
                    None => Err(e),
                },
            }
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
        self.go_target.waiting(None);
        let end = match (end, stop) {
            (Ok(Started::Session(id, ..)), Some(stop)) if !self.ended.contains(&id) => {
                self.session_mut(id).stop_run = Some(stop);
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
                cx.notify();
            }
            Err(End::Missing) => {
                self.starting = false;
                cx.notify();
                let debugger = cx.entity();
                let prompt = {
                    let target = go.target.clone();
                    target::install_delve(
                        &target,
                        Choice::new("Install and Debug", move |_, _, cx| {
                            debugger.update(cx, |d, cx| d.launch_go_target(go, true, cx))
                        }),
                    )
                };
                self.ask_go_target(prompt, cx);
            }
        }
    }
}
