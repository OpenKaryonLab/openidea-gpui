//! `.nvmrc` selects the project's Node among nvm installs. One test in its own binary: it points `HOME` at a fake
//! layout of two nvm installs whose `node` prints its version.
#![cfg(unix)]

use ide_core::settings::Settings;
use ide_run::RunConfig;
use std::collections::BTreeMap;
use std::path::Path;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn node(path: &Path, version: &str) {
    write(path, &format!("#!/bin/sh\necho 'node {version}'\n"));
    ide_core::script::make_executable(path);
}

fn run(config: &RunConfig, project: &Path) -> String {
    let path = &config.env["PATH"];
    let program =
        ide_core::process::find_executable(&config.command, std::ffi::OsStr::new(path)).expect("node on the PATH");
    let out = std::process::Command::new(program).args(&config.args).current_dir(project).env("PATH", path).output();
    String::from_utf8(out.unwrap().stdout).unwrap().trim().to_owned()
}

#[test]
fn a_new_node_configuration_runs_the_node_that_nvmrc_names() {
    let tmp = tempfile::tempdir().unwrap();
    let tmp = dunce::canonicalize(tmp.path()).unwrap();
    let home = tmp.join("home");
    // SAFETY: the only test in this binary.
    unsafe {
        std::env::set_var("HOME", &home);
        std::env::set_var("MISE_DATA_DIR", tmp.join("no-mise"));
        std::env::set_var("ASDF_DATA_DIR", tmp.join("no-asdf"));
        std::env::set_var("MISE_GLOBAL_CONFIG_FILE", tmp.join("no-global.toml"));
        std::env::remove_var("NVM_DIR");
        std::env::remove_var("FNM_DIR");
    }
    for v in ["18.19.0", "20.11.1"] {
        node(&home.join(".nvm/versions/node").join(format!("v{v}")).join("bin/node"), &format!("v{v}"));
    }
    let project = tmp.join("app");
    write(&project.join("main.js"), "console.log(process.version)\n");
    write(&project.join(".nvmrc"), "18\n");

    let config = RunConfig {
        id: "node:main.js".into(),
        name: "main.js".into(),
        kind: "node".into(),
        command: "node".into(),
        args: vec!["main.js".into()],
        cwd: None,
        env: BTreeMap::new(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let s = Settings::default();
    let mut configs = [config.clone()];
    ide_sdk::apply::apply_to_run_configs(&mut configs, &project, &s);
    assert_eq!(run(&configs[0], &project), "node v18.19.0");

    write(&project.join(".nvmrc"), "v20\n");
    let mut configs = [config.clone()];
    ide_sdk::apply::apply_to_run_configs(&mut configs, &project, &s);
    assert_eq!(run(&configs[0], &project), "node v20.11.1");

    // The project's own Node setting wins over the file.
    let mut chosen = s.clone();
    chosen.languages.node.interpreter =
        home.join(".nvm/versions/node/v18.19.0/bin/node").to_string_lossy().into_owned();
    let mut configs = [config];
    ide_sdk::apply::apply_to_run_configs(&mut configs, &project, &chosen);
    assert_eq!(run(&configs[0], &project), "node v18.19.0");
}
