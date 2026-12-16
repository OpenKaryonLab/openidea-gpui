//! The Cargo tool window on a real Cargo project (`cargo metadata`): its button, members, targets and features,
//! the feature checkbox and profile switch stored in the Rust settings, and Enter on a binary running it with them.

mod common;

use common::rig_with;
use gpui_kit::{Modifiers, TestAppContext};
use ide_gpui::workspace::ToolId;

const MANIFEST: &[u8] = b"[package]\nname = \"app\"\nversion = \"0.3.0\"\nedition = \"2021\"\n\n[features]\ndefault = [\"fast\"]\nfast = []\nloud = []\n";
const MAIN: &[u8] =
    b"fn main() {\n    println!(\"loud={} release={}\", cfg!(feature = \"loud\"), !cfg!(debug_assertions));\n}\n";

#[gpui_kit::test]
fn the_window_lists_the_package_and_its_choices_reach_a_run(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("Cargo.toml", MANIFEST), ("src/main.rs", MAIN)]);
    rig.trust();
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.pinned(ToolId::Cargo)), "a Cargo project shows the button");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Cargo, cx)));
    rig.until("the package", |cx| cx.debug_bounds("cargo-package-app").is_some());
    for row in ["cargo-targets-app", "cargo-target-app-bin-app", "cargo-features-app", "cargo-feature-app-loud"] {
        assert!(rig.cx.debug_bounds(row).is_some(), "{row}");
    }
    assert!(rig.cx.debug_bounds("cargo-feature-app-default").is_none(), "`default` is not a choice");

    let rust = |rig: &common::Rig| {
        let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
        ide_host::ops::project::settings_get(&backend.host, &backend.window).languages.rust
    };
    let loud = rig.cx.debug_bounds("cargo-feature-app-loud").unwrap().center();
    rig.cx.simulate_click(loud, Modifiers::none());
    let profile = rig.cx.debug_bounds("cargo-profile").unwrap().center();
    rig.cx.simulate_click(profile, Modifiers::none());
    let started = std::time::Instant::now();
    while rust(&rig).profile != "release" || rust(&rig).features != ["app/loud"] {
        assert!(started.elapsed().as_secs() < 30, "settings: {:?}", (rust(&rig).features, rust(&rig).profile));
        rig.cx.run_until_parked();
    }

    // Keyboard: the binary selected, Enter runs it with the chosen feature and profile.
    let bin = rig.cx.debug_bounds("cargo-target-app-bin-app").unwrap().center();
    rig.cx.simulate_click(bin, Modifiers::none());
    rig.cx.simulate_keystrokes("enter");
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the run's output", |cx| {
        run.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains("loud=true release=true")))
    });
    let text = run.read_with(&rig.cx, |r, cx| r.view(0).unwrap().read(cx).text());
    assert!(text.contains("--release --features app/loud -p app --bin app"), "{text}");
}

fn reload(rig: &mut common::Rig, gone: &'static str) {
    let button = rig.cx.debug_bounds("cargo-reload").unwrap().center();
    rig.cx.simulate_click(button, Modifiers::none());
    rig.cx.run_until_parked();
    rig.until("the reloaded package", |cx| {
        cx.debug_bounds("cargo-package-app").is_some() && cx.debug_bounds(gone).is_none()
    });
}

#[gpui_kit::test]
fn reloading_keeps_the_selected_target_while_it_exists(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("Cargo.toml", MANIFEST), ("src/main.rs", MAIN)]);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Cargo, cx)));
    rig.until("the target", |cx| cx.debug_bounds("cargo-target-app-bin-app").is_some());
    let bin = rig.cx.debug_bounds("cargo-target-app-bin-app").unwrap().center();
    rig.cx.simulate_click(bin, Modifiers::none());
    let button = rig.cx.debug_bounds("cargo-reload").unwrap().center();
    rig.cx.simulate_click(button, Modifiers::none());
    rig.cx.run_until_parked();
    rig.until("the reloaded target", |cx| cx.debug_bounds("cargo-target-app-bin-app").is_some());
    rig.cx.simulate_keystrokes("enter");
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the run's output", |cx| {
        run.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains("loud=false")))
    });
}

#[gpui_kit::test]
fn a_second_reload_while_loading_keeps_the_selected_target(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("Cargo.toml", MANIFEST), ("src/main.rs", MAIN)]);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Cargo, cx)));
    rig.until("the target", |cx| cx.debug_bounds("cargo-target-app-bin-app").is_some());
    let bin = rig.cx.debug_bounds("cargo-target-app-bin-app").unwrap().center();
    rig.cx.simulate_click(bin, Modifiers::none());
    // Two clicks before the first reload has read the project.
    let position = rig.cx.debug_bounds("cargo-reload").unwrap().center();
    rig.cx.update(|window, cx| {
        for _ in 0..2 {
            let (button, modifiers) = (gpui_kit::MouseButton::Left, Modifiers::none());
            let down = gpui_kit::MouseDownEvent { position, modifiers, button, click_count: 1, first_mouse: false };
            window.dispatch_event(gpui_kit::PlatformInput::MouseDown(down), cx);
            let up = gpui_kit::MouseUpEvent { position, modifiers, button, click_count: 1 };
            window.dispatch_event(gpui_kit::PlatformInput::MouseUp(up), cx);
        }
    });
    rig.cx.run_until_parked();
    rig.until("the reloaded target", |cx| cx.debug_bounds("cargo-target-app-bin-app").is_some());
    rig.cx.simulate_keystrokes("enter");
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the run's output", |cx| {
        run.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains("loud=false")))
    });
}

#[gpui_kit::test]
fn reloading_clears_the_selection_when_its_target_is_gone(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("Cargo.toml", MANIFEST), ("src/main.rs", MAIN)]);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Cargo, cx)));
    rig.until("the target", |cx| cx.debug_bounds("cargo-target-app-bin-app").is_some());
    let bin = rig.cx.debug_bounds("cargo-target-app-bin-app").unwrap().center();
    rig.cx.simulate_click(bin, Modifiers::none());
    let project = rig.project();
    std::fs::remove_file(project.join("src/main.rs")).unwrap();
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(project.join("src/lib.rs"), b"").unwrap();
    reload(&mut rig, "cargo-target-app-bin-app");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    assert!(run.read_with(&rig.cx, |r, _| r.view(0).is_none()), "nothing selected, nothing runs");
}

const LOCK: &str = r#"version = 4

[[package]]
name = "app"
version = "0.3.0"
dependencies = [
 "anyhow",
 "serde",
]

[[package]]
name = "anyhow"
version = "1.0.98"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "serde"
version = "1.0.229"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "serde_core",
]

[[package]]
name = "serde_core"
version = "1.0.229"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;

#[gpui_kit::test]
fn dependencies_list_the_lock_s_crates_and_open_their_source(cx: &mut TestAppContext) {
    let home = ide_gpui::modules::Caches::from_env().cargo_home.unwrap();
    let unpacked = ide_gpui::modules::registry_sources(&home, &[("serde_core".into(), "1.0.229".into())]);
    if unpacked.is_empty() {
        eprintln!("skipped: serde_core 1.0.229 is not unpacked in {}", home.display());
        return;
    }
    let mut rig = rig_with(cx, &[("Cargo.toml", MANIFEST), ("src/main.rs", MAIN), ("Cargo.lock", LOCK.as_bytes())]);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Cargo, cx)));
    rig.until("the dependencies", |cx| cx.debug_bounds("cargo-dependencies-app").is_some());
    assert!(rig.cx.debug_bounds("cargo-dependency-app-serde").is_none(), "folded until opened");
    let group = rig.cx.debug_bounds("cargo-dependencies-app").unwrap().center();
    rig.cx.simulate_click(group, Modifiers::none());
    rig.cx.simulate_keystrokes("right");
    rig.until("the direct crates", |cx| cx.debug_bounds("cargo-dependency-app-serde").is_some());
    assert!(rig.cx.debug_bounds("cargo-dependency-app-anyhow").is_some());
    assert!(rig.cx.debug_bounds("cargo-dependency-app-serde-serde_core").is_none());
    let serde = rig.cx.debug_bounds("cargo-dependency-app-serde").unwrap().center();
    rig.cx.simulate_click(serde, Modifiers::none());
    rig.cx.simulate_keystrokes("right");
    rig.until("the transitive crate", |cx| cx.debug_bounds("cargo-dependency-app-serde-serde_core").is_some());

    // Cmd+click (Ctrl+click here) on a crate opens its source from the cargo home.
    let core = rig.cx.debug_bounds("cargo-dependency-app-serde-serde_core").unwrap().center();
    let secondary = if cfg!(target_os = "macos") { Modifiers::command() } else { Modifiers::control() };
    rig.cx.simulate_click(core, secondary);
    let ws = rig.ws.clone();
    let opened = |cx: &mut gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).path.clone()))
    };
    rig.until("serde_core's source", |cx| opened(cx).is_some_and(|p| p.ends_with("serde_core-1.0.229/src/lib.rs")));
}

fn member(name: &str, dependencies: &str) -> String {
    format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{dependencies}")
}

#[gpui_kit::test]
fn the_publish_order_lists_dependencies_first_and_opens_a_manifest(cx: &mut TestAppContext) {
    let root = "[workspace]\nmembers = [\"a\", \"b\", \"c\"]\nresolver = \"2\"\n";
    let manifests = [
        ("Cargo.toml", root.to_owned()),
        (
            "a/Cargo.toml",
            member("a", "b = { path = \"../b\", version = \"0.1.0\" }\nc = { path = \"../c\", version = \"0.1.0\" }\n"),
        ),
        ("b/Cargo.toml", member("b", "c = { path = \"../c\", version = \"0.1.0\" }\n")),
        ("c/Cargo.toml", member("c", "")),
    ];
    let mut files: Vec<(&str, &[u8])> = manifests.iter().map(|(p, t)| (*p, t.as_bytes())).collect();
    files.extend([("a/src/lib.rs", &b""[..]), ("b/src/lib.rs", &b""[..]), ("c/src/lib.rs", &b""[..])]);
    let mut rig = rig_with(cx, &files);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Cargo, cx)));
    rig.until("the packages", |cx| cx.debug_bounds("cargo-package-a").is_some());
    let project = rig.project();
    let read = || manifests.iter().map(|(p, _)| std::fs::read(project.join(p)).unwrap()).collect::<Vec<_>>();
    let before = read();

    let show = |rig: &mut common::Rig| {
        let package = rig.cx.debug_bounds("cargo-package-a").unwrap().center();
        rig.cx.simulate_click(package, Modifiers::none());
        let button = rig.cx.debug_bounds("cargo-publish-order").unwrap().center();
        rig.cx.simulate_click(button, Modifiers::none());
        rig.until("the dialog", |cx| cx.debug_bounds("publish-step-2").is_some());
    };
    show(&mut rig);
    assert!(rig.cx.debug_bounds("publish-step-3").is_none(), "c, b, a: each once");
    rig.cx.simulate_keystrokes("enter");
    let ws = rig.ws.clone();
    let opened = |cx: &mut gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).path.clone()))
    };
    rig.until("c's manifest", |cx| opened(cx).is_some_and(|p| p.ends_with("c/Cargo.toml")));
    assert!(rig.cx.debug_bounds("publish-step-0").is_none(), "Enter closes the dialog");

    show(&mut rig);
    rig.cx.simulate_keystrokes("down down enter");
    rig.until("a's manifest", |cx| opened(cx).is_some_and(|p| p.ends_with("a/Cargo.toml")));
    assert_eq!(read(), before, "the preview edits no manifest");
}

fn three_crates() -> Vec<(&'static str, String)> {
    let dep = |n: &str| format!("{n} = {{ path = \"../{n}\", version = \"0.1.0\" }}\n");
    vec![
        ("Cargo.toml", "[workspace]\nmembers = [\"a\", \"b\", \"c\"]\nresolver = \"2\"\n".to_owned()),
        ("a/Cargo.toml", member("a", &(dep("b") + &dep("c")))),
        ("b/Cargo.toml", member("b", &dep("c"))),
        ("c/Cargo.toml", member("c", "")),
        ("a/src/lib.rs", String::new()),
        ("b/src/lib.rs", String::new()),
        ("c/src/lib.rs", String::new()),
    ]
}

fn open_publish_order(rig: &mut common::Rig) {
    let package = rig.cx.debug_bounds("cargo-package-a").unwrap().center();
    rig.cx.simulate_click(package, Modifiers::none());
    let button = rig.cx.debug_bounds("cargo-publish-order").unwrap().center();
    rig.cx.simulate_click(button, Modifiers::none());
    rig.until("the dialog", |cx| cx.debug_bounds("publish-step-2").is_some());
}

fn three_crates_rig(cx: &mut TestAppContext) -> common::Rig {
    let owned = three_crates();
    let files: Vec<(&str, &[u8])> = owned.iter().map(|(p, t)| (*p, t.as_bytes())).collect();
    let mut rig = rig_with(cx, &files);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Cargo, cx)));
    rig.until("the packages", |cx| cx.debug_bounds("cargo-package-a").is_some());
    rig
}

#[gpui_kit::test]
fn tab_leaves_the_list_and_enter_then_closes_without_opening_a_manifest(cx: &mut TestAppContext) {
    let mut rig = three_crates_rig(cx);
    open_publish_order(&mut rig);
    rig.cx.simulate_keystrokes("tab enter");
    rig.until("the dialog closed", |cx| cx.debug_bounds("publish-step-0").is_none());
    rig.cx.run_until_parked();
    let opened = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).path.clone()));
    assert!(opened.is_none(), "nothing opens: {opened:?}");
}

#[gpui_kit::test]
fn escape_closes_the_dialog_and_restores_the_focus(cx: &mut TestAppContext) {
    let mut rig = three_crates_rig(cx);
    let package = rig.cx.debug_bounds("cargo-package-a").unwrap().center();
    rig.cx.simulate_click(package, Modifiers::none());
    let before = rig.cx.update(|window, cx| window.focused(cx));
    assert!(before.is_some());
    open_publish_order(&mut rig);
    rig.cx.simulate_keystrokes("escape");
    rig.until("the dialog closed", |cx| cx.debug_bounds("publish-step-0").is_none());
    assert_eq!(rig.cx.update(|window, cx| window.focused(cx)), before);
}

#[gpui_kit::test]
fn the_action_without_a_selected_package_shows_the_cargo_window_and_says_what_to_do(cx: &mut TestAppContext) {
    let owned = three_crates();
    let files: Vec<(&str, &[u8])> = owned.iter().map(|(p, t)| (*p, t.as_bytes())).collect();
    let mut rig = rig_with(cx, &files);
    rig.trust();
    rig.cx.dispatch_action(ide_gpui::cargo::ShowPublishOrder);
    rig.until("the Cargo window", |cx| cx.debug_bounds("cargo-publish-order").is_some());
    rig.until("the packages", |cx| cx.debug_bounds("cargo-package-a").is_some());
    assert!(rig.cx.debug_bounds("publish-step-0").is_none());
    rig.cx.run_until_parked();
    let said = rig.ws.read_with(&rig.cx, |w, cx| {
        w.overlay().read(cx).log().iter().any(|e| e.text.contains("Select a workspace member"))
    });
    assert!(said);
}

#[gpui_kit::test]
fn the_action_takes_the_only_package(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("Cargo.toml", MANIFEST), ("src/main.rs", MAIN)]);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Cargo, cx)));
    rig.until("the package", |cx| cx.debug_bounds("cargo-package-app").is_some());
    rig.cx.dispatch_action(ide_gpui::cargo::ShowPublishOrder);
    rig.until("the dialog", |cx| cx.debug_bounds("publish-step-0").is_some());
    assert!(rig.cx.debug_bounds("publish-step-1").is_none());
}

#[gpui_kit::test]
fn the_action_before_the_window_was_opened_opens_the_dialog_for_the_only_package(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("Cargo.toml", MANIFEST), ("src/main.rs", MAIN)]);
    rig.trust();
    rig.cx.dispatch_action(ide_gpui::cargo::ShowPublishOrder);
    rig.until("the dialog", |cx| cx.debug_bounds("publish-step-0").is_some());
}

#[gpui_kit::test]
fn shift_tab_comes_back_to_the_list_and_enter_opens_the_manifest(cx: &mut TestAppContext) {
    let mut rig = three_crates_rig(cx);
    open_publish_order(&mut rig);
    rig.cx.simulate_keystrokes("tab shift-tab enter");
    let ws = rig.ws.clone();
    rig.until("c's manifest", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("c/Cargo.toml")))
    });
}

#[gpui_kit::test]
fn a_request_before_a_failed_load_does_not_open_the_dialog_on_a_later_reload(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            (
                "Cargo.toml",
                b"[package
",
            ),
            ("src/main.rs", MAIN),
        ],
    );
    rig.trust();
    rig.cx.dispatch_action(ide_gpui::cargo::ShowPublishOrder);
    rig.until("the error", |cx| cx.debug_bounds("cargo-error").is_some());
    rig.cx.run_until_parked();
    std::fs::write(rig.project().join("Cargo.toml"), MANIFEST).unwrap();
    let button = rig.cx.debug_bounds("cargo-reload").unwrap().center();
    rig.cx.simulate_click(button, Modifiers::none());
    rig.until("the package", |cx| cx.debug_bounds("cargo-package-app").is_some());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("publish-step-0").is_none());
}

#[gpui_kit::test]
fn the_action_after_a_failed_load_reads_the_project_again(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            (
                "Cargo.toml",
                b"[package
",
            ),
            ("src/main.rs", MAIN),
        ],
    );
    rig.trust();
    rig.cx.dispatch_action(ide_gpui::cargo::ShowPublishOrder);
    rig.until("the error", |cx| cx.debug_bounds("cargo-error").is_some());
    rig.cx.run_until_parked();
    std::fs::write(rig.project().join("Cargo.toml"), MANIFEST).unwrap();
    rig.cx.dispatch_action(ide_gpui::cargo::ShowPublishOrder);
    rig.until("the dialog", |cx| cx.debug_bounds("publish-step-0").is_some());
}
