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
                            config.id = format!(
                                "user:{}:{}",
                                config.id,
                                config.extras.params.get("cmakeProfile").map(String::as_str).unwrap_or("default")
                            );
                            config.name.push_str(" (saved)");
                            config.detected = false;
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
