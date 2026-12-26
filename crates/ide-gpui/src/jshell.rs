//! Tools › JShell Console: the `jshell` of a module's JDK in a Run tab on a terminal, with the module's compiled
//! classes, the modules it depends on and its libraries on the class path. The module is built first, as a launch of it
//! is. Rerun starts the same `jshell` again; the menu item builds the module once more.

use crate::jvmmodules::{self, JvmModule};
use crate::locale::{message, messages, text};
use crate::prompt::Level;
use crate::quick::{Item, ItemRun};
use crate::workspace::{ToolId, Workspace};
use gpui_kit::*;
use ide_core::{IdeError, IdeResult};
use ide_host::ops;
use ide_host::ops::java::JshellLaunch;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};

actions!(jshell, [ShowJshellConsole]);

/// Before the module's folder in the id of a console's run configuration, which is never saved.
pub const CONFIG_ID: &str = "jshell-console";

fn config(module: &JvmModule, command: String, args: Vec<String>, cwd: Option<PathBuf>) -> RunConfig {
    RunConfig {
        id: format!("{CONFIG_ID}:{}", module.dir),
        name: format!("JShell ({})", module.name),
        kind: "shell".into(),
        command,
        args,
        cwd: cwd.map(Into::into),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

pub fn console_config(root: &Path, module: &JvmModule, launch: JshellLaunch) -> RunConfig {
    let args =
        if launch.class_path.is_empty() { Vec::new() } else { vec!["--class-path".to_owned(), launch.class_path] };
    let mut config = config(module, launch.program, args, Some(root.join(&module.dir)));
    config.extras.emulate_terminal = true;
    // Local, whatever the default run target is: the paths are this machine's.
    config.extras.target = Some(String::new());
    config
}

/// The hint of a launch that found no JDK new enough for the module ("it needs JDK 21 or newer").
pub fn jdk_hint(hints: &[String]) -> Option<&String> {
    hints.iter().find(|h| h.split_once("needs JDK ").is_some_and(|(_, rest)| rest.contains(" or newer")))
}

/// Why the tool of a JDK (`jshell`, `javadoc`) can't run with the Java of `module`.
pub fn no_tool(module: &JvmModule, java: &str, tool: &str) -> String {
    if java == "java" {
        return message("No JDK was found for module '{module}'. Choose one in Settings.", "module", &module.name);
    }
    messages(
        "Module '{module}' uses {java}, which has no {tool}. Choose another JDK in Settings.",
        &[("module", &module.name), ("java", java), ("tool", tool)],
    )
}

pub fn open(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let file = ws.active_editor(cx).map(|v| v.read(cx).path.clone());
    let found = jvmmodules::load(ws.backend(), &root, file.as_deref(), cx);
    cx.spawn_in(window, async move |this, cx| {
        let found = found.await;
        this.update_in(cx, |ws, window, cx| match found {
            Ok((_, Some(module))) => save_and_start(ws, module, cx),
            Ok((modules, None)) => choose(ws, modules, window, cx),
            Err(e) => failed(ws, &e.message, cx),
        })
        .ok();
    })
    .detach();
}

fn choose(ws: &mut Workspace, modules: Vec<JvmModule>, window: &mut Window, cx: &mut Context<Workspace>) {
    let weak = cx.weak_entity();
    let items = modules
        .into_iter()
        .map(|module| {
            let weak = weak.clone();
            Item {
                label: module.name.clone(),
                detail: module.dir.clone(),
                path: PathBuf::from(&module.dir),
                pos: None,
                find: None,
                run: Some(ItemRun::new(move |_, cx| {
                    weak.update(cx, |ws, cx| save_and_start(ws, module.clone(), cx)).ok();
                })),
                pinned: false,
            }
        })
        .collect();
    let title = text("JShell Console: Select Module").to_string();
    ws.quick().clone().update(cx, |q, cx| q.pick(title, items, window, cx));
}

fn failed(ws: &mut Workspace, why: &str, cx: &mut Context<Workspace>) {
    ws.notify(Level::Error, message("Couldn't open the JShell Console: {error}", "error", why), cx);
}

/// The module is built from what is on disk.
fn save_and_start(ws: &mut Workspace, module: JvmModule, cx: &mut Context<Workspace>) {
    let editors = ws.editors().clone();
    if editors.read(cx).to_save(cx).is_empty() {
        return start(ws, module, cx);
    }
    let weak = cx.weak_entity();
    editors.update(cx, |e, cx| {
        e.save_all_then(
            move |_, cx| {
                weak.update(cx, |ws, cx| start(ws, module, cx)).ok();
            },
            cx,
        )
    });
}

fn start(ws: &mut Workspace, module: JvmModule, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let (at, of) = (root.clone(), module.clone());
    let prepared = ws.backend().call_trusted(cx, move |host, w| async move { prepare(&host, &w, &at, &of).await });
    cx.spawn(async move |this, cx| {
        let prepared = prepared.await;
        this.update(cx, |ws, cx| {
            if ws.project().is_none_or(|p| p.root != root) {
                return;
            }
            let config = match prepared {
                Ok(Ok(launch)) => console_config(&root, &module, launch),
                Ok(Err(java)) => {
                    let why = format!("{} {}", text("JShell needs JDK 9 or later."), no_tool(&module, &java, "jshell"));
                    return ws.notify(Level::Error, why, cx);
                }
                Err(e) => return failed(ws, &e.message, cx),
            };
            let run = ws.run_bar().read(cx).run().clone();
            ws.show_tool(ToolId::Run, cx);
            // Starting reads the workspace, which is being updated here.
            cx.defer(move |cx| {
                run.update(cx, |r, cx| {
                    if r.is_running(&config.id) { r.kill_and_restart(config, cx) } else { r.start(config, cx) }
                })
            });
        })
        .ok();
    })
    .detach();
}

/// Builds the module and finds its class path, as for an application in it: the `jshell` to run, or the Java that has
/// none.
async fn prepare(
    host: &ide_host::Host,
    window: &str,
    root: &Path,
    module: &JvmModule,
) -> IdeResult<Result<JshellLaunch, String>> {
    let args = ["-cp", crate::runtypes::CLASSPATH, "jshell"].map(str::to_owned).to_vec();
    let mut application = config(module, "java".to_owned(), args, None);
    application.kind = "application".into();
    application.extras.module = Some(module.dir.clone());
    let resolved = crate::javarun::resolve(host, window, root, application).await?.map_err(IdeError::unavailable)?;
    let info = resolved.info;
    if let Some(hint) = jdk_hint(&info.hints) {
        return Err(IdeError::unavailable(hint.clone()));
    }
    let java = info.java_exec.unwrap_or_else(|| "java".to_owned());
    // A module with `module-info.java` has its path split in two; snippets are in the unnamed module and need both.
    let mut paths = info.class_paths;
    paths.extend(info.module_paths);
    let mut seen = std::collections::HashSet::new();
    paths.retain(|p| seen.insert(p.clone()));
    Ok(ops::java::java_jshell(host, window, PathBuf::from(&java), paths).await?.ok_or(java))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_jdk_too_old_for_the_module_is_told_apart_from_other_hints() {
        let hints = ["The module compiles to Java 25: it needs JDK 25 or newer.".to_owned()];
        assert_eq!(jdk_hint(&hints), hints.first());
        assert_eq!(jdk_hint(&["Maven needs a network".to_owned()]), None);
    }
}
