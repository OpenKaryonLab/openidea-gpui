//! A Kotlin file outside any build runs with `kotlinc`: a `.kt` file is compiled into the run cache and started
//! with `java`, a `.kts` script runs with its arguments in its folder. Stand-in `kotlinc` and `java` on the `PATH`
//! answer as the real ones do; the project folder gets nothing, and nothing starts before the project is trusted.

#![cfg(unix)]

mod common;

use common::{Rig, rig_with};
use gpui_kit::TestAppContext;
use std::os::unix::fs::PermissionsExt as _;

const KOTLINC: &str = r#"#!/bin/sh
echo "kotlinc JAVA_HOME=$JAVA_HOME"
if [ "$1" = "-script" ]; then
  for a in "$@"; do echo "kotlinc arg=$a"; done
  echo "kotlinc cwd=$(pwd)"
else
  while [ $# -gt 0 ]; do [ "$1" = "-d" ] && jar="$2"; shift; done
  : > "$jar"
fi
"#;

const FAILING_KOTLINC: &str = "#!/bin/sh\necho boom >&2\nexit 1\n";

const JAVA: &str = r#"#!/bin/sh
[ -f "$2" ] || { echo "no jar $2"; exit 3; }
echo "hello from java $3"
"#;

fn tool(dir: &std::path::Path, name: &str, body: &str) {
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn run_of(rig: &Rig) -> gpui_kit::Entity<ide_gpui::run::Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn config(rig: &Rig, rel: &str) -> ide_run::RunConfig {
    let file = rig.project().canonicalize().unwrap().join(rel);
    let found = ide_gpui::targets::find(rel, &std::fs::read_to_string(&file).unwrap());
    ide_gpui::targets::config(&found[0], &file, rel).unwrap()
}

/// Starts `config` and waits until `runs` new runs (the compile step is one, in a tab of its own) have ended: the
/// console texts of them all.
fn run_to_end(rig: &mut Rig, config: ide_run::RunConfig, runs: usize) -> String {
    let run = run_of(rig);
    let ids = |r: &ide_gpui::run::Run| (0..r.tab_count()).filter_map(|t| r.run_id(t)).collect::<Vec<_>>();
    let before = run.read_with(&rig.cx, |r, _| ids(r));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config.clone(), cx)));
    let ended = |r: &ide_gpui::run::Run| {
        (0..r.tab_count())
            .filter(|&t| r.run_id(t).is_some_and(|id| !before.contains(&id)) && r.exit_code(t).is_some())
            .collect::<Vec<_>>()
    };
    let r = run.clone();
    rig.until("the runs to end", |cx| r.read_with(cx, |r, _| ended(r).len() >= runs));
    run.read_with(&rig.cx, |r, cx| {
        let texts: Vec<String> = ended(r).into_iter().filter_map(|t| r.view(t)).map(|v| v.read(cx).text()).collect();
        texts.join("\n")
    })
}

fn files_of(dir: &std::path::Path) -> Vec<String> {
    let mut all = vec![dir.display().to_string()];
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        all.extend(if path.is_dir() { files_of(&path) } else { vec![path.display().to_string()] });
    }
    all.sort();
    all
}

#[gpui_kit::test]
fn standalone_kotlin_files_run_with_kotlinc_and_an_untrusted_project_starts_nothing(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("my dir/Hello World.kt", b"fun main() {\n    println(\"hi\")\n}\n"),
        ("my dir/tool.kts", b"println(args.size)\n"),
        (".openidea/settings.toml", b"[languages.java]\njdk = \"jdk\"\n"),
        ("jdk/release", b"JAVA_VERSION=\"21.0.1\"\n"),
    ];
    let mut rig = rig_with(cx, files);
    let bin = rig.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    tool(&bin, "kotlinc", KOTLINC);
    // The project JDK holds the only `java`: none is on the PATH.
    std::fs::create_dir_all(rig.project().join("jdk/bin")).unwrap();
    tool(&rig.project().join("jdk/bin"), "java", JAVA);
    // SAFETY: this test binary holds this one test, so nothing reads the environment meanwhile.
    unsafe { std::env::set_var("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default())) };
    let before = files_of(&rig.project());

    let kt = config(&rig, "my dir/Hello World.kt");
    let kts = config(&rig, "my dir/tool.kts");
    let ty = ide_gpui::runtypes::type_for("kotlin-file").unwrap();
    let mut params = kts.extras.params.clone();
    params.insert("programArgs".into(), "'one two' three".into());
    let kts = ty.apply(kts, params);

    let run = run_of(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(kt.clone(), cx)));
    for _ in 0..50 {
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(run.read_with(&rig.cx, |r, _| r.tab_count()), 0, "nothing starts in Restricted Mode");
    rig.trust();

    let out = run_to_end(&mut rig, kt.clone(), 2);
    assert!(out.contains("hello from java Hello_WorldKt"), "{out}");
    let jdk = rig.project().canonicalize().unwrap().join("jdk");
    assert!(
        out.contains(&format!("kotlinc JAVA_HOME={}", jdk.display())),
        "the compile step has the project JDK: {out}"
    );

    let out = run_to_end(&mut rig, kts, 1);
    let cwd = rig.project().canonicalize().unwrap().join("my dir");
    assert!(out.contains("kotlinc arg=one two") && out.contains("kotlinc arg=three"), "{out}");
    assert!(out.contains(&format!("kotlinc cwd={}", cwd.display())), "{out}");
    assert!(out.contains(&format!("kotlinc JAVA_HOME={}", jdk.display())), "a script gets it too: {out}");
    assert_eq!(files_of(&rig.project()), before, "the project folder gets no file");

    // A compiler that fails stops the run, though an older jar is there: java is not started.
    tool(&bin, "kotlinc", FAILING_KOTLINC);
    std::fs::write(&kt.args[1], "").unwrap();
    let out = run_to_end(&mut rig, kt, 1);
    assert!(out.contains("boom") && !out.contains("hello from java"), "{out}");
}
