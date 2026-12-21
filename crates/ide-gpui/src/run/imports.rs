use super::*;
use ide_run::import::RunImportSource;

/// The projects the import was offered for, the latest last: once per project.
const OFFERED: &str = "jetbrains-run-import-offered";
const MAX_OFFERED: usize = 200;

impl Run {
    /// A project with JetBrains run configurations (`.run`, `.idea`) offers to import them; nothing is imported
    /// on its own.
    pub fn offer_idea_import(&mut self, cx: &mut Context<Self>) {
        let Some((root, true)) = self.key.clone() else { return };
        let data = self.backend.dirs.data.clone();
        let mut offered: Vec<PathBuf> = crate::session::ui_load(&data, OFFERED).unwrap_or_default();
        if offered.contains(&root) {
            return;
        }
        let task =
            self.backend.call_trusted(cx, |host, w| async move { ops::run::run_import_sources(&host, &w).await });
        cx.spawn(async move |this, cx| {
            if !task.await.is_ok_and(|sources| sources.contains(&RunImportSource::Jetbrains)) {
                return;
            }
            this.update(cx, |r, cx| {
                if r.key.as_ref() != Some(&(root.clone(), true)) {
                    return;
                }
                offered.push(root);
                offered.drain(..offered.len().saturating_sub(MAX_OFFERED));
                crate::session::ui_store(&data, OFFERED, &offered);
                let run = cx.weak_entity();
                let import = move |window: &mut Window, cx: &mut App| {
                    run.update(cx, |r, cx| r.import_idea(window, cx)).ok();
                };
                let text = "This project has run configurations from IntelliJ IDEA (.run, .idea). Import them to run them here.";
                #[allow(clippy::type_complexity)]
                let actions: Vec<(&'static str, Rc<dyn Fn(&mut Window, &mut App)>)> =
                    vec![("Import\u{2026}", Rc::new(import))];
                r.workspace
                    .update(cx, |w, cx| {
                        let overlay = w.overlay().clone();
                        overlay.update(cx, |o, cx| o.offer(crate::prompt::Level::Info, text, actions, cx))
                    })
                    .ok();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn import_idea(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((root, true)) = self.key.clone() else { return };
        let existing = self.configs.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::run::run_import_configs(&host, &w, RunImportSource::Jetbrains, existing).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |r, window, cx| {
                if r.key.as_ref() != Some(&(root.clone(), true)) {
                    return;
                }
                let import = match result {
                    Ok(import) => import,
                    Err(e) => return r.tell(e.message, cx),
                };
                let (configs, ignored): (Vec<_>, Vec<_>) =
                    import.imported.into_iter().map(|item| (item.config, item.ignored)).unzip();
                if configs.is_empty() {
                    return r.tell(
                        format!(
                            "No new configurations. Skipped {} existing or unsupported entries.",
                            import.skipped.len()
                        ),
                        cx,
                    );
                }
                let Ok(overlay) = r.workspace.read_with(cx, |w, _| w.overlay().clone()) else { return };
                let mut body = format!(
                    "{} new, {} skipped. Enter numbers separated by commas, or * for all.",
                    configs.len(),
                    import.skipped.len()
                );
                for (i, (c, ignored)) in configs.iter().zip(&ignored).enumerate() {
                    let folder = c.cwd.as_deref().unwrap_or(Path::new("."));
                    body.push_str(&format!("\n{}. {} · {} · {}", i + 1, c.name, c.kind, folder.display()));
                    if !ignored.is_empty() {
                        body.push_str(&format!(" · ignored: {}", ignored.join(", ")));
                    }
                }
                let run = cx.weak_entity();
                let prompt = Prompt {
                    title: "Import JetBrains Run Configurations".into(),
                    body,
                    input: Some("*".into()),
                    choices: vec![
                        Choice::new("Import", move |text, _, cx| {
                            run.update(cx, |r, cx| {
                                if r.key.as_ref() != Some(&(root.clone(), true)) {
                                    return;
                                }
                                let Some(selected) = choice(text.as_deref().unwrap_or(""), configs.len()) else {
                                    return r.tell(
                                        "Select an existing row number or * to import all configurations.".into(),
                                        cx,
                                    );
                                };
                                if configs.iter().enumerate().any(|(i, c)| {
                                    selected.contains(&i)
                                        && c.extras.compound.iter().any(|id| {
                                            !r.configs.iter().any(|old| &old.id == id)
                                                && !configs
                                                    .iter()
                                                    .enumerate()
                                                    .any(|(j, candidate)| selected.contains(&j) && &candidate.id == id)
                                        })
                                }) {
                                    return r.tell("Select all members of the compound configuration too.".into(), cx);
                                }
                                let mut saved: Vec<_> = r.configs.iter().filter(|c| !c.detected).cloned().collect();
                                let imported =
                                    selected.first().filter(|_| selected.len() == 1).map(|&i| configs[i].id.clone());
                                let previous = r.selected.clone();
                                for (i, mut c) in configs.into_iter().enumerate() {
                                    if !selected.contains(&i) {
                                        continue;
                                    }
                                    if r.configs.iter().any(|old| old.id == c.id || old.name == c.name) {
                                        return r.tell(
                                            "The configurations changed during preview. Import again.".into(),
                                            cx,
                                        );
                                    }
                                    c.detected = false;
                                    saved.push(c);
                                }
                                let save = r.backend.call_trusted(cx, move |host, w| async move {
                                    ops::run::run_save_configs(&host, &w, saved, None).await
                                });
                                cx.spawn(async move |this, cx| {
                                    let result = save.await;
                                    this.update(cx, |r, cx| {
                                        if r.key.as_ref() != Some(&(root, true)) {
                                            return;
                                        }
                                        match result {
                                            Ok(()) => {
                                                if imported.is_some() && r.selected == previous {
                                                    r.selected = imported;
                                                }
                                                r.reload(cx);
                                            }
                                            Err(e) => r.tell(e.message, cx),
                                        }
                                    })
                                    .ok();
                                })
                                .detach();
                            })
                            .ok();
                        })
                        .primary(),
                        Choice::cancel(),
                    ],
                };
                overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn cmake_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let install = |c: &&RunConfig| c.kind == "cmake" && c.args.first().is_some_and(|a| a == "--install");
        let selected = self.selected_config();
        let build = cmake::build_id(selected, &self.configs);
        let Some(mut config) = selected
            .filter(install)
            .or_else(|| {
                self.configs
                    .iter()
                    .filter(install)
                    .find(|c| c.detected && build.is_some() && cmake::build_id(Some(c), &self.configs) == build)
            })
            .or_else(|| self.configs.iter().filter(install).find(|c| c.detected))
            .cloned()
        else {
            return self.tell("Configure the CMake build directory before installing.".into(), cx);
        };
        let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) else { return };
        let prefix =
            config.args.iter().position(|a| a == "--prefix").and_then(|at| {
                (at + 1 < config.args.len()).then(|| config.args.drain(at..=at + 1).next_back().unwrap())
            });
        let run = cx.weak_entity();
        let project = self.key.clone();
        let choice = |save: bool| {
            let mut config = config.clone();
            let project = project.clone();
            let run = run.clone();
            Choice::new(if save { "Save and Install" } else { "Install" }, move |input, _, cx| {
                run.update(cx, |r, cx| {
                    if project != r.key {
                        return;
                    }
                    if let Some(path) = input.filter(|p| !p.trim().is_empty()) {
                        config.args.extend(["--prefix".to_owned(), path]);
                    }
                    if save {
                        if config.detected {
                            config = saved_install(config, &r.configs);
                        }
                        r.save(config.clone(), cx);
                    }
                    r.start(config, cx);
                })
                .ok();
            })
        };
        let prompt = Prompt {
            title: "CMake Install".into(),
            body: crate::locale::message("cmake {args}\nOptional install prefix", "args", &config.args.join(" ")),
            input: Some(prefix.unwrap_or_default()),
            choices: vec![choice(false).primary(), choice(true), Choice::cancel()],
        };
        overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }
}

fn choice(text: &str, count: usize) -> Option<std::collections::BTreeSet<usize>> {
    if text.trim() == "*" {
        return Some((0..count).collect());
    }
    text.split(',').map(|part| part.trim().parse::<usize>().ok()?.checked_sub(1).filter(|i| *i < count)).collect()
}

/// A detected install saved as a configuration of its own: a new id each time, so an earlier saved install of the
/// same profile stays.
fn saved_install(mut config: RunConfig, configs: &[RunConfig]) -> RunConfig {
    let mut stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    while configs.iter().any(|c| c.id == format!("user:{stamp:x}")) {
        stamp += 1;
    }
    config.id = format!("user:{stamp:x}");
    config.name.push_str(" (saved)");
    config.detected = false;
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn saving_an_install_again_keeps_the_earlier_saved_one() {
        let detected = RunConfig {
            id: "cmake:install:debug".into(),
            name: "CMake Install".into(),
            kind: "cmake".into(),
            command: "cmake".into(),
            args: vec!["--install".into(), "build".into()],
            cwd: None,
            env: Default::default(),
            detected: true,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let first = saved_install(detected.clone(), std::slice::from_ref(&detected));
        let second = saved_install(detected.clone(), &[detected.clone(), first.clone()]);
        assert_ne!(first.id, second.id);
        assert!(!first.detected && first.id.starts_with("user:") && first.name == "CMake Install (saved)");
    }

    #[test]
    fn preview_selections_are_unique_and_validate_every_row() {
        assert_eq!(choice("1, 3, 1", 3), Some([0, 2].into()));
        assert_eq!(choice("*", 2), Some([0, 1].into()));
        for invalid in ["", "0", "1, 3", "-1", "2,"] {
            assert_eq!(choice(invalid, 2), None);
        }
    }
}
