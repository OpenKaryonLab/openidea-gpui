//! Attach to a running app without installing it or stopping it on detach.
use crate::chooser::{Item, Picked};
use crate::prompt::Level;
use crate::workspace::Workspace;
use gpui_kit::*;
use ide_core::cli_process::{CliTool, Decoding};
use ide_core::{IdeError, IdeResult};
use ide_host::ops;
use ide_run::RunConfig;
use std::collections::HashSet;
use std::process::Command;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

fn adb(serial: &str, args: &[&str]) -> IdeResult<String> {
    let executable = ide_android::adb_executable().ok_or_else(|| IdeError::unavailable("adb not found"))?;
    let mut command = Command::new(executable);
    command.args(["-s", serial]).args(args);
    let out = CliTool::new("adb", Decoding::ToolOutput).run(command, Duration::from_secs(5), None)?;
    if !out.success {
        return Err(IdeError::unavailable(format!("adb {}: {}", args[0], out.stderr.trim())));
    }
    Ok(out.stdout)
}

pub fn debuggable(serial: &str) -> IdeResult<Vec<(i32, String)>> {
    let pids: HashSet<i32> = adb(serial, &["jdwp"])?.lines().filter_map(|s| s.trim().parse().ok()).collect();
    let mut list = ide_android::processes(serial)?;
    list.retain(|(pid, _)| *pid > 0 && pids.contains(pid));
    Ok(list)
}

// SIGTERM skips the drop of the UI sessions. The shutdown owner removes those forwards too.
static LIVE: Mutex<Vec<Weak<Forward>>> = Mutex::new(Vec::new());

pub struct Forward {
    serial: String,
    port: u16,
    active: Mutex<bool>,
}

impl Forward {
    pub fn open(serial: String, process: &(i32, String)) -> IdeResult<Arc<Self>> {
        let verify = || {
            if debuggable(&serial)?.contains(process) {
                Ok(())
            } else {
                Err(IdeError::unavailable("The selected Android process is no longer debuggable."))
            }
        };
        verify()?;
        let out = adb(&serial, &["forward", "tcp:0", &format!("jdwp:{}", process.0)])?;
        let port = out
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .ok_or_else(|| IdeError::unavailable("adb returned an invalid forwarded port"))?;
        let forward = Arc::new(Self { serial: serial.clone(), port, active: Mutex::new(true) });
        {
            let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
            live.retain(|weak| weak.strong_count() > 0);
            live.push(Arc::downgrade(&forward));
        }
        verify()?;
        Ok(forward)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    fn remove(&self) {
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if *active {
            remove_forward(&self.serial, self.port);
            *active = false;
        }
    }
}

fn remove_forward(serial: &str, port: u16) {
    if let Err(e) = adb(serial, &["forward", "--remove", &format!("tcp:{port}")]) {
        tracing::warn!("could not remove Android JDWP forward: {e}");
    }
}

impl Drop for Forward {
    fn drop(&mut self) {
        // The last owner can be the UI thread (a session the debugger let go of): adb runs on its own thread.
        let active = self.active.get_mut().unwrap_or_else(|e| e.into_inner());
        if std::mem::take(active) {
            let (serial, port) = (std::mem::take(&mut self.serial), self.port);
            let spawned = std::thread::Builder::new()
                .name("adb-forward-remove".into())
                .spawn(move || remove_forward(&serial, port));
            if let Err(e) = spawned {
                tracing::warn!("could not remove Android JDWP forward: {e}");
            }
        }
    }
}

pub(crate) fn close_all() {
    let live = std::mem::take(&mut *LIVE.lock().unwrap_or_else(|e| e.into_inner()));
    for forward in live.into_iter().filter_map(|f| f.upgrade()) {
        forward.remove();
    }
}

pub fn choose(ws: &Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().filter(|p| p.trusted).map(|p| p.root.clone()) else {
        return;
    };
    let run = ws.run_bar().read(cx).run().read(cx);
    let configs: Vec<_> = run.configs().iter().filter(|c| c.kind == "android").cloned().collect();
    if configs.is_empty() {
        return;
    }
    let serial = ws.logcat().read(cx).android_serial().map(str::to_owned);
    let task = ws.backend().call_trusted(cx, move |_, _| async move {
        ops::blocking(move || {
            let serial = match serial {
                Some(s) => s,
                None => {
                    let mut devices = ide_android::devices()?.into_iter().filter(|d| d.is_online());
                    let Some(d) = devices.next() else {
                        return Err(IdeError::unavailable("No Android device connected."));
                    };
                    if devices.next().is_some() {
                        return Err(IdeError::unavailable("Choose an Android device in Logcat first."));
                    }
                    d.serial
                }
            };
            let list = debuggable(&serial)?;
            if list.is_empty() {
                return Err(IdeError::unavailable("No debuggable Android processes on this device."));
            }
            Ok((serial, list))
        })
        .await
    });
    cx.spawn_in(window, async move |ws, cx| {
        let result = task.await;
        ws.update_in(cx, |ws, window, cx| {
            if !ws.project().is_some_and(|p| p.trusted && p.root == root) {
                return;
            }
            let (serial, list) = match result {
                Ok(found) => found,
                Err(e) => return ws.notify(Level::Error, e.message, cx),
            };
            let items = list
                .iter()
                .map(|(pid, name)| Item::new(name.clone()).detail(format!("PID {pid} • {serial}")).icon("debug"))
                .collect();
            let me = cx.weak_entity();
            ws.chooser().update(cx, |chooser, cx| {
                chooser.show(
                    "Attach Debugger to Android Process",
                    "Process name or PID",
                    items,
                    false,
                    move |picked, _, cx| {
                        let Picked::Item(i) = picked else { return };
                        let Some(process) = list.get(i) else { return };
                        let package = process.1.split(':').next().unwrap_or_default();
                        let config = configs
                            .iter()
                            .find(|c| c.extras.params.get("package").is_some_and(|s| s == package))
                            .unwrap_or(&configs[0]);
                        me.update(cx, |ws, cx| {
                            if ws.project().is_some_and(|p| p.trusted && p.root == root) {
                                attach(ws, config.clone(), serial.clone(), process.clone(), cx);
                            }
                        })
                        .ok();
                    },
                    window,
                    cx,
                )
            });
        })
        .ok();
    })
    .detach();
}

pub fn attach(
    ws: &Workspace,
    mut config: RunConfig,
    serial: String,
    process: (i32, String),
    cx: &mut Context<Workspace>,
) {
    let Some(root) = ws.project().filter(|p| p.trusted).map(|p| p.root.clone()) else {
        return;
    };
    config.name = format!("{} ({})", process.1, process.0);
    config.id = "android:attach".into();
    let task = ws
        .backend()
        .call_trusted(cx, move |_, _| async move { ops::blocking(move || Forward::open(serial, &process)).await });
    cx.spawn(async move |ws, cx| {
        let result = task.await;
        ws.update(cx, |ws, cx| {
            if !ws.project().is_some_and(|p| p.trusted && p.root == root) {
                return;
            }
            let forward = match result {
                Ok(f) => f,
                Err(e) => return ws.notify(Level::Error, e.message, cx),
            };
            let port = forward.port();
            let close: crate::run::StopAndroidRun = Box::new(move |cx| {
                cx.background_executor().spawn(async move { forward.remove() }).detach();
            });
            ws.debugger().update(cx, |d, cx| d.attach_android(config, root, port, close, cx));
        })
        .ok();
    })
    .detach();
}
