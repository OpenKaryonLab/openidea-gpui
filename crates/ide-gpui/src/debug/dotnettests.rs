//! Debugging .NET tests: the run starts test hosts that wait, and netcoredbg attaches to each one its output announces
//! (a solution or a project with several target frameworks has more than one). The results stay in the Run tab.

use super::*;
use ide_dap::attach::{AttachKind, AttachableProcess};
use std::cell::RefCell;

/// Stops the test run a session belongs to; the sessions of one run share it.
pub(super) type StopTests = Rc<RefCell<Option<crate::run::StopAndroidRun>>>;

impl Debugger {
    pub(super) fn start_dotnet_tests(
        &mut self,
        config: ide_run::RunConfig,
        root: PathBuf,
        run: Entity<Run>,
        cx: &mut Context<Self>,
    ) {
        self.show(cx);
        self.starting = true;
        let stale: Vec<DebugSessionId> = self
            .sessions
            .iter()
            .filter(|s| s.config.as_ref().is_some_and(|c| c.id == config.id))
            .map(|s| s.id)
            .collect();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            stop_and_wait(&host, &w, &stale).await?;
            // Asked before the tests start: they would wait for a debugger that can't come.
            Ok(missing_tool(&host, &w, "netcoredbg").await)
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            match task.await {
                Ok(None) => {}
                Ok(Some(info)) => {
                    let missing = Ok(Started::Missing(Box::new(info)));
                    this.update(cx, |this, cx| this.started(missing, Some(config), cx)).ok();
                    return;
                }
                Err(e) => {
                    this.update(cx, |this, cx| this.started(Err(e), Some(config), cx)).ok();
                    return;
                }
            }
            let (tx, mut hosts) = futures::channel::mpsc::unbounded();
            let start = config.clone();
            let Ok(stop) = this.update(cx, |_, cx| run.update(cx, |r, cx| r.start_dotnet_tests(start, tx, cx))) else {
                return;
            };
            let stop: StopTests = Rc::new(RefCell::new(Some(stop)));
            let mut seen = Vec::new();
            while let Some(pid) = hosts.next().await {
                if !seen.contains(&pid) {
                    seen.push(pid);
                    let (config, stop) = (config.clone(), stop.clone());
                    this.update(cx, |this, cx| this.attach_test_host(config, &root, pid, stop, cx)).ok();
                }
            }
            if seen.is_empty() {
                let none =
                    IdeError::unavailable("the run ended without starting a test host that waits for a debugger");
                this.update(cx, |this, cx| this.started(Err(none), Some(config), cx)).ok();
            }
        })
        .detach();
        cx.notify();
    }

    fn attach_test_host(
        &mut self,
        config: ide_run::RunConfig,
        root: &Path,
        pid: u32,
        stop: StopTests,
        cx: &mut Context<Self>,
    ) {
        let process = AttachableProcess {
            pid,
            name: config.name.clone(),
            command_line: String::new(),
            kind: AttachKind::Dotnet,
            adapter: "netcoredbg".into(),
            host: None,
            port: None,
        };
        let mut launch = crate::attachdlg::launch(&process, Some(root));
        let files = self.breakpoints.read(cx).for_host();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let settings = crate::backend::effective_settings(&host, &w).debugger;
            crate::python::apply_debugger_settings(&mut launch, &settings);
            ops::debug::debug_replace_breakpoints(&host, &w, files).await?;
            Ok(Started::Session(ops::debug::debug_start(&host, &w, launch).await?, None, None))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match &result {
                    Ok(Started::Session(id, ..)) if !this.ended.contains(id) => {
                        this.session_mut(*id).stop_tests = Some(stop);
                    }
                    Ok(_) => {}
                    // Nothing else lets the waiting host go.
                    Err(_) => {
                        if let Some(stop) = stop.take() {
                            stop(cx);
                        }
                    }
                }
                this.started(result, Some(config), cx);
            })
            .ok();
        })
        .detach();
    }
}
