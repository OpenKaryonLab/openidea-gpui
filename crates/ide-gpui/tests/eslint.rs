//! ESLint with the real `vscode-eslint-language-server` and the project's own eslint (`fixtures/js-app`, after
//! `npm install` there): problems in a JavaScript file with a flat and a legacy configuration, Fix ESLint Problems,
//! Code Cleanup on save, and the notification when the project has no eslint. Runs on request, with the server on
//! `PATH` or in `OPENIDEA_ESLINT_SERVER_DIR`:
//! `cargo test -p ide-gpui --test eslint -- --ignored --nocapture --test-threads=1`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::TestAppContext;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SERVER: &str = "vscode-eslint-language-server";
const LEGACY: &str = "var total = 1;\nvar unused = 2;\nconsole.log(total);\n";

fn server_dir() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::var_os("OPENIDEA_ESLINT_SERVER_DIR")
        .map(PathBuf::from)
        .into_iter()
        .chain(std::env::split_paths(&path))
        .find(|d| d.join(SERVER).is_file())
}

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/js-app")
}

/// A project of `files` with the js-app's `node_modules`, the server first on `PATH`.
fn rig(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Option<Rig> {
    rig_with(cx, files, true, None)
}

/// `modules`: the js-app's `node_modules` (with eslint) linked into the project; `settings`: its `settings.toml`.
fn rig_with(cx: &mut TestAppContext, files: &[(&str, &[u8])], modules: bool, settings: Option<&str>) -> Option<Rig> {
    let server = server_dir()?;
    let installed = fixture_dir().join("node_modules");
    if !installed.join("eslint").is_dir() {
        return None;
    }
    let mut rig = rig_prepared(cx, files, false, |project| {
        if modules {
            common::dir_link(&installed, &project.join("node_modules"));
        }
        if let Some(settings) = settings {
            let config = project.parent().unwrap().join("config");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(config.join("settings.toml"), settings).unwrap();
        }
        let path = std::env::var_os("PATH").unwrap_or_default();
        let all = std::env::join_paths(std::iter::once(server).chain(std::env::split_paths(&path))).unwrap();
        // SAFETY: set before the project opens; the tests of this binary run one at a time (`--test-threads=1`).
        unsafe { std::env::set_var("PATH", all) };
    });
    rig.trust();
    Some(rig)
}

fn open(rig: &mut Rig, name: &str) -> PathBuf {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    let target = file.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(target, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    file
}

/// `source: code` of every problem of `file`.
fn problems(rig: &Rig, file: &Path) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| {
        let list = w.intel().read(cx).diagnostics_for(file);
        list.iter()
            .map(|d| format!("{}: {}", d.source.as_deref().unwrap_or(""), d.code.as_deref().unwrap_or("")))
            .collect()
    })
}

fn settled<T>(rig: &mut Rig, secs: u64, mut probe: impl FnMut(&Rig) -> T, done: impl Fn(&T) -> bool) -> T {
    let end = Instant::now() + Duration::from_secs(secs);
    loop {
        rig.cx.run_until_parked();
        let got = probe(rig);
        if done(&got) || Instant::now() > end {
            return got;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// An environment variable set for one test, removed again when dropped.
struct EnvVar(&'static str);

impl EnvVar {
    fn set(name: &'static str, value: &Path) -> Self {
        // SAFETY: the tests of this binary run one at a time (`--test-threads=1`).
        unsafe { std::env::set_var(name, value) };
        Self(name)
    }
}

impl Drop for EnvVar {
    fn drop(&mut self) {
        // SAFETY: as in `set`.
        unsafe { std::env::remove_var(self.0) };
    }
}

/// The notifications shown so far that mention ESLint.
fn eslint_notifications(rig: &Rig) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| {
        w.overlay().read(cx).log().iter().filter(|e| e.text.contains("ESLint")).map(|e| e.text.clone()).collect()
    })
}

fn editor_text(rig: &Rig) -> String {
    rig.ws.read_with(&rig.cx, |w, cx| {
        w.active_editor(cx).map(|v| v.read(cx).state.read(cx).text().to_string()).unwrap_or_default()
    })
}

#[gpui_kit::test]
#[ignore = "needs vscode-eslint-language-server"]
fn eslint_reports_no_var_and_unused_variables_and_fix_eslint_problems_rewrites_var(cx: &mut TestAppContext) {
    let config = std::fs::read(fixture_dir().join("eslint.config.js")).unwrap();
    let package = std::fs::read(fixture_dir().join("package.json")).unwrap();
    let files: [(&str, &[u8]); 3] =
        [("eslint.config.js", &config), ("package.json", &package), ("src/legacy.js", LEGACY.as_bytes())];
    let Some(mut rig) = rig(cx, &files) else { return eprintln!("skipped: no {SERVER} or eslint in js-app") };
    let file = open(&mut rig, "src/legacy.js");
    let found = settled(
        &mut rig,
        60,
        |r| problems(r, &file),
        |p| p.iter().any(|m| m == "eslint: no-var") && p.iter().any(|m| m == "eslint: no-unused-vars"),
    );
    eprintln!("{found:#?}");
    assert!(found.iter().any(|m| m == "eslint: no-var"), "{found:?}");
    assert!(found.iter().any(|m| m == "eslint: no-unused-vars"), "{found:?}");

    rig.cx.dispatch_action(ide_gpui::actions::FixEslintProblems);
    let text = settled(&mut rig, 30, editor_text, |t| !t.contains("var "));
    // `no-var` turns both into `let`, then `prefer-const` makes the one never reassigned `const`.
    assert_eq!(text, "const total = 1;\nconst unused = 2;\nconsole.log(total);\n");
    let left = settled(&mut rig, 30, |r| problems(r, &file), |p| !p.iter().any(|m| m == "eslint: no-var"));
    assert!(!left.iter().any(|m| m == "eslint: no-var"), "{left:?}");
}

#[gpui_kit::test]
#[ignore = "needs vscode-eslint-language-server"]
fn eslint_does_not_start_without_an_eslint_configuration(cx: &mut TestAppContext) {
    let files: [(&str, &[u8]); 2] = [("package.json", b"{\"name\":\"plain\"}\n"), ("index.js", LEGACY.as_bytes())];
    let Some(mut rig) = rig(cx, &files) else { return eprintln!("skipped: no {SERVER} or eslint in js-app") };
    let file = open(&mut rig, "index.js");
    let lines = settled(&mut rig, 5, |r| r.ws.read_with(&r.cx, |w, cx| w.intel().read(cx).server_lines()), |_| false);
    eprintln!("{lines:#?}");
    assert!(!lines.iter().any(|l| l.to_lowercase().contains("eslint")), "{lines:?}");
    assert!(!problems(&rig, &file).iter().any(|m| m.starts_with("eslint")));
}

/// An eslintrc project (ESLint 9 reads it with `ESLINT_USE_FLAT_CONFIG=false`, the server by itself).
const ESLINTRC: &str = r#"{
  "root": true,
  "extends": "eslint:recommended",
  "env": { "node": true, "es2022": true },
  "parserOptions": { "ecmaVersion": 2022, "sourceType": "script" },
  "rules": { "no-var": "error", "prefer-const": "error" }
}
"#;

#[gpui_kit::test]
#[ignore = "needs vscode-eslint-language-server"]
fn a_legacy_eslintrc_project_reports_problems_and_fix_eslint_problems_rewrites_var(cx: &mut TestAppContext) {
    let package = br#"{"name": "legacy", "private": true}"#;
    let files: [(&str, &[u8]); 3] =
        [(".eslintrc.json", ESLINTRC.as_bytes()), ("package.json", package), ("src/legacy.js", LEGACY.as_bytes())];
    let Some(mut rig) = rig(cx, &files) else { return eprintln!("skipped: no {SERVER} or eslint in js-app") };
    let file = open(&mut rig, "src/legacy.js");
    let found = settled(
        &mut rig,
        60,
        |r| problems(r, &file),
        |p| p.iter().any(|m| m == "eslint: no-var") && p.iter().any(|m| m == "eslint: no-unused-vars"),
    );
    eprintln!("{found:#?}");
    assert!(found.iter().any(|m| m == "eslint: no-var"), "{found:?}");
    assert!(found.iter().any(|m| m == "eslint: no-unused-vars"), "{found:?}");

    rig.cx.dispatch_action(ide_gpui::actions::FixEslintProblems);
    let text = settled(&mut rig, 30, editor_text, |t| !t.contains("var "));
    assert_eq!(text, "const total = 1;\nconst unused = 2;\nconsole.log(total);\n");
}

#[gpui_kit::test]
#[ignore = "needs vscode-eslint-language-server"]
fn code_cleanup_on_save_applies_the_eslint_fixes(cx: &mut TestAppContext) {
    let config = std::fs::read(fixture_dir().join("eslint.config.js")).unwrap();
    let package = std::fs::read(fixture_dir().join("package.json")).unwrap();
    let files: [(&str, &[u8]); 3] =
        [("eslint.config.js", &config), ("package.json", &package), ("src/legacy.js", LEGACY.as_bytes())];
    let settings = "[actionsOnSave]\ncleanup = true\n";
    let Some(mut rig) = rig_with(cx, &files, true, Some(settings)) else {
        return eprintln!("skipped: no {SERVER} or eslint in js-app");
    };
    let file = open(&mut rig, "src/legacy.js");
    let found = settled(&mut rig, 60, |r| problems(r, &file), |p| p.iter().any(|m| m == "eslint: no-var"));
    assert!(found.iter().any(|m| m == "eslint: no-var"), "{found:?}");

    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("the editor");
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
    let saved = settled(&mut rig, 60, |_| std::fs::read_to_string(&file).unwrap(), |t| t != LEGACY);
    assert_eq!(saved, "const total = 1;\nconst unused = 2;\nconsole.log(total);\n");
}

#[gpui_kit::test]
#[ignore = "needs vscode-eslint-language-server"]
fn a_project_with_an_eslint_configuration_but_no_eslint_shows_the_install_hint(cx: &mut TestAppContext) {
    let config = std::fs::read(fixture_dir().join("eslint.config.js")).unwrap();
    let files: [(&str, &[u8]); 3] = [
        ("eslint.config.js", &config),
        ("package.json", br#"{"name": "no-eslint", "private": true}"#),
        ("src/legacy.js", LEGACY.as_bytes()),
    ];
    // The server falls back to a global eslint (`npm root -g`, `NODE_PATH`): empty ones hide one installed here.
    let global = tempfile::tempdir().unwrap();
    let _prefix = EnvVar::set("npm_config_prefix", global.path());
    let _node_path = EnvVar::set("NODE_PATH", global.path());
    let Some(mut rig) = rig_with(cx, &files, false, None) else {
        return eprintln!("skipped: no {SERVER} or eslint in js-app");
    };
    let file = open(&mut rig, "src/legacy.js");
    let hint = format!(
        "Failed to load the ESLint library for {}. Install eslint in the project: npm i -D eslint",
        Path::new("src").join("legacy.js").display()
    );
    let ws = rig.ws.clone();
    let wanted = hint.clone();
    rig.until("the notification", move |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text.contains(&wanted)))
    });
    let shown = eslint_notifications(&rig);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(!problems(&rig, &file).iter().any(|m| m.starts_with("eslint")));
}

/// A project with an ESLint configuration whose ESLint server is missing and vtsls installed: the install is offered
/// and Fix ESLint Problems says that ESLint is not running. Needs no ESLint server, and does not use one if present.
#[cfg(unix)]
#[gpui_kit::test]
fn a_missing_eslint_server_is_offered_and_fix_eslint_problems_says_it_is_not_running(cx: &mut TestAppContext) {
    if !std::process::Command::new("npm").arg("--version").output().is_ok_and(|o| o.status.success()) {
        return eprintln!("skipped: no npm on PATH, so the install is not offered");
    }
    let config = std::fs::read(fixture_dir().join("eslint.config.js")).unwrap();
    let files: [(&str, &[u8]); 3] = [
        ("eslint.config.js", &config),
        ("package.json", br#"{"name": "no-server", "private": true}"#),
        ("src/legacy.js", LEGACY.as_bytes()),
    ];
    let mut rig = rig_prepared(cx, &files, false, |project| {
        let vtsls = project.parent().unwrap().join("vtsls");
        std::fs::write(&vtsls, "#!/bin/sh\nexit 0\n").unwrap();
        common::make_executable(&vtsls);
        let settings = format!(
            "[languageServers.vtsls]\ncommand = {:?}\n\n[languageServers.eslint]\ncommand = \"/nonexistent/vscode-eslint-language-server\"\n",
            vtsls.to_string_lossy()
        );
        std::fs::create_dir_all(project.join(".openidea")).unwrap();
        std::fs::write(project.join(".openidea/settings.toml"), settings).unwrap();
    });
    rig.trust();
    open(&mut rig, "src/legacy.js");
    let ws = rig.ws.clone();
    rig.until("the install offer", move |cx| {
        ws.read_with(cx, |w, cx| {
            let overlay = w.overlay().read(cx);
            overlay.balloons().iter().any(|e| {
                e.text.starts_with("ESLint Language Server is not installed")
                    && e.actions.iter().any(|a| a.0 == "Install")
            })
        })
    });

    rig.cx.dispatch_action(ide_gpui::actions::FixEslintProblems);
    let said =
        settled(&mut rig, 30, eslint_notifications, |n| n.iter().any(|t| t.starts_with("ESLint is not running")));
    assert!(said.iter().any(|t| t == "ESLint is not running: its language server is not installed"), "{said:?}");
}

#[gpui_kit::test]
#[ignore = "needs vscode-eslint-language-server"]
fn a_configuration_that_fails_to_load_shows_eslints_error(cx: &mut TestAppContext) {
    let config = b"module.exports = [require('eslint-plugin-not-installed').configs.recommended];\n";
    let files: [(&str, &[u8]); 3] = [
        ("eslint.config.js", config),
        ("package.json", br#"{"name": "broken", "private": true}"#),
        ("src/legacy.js", LEGACY.as_bytes()),
    ];
    let Some(mut rig) = rig(cx, &files) else { return eprintln!("skipped: no {SERVER} or eslint in js-app") };
    open(&mut rig, "src/legacy.js");
    let error = format!(
        "ESLint: Could not lint {}: Error: Cannot find module 'eslint-plugin-not-installed'",
        Path::new("src").join("legacy.js").display()
    );
    let wanted = error.clone();
    let ws = rig.ws.clone();
    rig.until("the notification", move |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text == wanted))
    });
    assert_eq!(eslint_notifications(&rig), [error]);
}
