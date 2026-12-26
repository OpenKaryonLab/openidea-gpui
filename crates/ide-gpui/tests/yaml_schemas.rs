//! JSON Schema mappings written into `settings.toml` by hand reach yaml-language-server while the file is open.
//! The status bar shows the schema of a JSON file too.
//! Runs on request (`-- --ignored`) with yaml-language-server and vscode-json-language-server on the PATH.

mod common;

use common::rig_prepared;
use gpui_kit::TestAppContext;
use std::time::Duration;

const SCHEMA: &str = r#"{"type": "object", "properties": {"retries": {"type": "integer"}}}"#;

#[gpui_kit::test]
#[ignore = "needs yaml-language-server"]
fn a_hand_edited_schema_mapping_validates_the_open_file(cx: &mut TestAppContext) {
    let mut rig =
        rig_prepared(cx, &[("config.yaml", b"retries: many\n"), ("schema.json", SCHEMA.as_bytes())], false, |_| {});
    rig.trust();
    let file = rig.project().join("config.yaml");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    // The server is up and has checked the file without a schema before the mapping is added.
    rig.until("yaml-language-server", |cx| {
        intel.read_with(cx, |i, _| i.server_lines().iter().any(|l| l == "yaml-language-server: ready"))
    });
    std::thread::sleep(Duration::from_secs(2));
    rig.cx.run_until_parked();
    let before = intel.read_with(&rig.cx, |i, _| i.diagnostics_for(&file));
    assert!(before.is_empty(), "{before:?}");

    std::fs::write(
        rig.dir.path().join("config/settings.toml"),
        "[[jsonSchemas]]\nname = \"config\"\nschema = \"schema.json\"\nfiles = [\"config.yaml\"]\n",
    )
    .unwrap();
    rig.until("the schema's diagnostic", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        std::thread::sleep(Duration::from_millis(20));
        intel.read_with(cx, |i, _| i.diagnostics_for(&file).iter().any(|d| d.message.contains("Incorrect type")))
    });
}

#[gpui_kit::test]
#[ignore = "needs vscode-json-language-server"]
fn the_status_bar_shows_the_schema_of_a_json_file(cx: &mut TestAppContext) {
    let mut rig = rig_prepared(cx, &[("config.json", b"{\"retries\": 1}\n")], false, |_| {});
    rig.trust();
    let file = rig.project().join("config.json");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    rig.until("vscode-json-language-server", |cx| {
        intel.read_with(cx, |i, _| i.server_lines().iter().any(|l| l == "vscode-json-language-server: ready"))
    });
    for _ in 0..200 {
        rig.cx.executor().advance_clock(Duration::from_millis(500));
        std::thread::sleep(Duration::from_millis(20));
        rig.cx.run_until_parked();
        if rig.cx.debug_bounds("status-schema").is_some() {
            return;
        }
    }
    panic!("no schema in the status bar");
}
