use super::*;

impl Run {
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
        let prefix = config
            .args
            .iter()
            .position(|a| a == "--prefix")
            .and_then(|at| (at + 1 < config.args.len()).then(|| config.args.drain(at..=at + 1).last().unwrap()));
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
            body: format!("cmake {}\nOptional install prefix", config.args.join(" ")),
            input: Some(prefix.unwrap_or_default()),
            choices: vec![choice(false).primary(), choice(true), Choice::cancel()],
        };
        overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }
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
        let first = saved_install(detected.clone(), &[detected.clone()]);
        let second = saved_install(detected.clone(), &[detected.clone(), first.clone()]);
        assert_ne!(first.id, second.id);
        assert!(!first.detected && first.id.starts_with("user:") && first.name == "CMake Install (saved)");
    }
}
