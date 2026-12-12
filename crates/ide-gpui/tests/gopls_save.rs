//! Actions on save with the real gopls: Optimize Imports and Reformat Code (gofmt, or gofumpt when chosen) before
//! the file is written. Runs on request, with gopls on `PATH`, in `OPENIDEA_GOPLS_BIN` or in `~/go/bin`:
//! `cargo test -p ide-gpui --test gopls_save -- --ignored --nocapture`.

mod common;

use common::rig_prepared;
use gpui_kit::TestAppContext;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const MAIN: &str = "package main\n\nimport (\n\t\"strings\"\n\t\"os\"\n\t\"fmt\"\n)\n\nfunc main() {\n\n      fmt.Println(strings.ToUpper(\"x\"))\n}\n";

fn gopls_dir() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::var_os("OPENIDEA_GOPLS_BIN")
        .map(PathBuf::from)
        .into_iter()
        .chain(std::env::split_paths(&path))
        .chain(dirs::home_dir().map(|h| h.join("go/bin")))
        .find(|d| d.join("gopls").is_file())
}

/// Saves `main.go` with `settings` until the file on disk shows gopls' edits; the text written.
fn save_with(cx: &mut TestAppContext, settings: &str) -> Option<String> {
    let gopls = gopls_dir()?;
    let settings = settings.to_owned();
    let mut rig =
        rig_prepared(cx, &[("go.mod", b"module demo\n\ngo 1.21\n"), ("main.go", MAIN.as_bytes())], false, |project| {
            let config = project.parent().unwrap().join("config");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(config.join("settings.toml"), settings).unwrap();
            let path = std::env::var_os("PATH").unwrap_or_default();
            let all = std::env::join_paths(std::iter::once(gopls).chain(std::env::split_paths(&path))).unwrap();
            // SAFETY: set before the project opens; the tests of this binary run one at a time (`--test-threads=1`).
            unsafe { std::env::set_var("PATH", all) };
        });
    rig.trust();
    let file = rig.project().join("main.go");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let end = Instant::now() + Duration::from_secs(120);
    // gopls loads the module first: save again until its edits reach the file.
    loop {
        rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
        let wait = Instant::now() + Duration::from_secs(5);
        while Instant::now() < wait {
            rig.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(20));
        }
        let written = std::fs::read_to_string(&file).unwrap();
        if written != MAIN || Instant::now() > end {
            return Some(written);
        }
    }
}

#[gpui_kit::test]
#[ignore = "needs gopls"]
fn saving_organizes_imports_and_reformats(cx: &mut TestAppContext) {
    let Some(text) = save_with(cx, "[editor]\nformatOnSave = true\n\n[actionsOnSave]\noptimizeImports = true\n") else {
        return eprintln!("skipped: no gopls");
    };
    eprintln!("{text}");
    assert!(text.contains("import (\n\t\"fmt\"\n\t\"strings\"\n)"), "sorted, the unused one removed:\n{text}");
    assert!(text.contains("\n\tfmt.Println("), "indented by gofmt:\n{text}");
    assert!(text.contains("func main() {\n\n"), "gofmt keeps the blank line:\n{text}");
}

#[gpui_kit::test]
#[ignore = "needs gopls"]
fn gofumpt_changes_the_saved_output(cx: &mut TestAppContext) {
    let Some(text) = save_with(cx, "[editor]\nformatOnSave = true\n\n[languages.go]\ngofumpt = true\n") else {
        return eprintln!("skipped: no gopls");
    };
    eprintln!("{text}");
    assert!(text.contains("func main() {\n\tfmt.Println("), "gofumpt drops the blank line:\n{text}");
    assert!(text.contains("\"os\""), "imports are only optimized when asked:\n{text}");
}
