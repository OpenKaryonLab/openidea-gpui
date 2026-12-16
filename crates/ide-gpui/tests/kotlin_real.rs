//! The same runs with the real `kotlinc` and `java`, when both are on the `PATH`; the test says so and passes
//! otherwise. It is a file of its own: the other Kotlin test changes the `PATH` of its process.

#![cfg(unix)]

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;

fn on_path(tool: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_default();
    ide_core::process::find_executable(tool, &path).is_some()
}

#[gpui_kit::test]
fn real_kotlinc_runs_a_kt_file_and_a_kts_script(cx: &mut TestAppContext) {
    if !on_path("kotlinc") || !on_path("java") {
        eprintln!("skipped: needs kotlinc and java on the PATH");
        return;
    }
    let files: &[(&str, &[u8])] = &[
        ("my dir/Hello.kt", b"fun main() {\n    println(\"hello from kotlin\")\n}\n"),
        (
            "my dir/tool.kts",
            b"println(\"args=\" + args.joinToString(\"|\"))\nprintln(\"cwd=\" + java.io.File(\".\").canonicalPath)\n",
        ),
    ];
    let mut rig = rig_with(cx, files);
    rig.trust();
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let console = |rig: &mut common::Rig, rel: &str, args: &str| {
        let file = rig.project().canonicalize().unwrap().join(rel);
        let found = ide_gpui::targets::find(rel, &std::fs::read_to_string(&file).unwrap());
        let mut config = ide_gpui::targets::config(&found[0], &file, rel).unwrap();
        let ty = ide_gpui::runtypes::type_for("kotlin-file").unwrap();
        let mut params = config.extras.params.clone();
        params.insert("programArgs".into(), args.into());
        config = ty.apply(config, params);
        rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
        let r = run.clone();
        let started = std::time::Instant::now();
        while !r.read_with(&rig.cx, |r, _| r.tab_count() > 0 && r.exit_code(r.tab_count() - 1).is_some()) {
            assert!(started.elapsed() < std::time::Duration::from_secs(300), "timed out waiting for kotlinc");
            rig.cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let text = run.read_with(&rig.cx, |r, cx| r.view(r.tab_count() - 1).map(|v| v.read(cx).text()).unwrap());
        eprintln!("--- {rel} ---\n{text}");
        text
    };
    let out = console(&mut rig, "my dir/Hello.kt", "");
    assert!(out.contains("hello from kotlin"), "{out}");
    let out = console(&mut rig, "my dir/tool.kts", "'one two' three");
    let cwd = rig.project().canonicalize().unwrap().join("my dir");
    assert!(out.contains("args=one two|three"), "{out}");
    assert!(out.contains(&format!("cwd={}", cwd.display())), "{out}");
}
