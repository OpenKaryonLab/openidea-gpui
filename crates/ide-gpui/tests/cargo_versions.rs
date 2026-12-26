//! `Cargo.toml` newer-version hints: an info problem on an outdated requirement, its Update quick fix, and nothing
//! asked when only the configured registries may be used. crates.io's answers come from a seeded cache, so the
//! tests run offline and do not change with new releases.

mod common;

use gpui_kit::component::input::Position;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use ide_core::Severity;
use ide_gpui::editor::DocView;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MANIFEST: &[u8] =
    b"[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\nanyhow = \"1.0.1\"\n";

/// Answers crates.io as `key` (the version cache's file name) with `rows`, fresh for the next hour.
fn seed(rig: &common::Rig, key: &str, rows: &[&str]) {
    let dir = rig.dir.path().join("data/cache/dependency-versions");
    std::fs::create_dir_all(&dir).unwrap();
    let fetched = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
    let entry = serde_json::json!({ "fetched": fetched, "versions": rows });
    std::fs::write(dir.join(format!("{key}.json")), entry.to_string()).unwrap();
}

/// The cache key of a lookup whose argument is not a file name: a search, or features at a requirement.
fn hashed(id: &str, argument: &str) -> String {
    let mut hash = DefaultHasher::new();
    argument.hash(&mut hash);
    format!("{id}-{:016x}", hash.finish())
}

fn open(rig: &mut common::Rig) -> Entity<DocView> {
    let file = rig.project().join("Cargo.toml");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn hints(rig: &common::Rig, path: &Path) -> Vec<ide_core::Diagnostic> {
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    intel
        .read_with(&rig.cx, |i, _| i.diagnostics_for(path))
        .into_iter()
        .filter(|d| d.server.as_deref() == Some(ide_gpui::manifest::PRODUCER))
        .collect()
}

/// The editor's timers run on the test clock.
fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.update(|window, _| window.refresh());
}

fn text(view: &Entity<DocView>, cx: &VisualTestContext) -> String {
    view.read_with(cx, |v, cx| v.text(cx))
}

#[gpui_kit::test]
fn an_outdated_crate_is_a_problem_and_alt_enter_updates_it(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("Cargo.toml", MANIFEST), ("src/lib.rs", b"")]);
    seed(&rig, "crates-io-anyhow", &["1.0.99", "1.0.98", "1.0.1", "1.0.0"]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let path = rig.project().join("Cargo.toml");
    let view = open(&mut rig);
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let outdated = |cx: &mut VisualTestContext| {
        intel.read_with(cx, |i, _| i.diagnostics_for(&path)).iter().any(|d| d.message.starts_with("A newer"))
    };
    rig.until("the hint", |cx| {
        settle(cx);
        outdated(cx)
    });
    let found = hints(&rig, &path);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].severity, Severity::Info);
    assert_eq!((found[0].range.start.line, found[0].range.start.col, found[0].range.end.col), (6, 10, 15));
    let latest = found[0].message.strip_prefix("A newer version is available: ").unwrap().to_owned();
    assert_eq!(latest, "1.0.99");
    // Problems lists it with the rest of the project's problems.
    assert!(intel.read_with(&rig.cx, |i, _| i.files()).iter().any(|(p, list)| p == &path && !list.is_empty()));

    // A second view of the file: closing it leaves the hint, the first view still shows the file.
    let ws = rig.ws.clone();
    let views = |n: usize| {
        let ws = ws.clone();
        move |cx: &mut VisualTestContext| ws.read_with(cx, |w, cx| w.editors().read(cx).shown().len() == n)
    };
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.editors().update(cx, |a, cx| a.split(ide_gpui::groups::Dir::Row, false, cx)))
    });
    rig.until("the second view", views(2));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.editors().update(cx, |a, cx| a.close_active(window, cx))));
    rig.until("the view closed", views(1));
    rig.cx.run_until_parked();
    assert_eq!(hints(&rig, &path).len(), 1, "the other view keeps the hint");

    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(6, 12), window, cx);
    });
    rig.cx.simulate_keystrokes("alt-enter");
    rig.until("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    rig.cx.simulate_keystrokes("enter");
    let updated = format!("anyhow = \"{latest}\"\n");
    rig.until("the update", |cx| text(&view, cx).ends_with(&updated));
    // The new requirement is the latest one: the check finds nothing left to update.
    let end = Instant::now() + Duration::from_secs(3);
    rig.until("the check of the new text", |cx| {
        settle(cx);
        Instant::now() >= end && !outdated(cx)
    });
}

#[gpui_kit::test]
fn configured_registries_only_asks_crates_io_nothing(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("Cargo.toml", MANIFEST), ("src/lib.rs", b"")]);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "toolDownloads.configuredRegistriesOnly".into(),
        "true".into(),
    )
    .unwrap();
    let path = rig.project().join("Cargo.toml");
    open(&mut rig);
    let end = Instant::now() + Duration::from_secs(3);
    rig.until("the check to have run", |cx| {
        settle(cx);
        Instant::now() >= end
    });
    assert!(hints(&rig, &path).is_empty());
    let cached: Vec<_> =
        walk(rig.dir.path()).into_iter().filter(|p| p.to_string_lossy().contains("crates-io")).collect();
    assert!(cached.is_empty(), "nothing fetched: {cached:?}");
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .flatten()
        .flat_map(|e| {
            let p = e.path();
            if p.is_dir() { walk(&p) } else { vec![p] }
        })
        .collect()
}

fn open_at(rig: &mut common::Rig, at: Position) -> Entity<gpui_kit::component::input::EditorState> {
    let view = open(rig);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(at, window, cx);
    });
    state
}

fn listed(state: &Entity<gpui_kit::component::input::EditorState>, cx: &mut VisualTestContext) -> Vec<String> {
    settle(cx);
    state.read_with(cx, |s, _| s.completion_menu_state().items.iter().map(|i| i.label.clone()).collect())
}

#[gpui_kit::test]
fn typing_a_crate_name_offers_it_from_crates_io_with_its_latest_version(cx: &mut TestAppContext) {
    let manifest = b"[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n\n";
    let mut rig = common::rig_with(cx, &[("Cargo.toml", manifest), ("src/lib.rs", b"")]);
    for typed in ["s", "se", "ser", "serd"] {
        seed(&rig, &hashed("crates-io-search", typed), &["serde\t1.0.228", "serde_json\t1.0.145"]);
    }
    seed(&rig, "crates-io-serde", &["1.0.228", "1.0.227", "1.0.1", "1.0.0"]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let state = open_at(&mut rig, Position::new(6, 0));
    rig.cx.simulate_keystrokes("s e r d");
    let s = state.clone();
    rig.until("serde in the list", move |cx| listed(&s, cx).first().is_some_and(|l| l == "serde"));
    rig.cx.simulate_keystrokes("enter");
    let s = state.clone();
    rig.until("the inserted line", move |cx| s.read_with(cx, |s, _| s.text().to_string().contains("\nserde = \"1.")));
    let text = state.read_with(&rig.cx, |s, _| s.text().to_string());
    let line = text.lines().find(|l| l.starts_with("serde = ")).unwrap().to_owned();
    assert_eq!(line, "serde = \"1.0.228\"");

    // Inside the version, the versions of serde, newest first.
    let row = text.lines().position(|l| l.starts_with("serde = ")).unwrap() as u32;
    state.update_in(&mut rig.cx, |s, window, cx| s.set_cursor_position(Position::new(row, 9), window, cx));
    rig.cx.simulate_keystrokes("1");
    let s = state.clone();
    rig.until("the versions", move |cx| listed(&s, cx).first().is_some_and(|l| l.starts_with("1.")));
    let versions = listed(&state, &mut rig.cx);
    assert_eq!(versions, ["1.0.228", "1.0.227", "1.0.1", "1.0.0"]);
}

#[gpui_kit::test]
fn a_features_list_offers_the_features_of_its_crate(cx: &mut TestAppContext) {
    let manifest = b"[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n\
serde = { version = \"1.0\", features = [\"\"] }\n";
    let mut rig = common::rig_with(cx, &[("Cargo.toml", manifest), ("src/lib.rs", b"")]);
    seed(&rig, &hashed("crates-io-features", "serde\n1.0"), &["alloc", "derive", "rc", "serde_derive", "std"]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let at = "serde = { version = \"1.0\", features = [\"".len() as u32;
    let state = open_at(&mut rig, Position::new(6, at));
    rig.cx.simulate_keystrokes("d");
    let s = state.clone();
    rig.until("the features", move |cx| listed(&s, cx).contains(&"derive".to_owned()));
    let features = listed(&state, &mut rig.cx);
    assert!(features.contains(&"std".to_owned()) && !features.contains(&"default".to_owned()), "{features:?}");
    let derive = features.iter().position(|f| f == "derive").unwrap();
    for _ in 0..derive {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    let s = state.clone();
    rig.until("the feature", move |cx| {
        s.read_with(cx, |s, _| s.text().to_string().contains("features = [\"derive\"]"))
    });
}
