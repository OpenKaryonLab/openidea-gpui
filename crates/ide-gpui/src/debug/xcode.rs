//! Debug an Xcode scheme by attaching LLDB to the app suspended by simctl.
use super::*;
use ide_core::RunId;
use serde_json::json;

fn attach(name: String, root: PathBuf, run: RunId, pid: u32) -> ide_dap::LaunchConfig {
    ide_dap::LaunchConfig {
        name,
        adapter: "lldb-dap".into(),
        request: "attach".into(),
        program: None,
        args: vec![],
        cwd: Some(root.into()),
        env: BTreeMap::new(),
        extra_json: Some(
            json!({
                "pid": pid,
                (ide_dap::RUN_LINK): run,
                "sourceMap": [["/tmp", "/private/tmp"], ["/var", "/private/var"], ["/etc", "/private/etc"]]
            })
            .to_string(),
        ),
    }
}

impl Debugger {
    pub(super) fn start_xcode(
        &mut self,
        config: ide_run::RunConfig,
        root: PathBuf,
        run: Entity<Run>,
        cx: &mut Context<Self>,
    ) {
        if !cfg!(target_os = "macos") {
            return self.fail("Xcode debugging requires macOS and an iOS simulator.".into(), cx);
        }
        self.starting = true;
        let stale: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| s.config.as_ref().is_some_and(|c| c.id == config.id))
            .map(|s| s.id)
            .collect();
        let task = self.backend.call_trusted(cx, move |host, w| async move { stop_and_wait(&host, &w, &stale).await });
        cx.spawn(async move |this, cx| {
            let mut owned = None;
            let result = async {
                task.await?;
                let pending = this
                    .update(cx, |_, cx| run.update(cx, |r, cx| r.start_xcode_debug(config.clone(), cx)))
                    .map_err(|_| IdeError::cancelled())?
                    .map_err(IdeError::unavailable)?;
                let id = pending.id.await.map_err(|_| IdeError::unavailable("The Xcode run did not start."))?;
                owned = Some(id);
                let pid = pending
                    .pid
                    .await
                    .map_err(|_| IdeError::unavailable("The Xcode run ended without a simulator app pid."))?;
                let launch = attach(config.name.clone(), root, id, pid);
                this.update(cx, |d, cx| {
                    if !run.update(cx, |r, _| r.link_xcode(id, None)) {
                        return Err(IdeError::cancelled());
                    }
                    let files = d.breakpoints.read(cx).for_host();
                    d.show(cx);
                    Ok(d.backend.call_trusted(cx, move |host, w| async move {
                        ops::debug::debug_replace_breakpoints(&host, &w, files).await?;
                        Ok(Started::Session(ops::debug::debug_start(&host, &w, launch).await?, None, None))
                    }))
                })
                .map_err(|_| IdeError::cancelled())??
                .await
            }
            .await;
            this.update(cx, |d, cx| {
                if let Some(id) = owned {
                    match &result {
                        Ok(Started::Session(session, ..)) if !d.ended.contains(session) => {
                            if run.update(cx, |r, _| r.link_xcode(id, Some(*session))) {
                                let weak = run.downgrade();
                                d.session_mut(*session).stop_run = Some(Box::new(move |cx| {
                                    weak.update(cx, |r, cx| r.finish_xcode(id, cx)).ok();
                                }));
                            } else {
                                // Stop or close while LLDB was attaching.
                                d.stop_session(*session, cx);
                            }
                        }
                        _ => run.update(cx, |r, cx| r.finish_xcode(id, cx)),
                    }
                }
                d.started(result, Some(config), cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn xcode_attach_links_only_the_suspended_simulator_run() {
        let launch = attach("Counter".into(), "/tmp/Counter".into(), RunId(21), 80422);
        assert_eq!(launch.adapter, "lldb-dap");
        assert_eq!(launch.request, "attach");
        assert_eq!(launch.program, None);
        let args = ide_dap::launch_arguments(&launch).unwrap();
        assert_eq!(args["pid"], 80422);
        assert_eq!(args[ide_dap::RUN_LINK], json!(RunId(21)));
        assert_eq!(
            args["sourceMap"],
            json!([["/tmp", "/private/tmp"], ["/var", "/private/var"], ["/etc", "/private/etc"]])
        );
    }
}
