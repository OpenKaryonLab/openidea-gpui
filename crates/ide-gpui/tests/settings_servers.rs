//! Settings › Languages & Frameworks › Language Servers: the servers a user defines round-trip through
//! `settings.toml`, bad input stays out of the draft, other entries survive every edit, and an
//! untrusted project starts nothing.

mod common;

use gpui_kit::{AppContext as _, Entity, TestAppContext};
use ide_gpui::settings::pages::servers::{Field, ServersView};
use ide_gpui::settings::{Draft, PageScope};
use serde_json::{Value as Json, json};

fn draft(rig: &mut common::Rig) -> Entity<Draft> {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| cx.new(|_| Draft::new(backend)))
}

fn view(rig: &mut common::Rig, draft: &Entity<Draft>) -> Entity<ServersView> {
    rig.cx.update(|window, cx| cx.new(|cx| ServersView::new(draft.clone(), window, cx)))
}

fn type_in(rig: &mut common::Rig, view: &Entity<ServersView>, field: Field, text: &str) {
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.set_field(field, text, window, cx)));
    rig.cx.run_until_parked();
}

fn act(
    rig: &mut common::Rig,
    view: &Entity<ServersView>,
    f: impl FnOnce(&mut ServersView, &mut gpui_kit::Window, &mut gpui_kit::Context<ServersView>),
) {
    rig.cx.update(|window, cx| view.update(cx, |v, cx| f(v, window, cx)));
    rig.cx.run_until_parked();
}

fn text(rig: &common::Rig, view: &Entity<ServersView>, field: Field) -> String {
    view.read_with(&rig.cx, |v, cx| v.text_of(field, cx))
}

fn error(rig: &common::Rig, view: &Entity<ServersView>, field: Field) -> Option<String> {
    view.read_with(&rig.cx, |v, cx| v.error(field, cx))
}

fn modified(rig: &mut common::Rig, draft: &Entity<Draft>) -> bool {
    rig.cx.update(|_, cx| draft.read(cx).modified())
}

fn apply(rig: &mut common::Rig, draft: &Entity<Draft>) {
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    let d = draft.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&d, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true), "{:?}", rig.cx.update(|_, cx| draft.read(cx).error().map(str::to_owned)));
    rig.cx.run_until_parked();
}

/// Writes `entries` to the user settings, as a hand edit would.
fn seed(rig: &mut common::Rig, entries: &[(&str, Json)]) {
    let draft = draft(rig);
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| {
            for (name, entry) in entries {
                d.set(&format!("languageServers.{name}"), entry.clone(), PageScope::Global, cx);
            }
        })
    });
    apply(rig, &draft);
}

fn user_file(rig: &common::Rig) -> String {
    std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap_or_default()
}

/// The lines of the `[languageServers.<name>]` table.
fn table(file: &str, name: &str) -> String {
    let header = format!("[languageServers.{name}]");
    let mut lines = file.lines().skip_while(|l| l.trim() != header);
    let first = lines.next().unwrap_or_default();
    std::iter::once(first)
        .chain(lines.take_while(|l| !l.starts_with('[')))
        .collect::<Vec<_>>()
        .join("\n")
        .trim_end()
        .to_owned()
}

fn effective(rig: &common::Rig, name: &str) -> ide_core::settings::LanguageServerSettings {
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    host.global_settings.effective().language_servers[name].clone()
}

fn fill(rig: &mut common::Rig, view: &Entity<ServersView>, fields: &[(Field, &str)]) {
    for (field, value) in fields {
        type_in(rig, view, *field, value);
    }
}

const PYTHON: &[(Field, &str)] = &[
    (Field::Name, "my-py"),
    (Field::Command, "my-pyright"),
    (Field::Args, "--stdio \"--log file.txt\" \"\""),
    (Field::Languages, "python"),
    (Field::Markers, "pyproject.toml, setup.py"),
    (Field::Init, "{\"analysis\": {\"mode\": \"strict\"}}"),
    (Field::Settings, "{\"python\": {\"venv\": \"x\"}}"),
];

#[gpui_kit::test]
fn a_python_server_round_trips_and_a_second_one_leaves_the_first_alone(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    let d = draft(&mut rig);
    let v = view(&mut rig, &d);
    assert!(!v.read_with(&rig.cx, |v, cx| v.can_add(cx)), "an empty form adds nothing");
    fill(&mut rig, &v, PYTHON);
    assert!(v.read_with(&rig.cx, |v, cx| v.can_add(cx)), "{:?}", v.read_with(&rig.cx, |v, cx| v.errors(cx)));
    act(&mut rig, &v, |v, w, cx| v.add(w, cx));
    apply(&mut rig, &d);

    let s = effective(&rig, "my-py");
    assert_eq!(s.command, "my-pyright");
    assert_eq!(s.args, Some(vec!["--stdio".to_owned(), "--log file.txt".to_owned(), String::new()]));
    assert_eq!(s.languages, ["python"]);
    assert_eq!(s.root_markers, ["pyproject.toml", "setup.py"]);
    assert_eq!(s.initialization_options, Some(json!({"analysis": {"mode": "strict"}})));
    assert_eq!(s.settings, Some(json!({"python": {"venv": "x"}})));
    assert!(s.enabled);

    let d2 = draft(&mut rig);
    let v2 = view(&mut rig, &d2);
    let listed = v2.read_with(&rig.cx, |v, cx| v.servers(cx));
    assert_eq!((listed.len(), listed[0].name.as_str(), listed[0].command.as_str()), (1, "my-py", "my-pyright"));
    act(&mut rig, &v2, |v, w, cx| v.select("my-py", w, cx));
    for (field, want) in &PYTHON[1..5] {
        assert_eq!(text(&rig, &v2, *field), *want, "{field:?}");
    }
    for (field, want) in &PYTHON[5..] {
        let shown: Json = serde_json::from_str(&text(&rig, &v2, *field)).unwrap();
        assert_eq!(shown, serde_json::from_str::<Json>(want).unwrap(), "{field:?}");
    }
    assert!(!modified(&mut rig, &d2), "showing a server stages nothing");

    let first = table(&user_file(&rig), "my-py");
    assert!(first.contains("pyproject.toml"), "{first}");
    act(&mut rig, &v2, |v, w, cx| v.clear(w, cx));
    fill(
        &mut rig,
        &v2,
        &[(Field::Name, "my-go"), (Field::Command, "gopls"), (Field::Languages, "go"), (Field::Markers, "go.mod")],
    );
    act(&mut rig, &v2, |v, w, cx| v.add(w, cx));
    type_in(&mut rig, &v2, Field::Command, "gopls-nightly");
    apply(&mut rig, &d2);
    assert_eq!(effective(&rig, "my-go").command, "gopls-nightly");
    assert_eq!(table(&user_file(&rig), "my-py"), first, "the first server's text is unchanged");
}

#[gpui_kit::test]
fn bad_input_shows_its_error_and_stages_nothing(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    seed(&mut rig, &[("taken", json!({"command": "x", "languages": ["python"]}))]);
    let d = draft(&mut rig);
    let v = view(&mut rig, &d);
    let base = [(Field::Command, "c"), (Field::Languages, "python")];
    let attempts: [(Field, &str, &str); 8] = [
        (Field::Name, "taken", "`taken` already exists"),
        (Field::Name, "pyright", "already exists"),
        (Field::Name, "bad name", "Letters, digits"),
        (Field::Name, "gopls", "already exists"),
        (Field::Init, "{\"a\": }", "line 1"),
        (Field::Settings, "{\"a\": {\"b\": null}}", "null"),
        (Field::Args, "--a \"b", "Unclosed quote"),
        (Field::Languages, "python, klingon", "Unknown language `klingon`"),
    ];
    for (field, value, want) in attempts {
        act(&mut rig, &v, |v, w, cx| v.clear(w, cx));
        fill(&mut rig, &v, &[(Field::Name, "fresh")]);
        fill(&mut rig, &v, &base);
        type_in(&mut rig, &v, field, value);
        let got = error(&rig, &v, field).unwrap_or_default();
        assert!(got.contains(want), "{field:?} {value:?}: {got}");
        act(&mut rig, &v, |v, w, cx| v.add(w, cx));
        assert!(!modified(&mut rig, &d), "{field:?} {value:?} was staged");
    }

    act(&mut rig, &v, |v, w, cx| v.select("taken", w, cx));
    type_in(&mut rig, &v, Field::Init, "{\"a\": ");
    assert!(error(&rig, &v, Field::Init).is_some());
    assert!(!modified(&mut rig, &d), "an invalid edit stages nothing");
    assert_blocked(&mut rig, &d);
    type_in(&mut rig, &v, Field::Init, "{\"a\": 1}");
    assert!(modified(&mut rig, &d));
    type_in(&mut rig, &v, Field::Init, "{\"a\": ");
    assert_blocked(&mut rig, &d);
    type_in(&mut rig, &v, Field::Init, "");
    assert!(!modified(&mut rig, &d), "putting everything back drops the edit");
    apply(&mut rig, &d);
}

/// Apply (and so OK) does nothing while a field holds an error, and says why.
fn assert_blocked(rig: &mut common::Rig, d: &Entity<Draft>) {
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    let draft = d.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the answer", |_| done.get().is_some());
    assert_eq!(done.get(), Some(false));
    let error = rig.cx.update(|_, cx| d.read(cx).error().map(str::to_owned));
    assert!(error.is_some_and(|e| e.contains("Language Servers")));
}

#[gpui_kit::test]
fn an_emptied_command_blocks_apply_and_keeps_the_row(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    seed(
        &mut rig,
        &[
            ("keep", json!({"command": "x", "languages": ["python"]})),
            ("other", json!({"command": "o", "languages": ["go"]})),
        ],
    );
    let d = draft(&mut rig);
    let v = view(&mut rig, &d);
    act(&mut rig, &v, |v, w, cx| v.select("keep", w, cx));
    type_in(&mut rig, &v, Field::Command, "p");
    type_in(&mut rig, &v, Field::Command, "");
    assert_eq!(error(&rig, &v, Field::Command).as_deref(), Some("Required"));
    assert_blocked(&mut rig, &d);
    act(&mut rig, &v, |v, w, cx| v.select("other", w, cx));
    assert_eq!(v.read_with(&rig.cx, |v, _| v.selected().map(str::to_owned)).as_deref(), Some("keep"));
    assert_eq!(text(&rig, &v, Field::Command), "", "the typed text stays");
    type_in(&mut rig, &v, Field::Command, "z");
    apply(&mut rig, &d);
    assert_eq!(effective(&rig, "keep").command, "z");
}

#[gpui_kit::test]
fn a_field_edit_leaves_what_the_file_gained_meanwhile(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    seed(&mut rig, &[("keep", json!({"command": "x", "languages": ["python"], "env": {"A": "1"}}))]);
    let d = draft(&mut rig);
    let v = view(&mut rig, &d);
    act(&mut rig, &v, |v, w, cx| v.select("keep", w, cx));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    host.global_settings
        .set(ide_workspace::SettingsScope::Global, "languageServers.keep.env", json!({"A": "2"}))
        .unwrap();
    let file = rig.dir.path().join("config/settings.toml");
    std::fs::write(&file, format!("# mine\n{}", std::fs::read_to_string(&file).unwrap())).unwrap();
    type_in(&mut rig, &v, Field::Command, "y");
    apply(&mut rig, &d);
    assert_eq!(effective(&rig, "keep").command, "y");
    assert_eq!(effective(&rig, "keep").env["A"], "2", "the env changed meanwhile is not reverted");
    assert!(user_file(&rig).starts_with("# mine"));
    type_in(&mut rig, &v, Field::Command, "yz");
    type_in(&mut rig, &v, Field::Command, "y");
    assert!(!modified(&mut rig, &d), "setting a field back drops its edit");
}

fn press(rig: &mut common::Rig, keys: &str) {
    rig.cx.simulate_keystrokes(keys);
    rig.cx.run_until_parked();
}

fn click(rig: &mut common::Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn the_list_takes_the_checkbox_and_the_keyboard_without_mixing_them_up(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::cmake::current;
    let mut rig = common::rig(cx);
    seed(
        &mut rig,
        &[
            ("alpha", json!({"command": "a", "languages": ["python"]})),
            ("beta", json!({"command": "b", "languages": ["go"]})),
        ],
    );
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|window, cx| ide_gpui::settings::open(backend, Some("languages.languageServers"), window, cx));
    rig.until("the page", |cx| {
        cx.update(|window, cx| {
            window.refresh();
            current::<ServersView>(cx).is_some()
        })
    });
    let v = rig.cx.update(|_, cx| current::<ServersView>(cx)).unwrap();
    let settings = rig.cx.update(|_, cx| ide_gpui::settings::dialog_view(cx)).expect("Settings is open");
    let d = settings.read_with(&rig.cx, |s, _| s.draft.clone());
    let enabled = |rig: &mut common::Rig, name: &str| {
        rig.cx.update(|_, cx| d.read(cx).get(&format!("languageServers.{name}.enabled"), PageScope::Global))
    };
    let selected = |rig: &common::Rig| v.read_with(&rig.cx, |v, _| v.selected().map(str::to_owned));

    click(&mut rig, "language-server-on-1");
    assert_eq!(enabled(&mut rig, "beta"), json!(false), "the checkbox turns the server off");
    assert_eq!(selected(&rig), None, "and does not select its row");
    click(&mut rig, "language-server-on-1");
    assert_eq!(enabled(&mut rig, "beta"), json!(true));

    click(&mut rig, "language-server-1");
    assert_eq!(selected(&rig).as_deref(), Some("beta"));
    let focus_list = |rig: &mut common::Rig| rig.cx.update(|window, cx| v.update(cx, |v, cx| v.focus_list(window, cx)));
    focus_list(&mut rig);
    press(&mut rig, "tab");
    press(&mut rig, "space");
    assert_eq!(enabled(&mut rig, "beta"), json!(true), "Space on a checkbox does not toggle the selected server");

    focus_list(&mut rig);
    press(&mut rig, "space");
    assert_eq!(enabled(&mut rig, "beta"), json!(false), "Space on the list toggles the selected server");
    press(&mut rig, "up");
    assert_eq!(selected(&rig).as_deref(), Some("alpha"));
}

#[gpui_kit::test]
fn reset_and_remove_keep_every_other_entry(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    seed(
        &mut rig,
        &[
            ("pyright", json!({"enabled": false})),
            ("keep", json!({"command": "x", "languages": ["python"], "env": {"A": "1"}, "features": ["hover"]})),
            ("other", json!({"command": "o", "languages": ["go"], "env": {"B": "2"}})),
        ],
    );
    let before = user_file(&rig);
    let d = draft(&mut rig);
    let v = view(&mut rig, &d);
    let listed: Vec<String> = v.read_with(&rig.cx, |v, cx| v.servers(cx)).into_iter().map(|s| s.name).collect();
    assert_eq!(listed, ["keep", "other"], "the override of a built-in server is not listed");

    act(&mut rig, &v, |v, w, cx| v.select("keep", w, cx));
    type_in(&mut rig, &v, Field::Command, "y");
    assert!(modified(&mut rig, &d));
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.reset(cx)));
    apply(&mut rig, &d);
    assert_eq!(user_file(&rig), before, "reset writes nothing");

    // The form follows a Reset: the discarded value does not come back with the next edit.
    type_in(&mut rig, &v, Field::Args, "--x");
    let field = |rig: &mut common::Rig, key: &str| {
        rig.cx.update(|_, cx| d.read(cx).get(&format!("languageServers.keep.{key}"), PageScope::Global))
    };
    assert_eq!((field(&mut rig, "command"), field(&mut rig, "args")), (json!("x"), json!(["--x"])));
    assert_eq!(text(&rig, &v, Field::Command), "x");
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.reset(cx)));
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &v, Field::Args), "", "the form shows the entry again");

    // A server added and then reset is gone from the form too.
    act(&mut rig, &v, |v, w, cx| v.clear(w, cx));
    fill(&mut rig, &v, &[(Field::Name, "ghost"), (Field::Command, "g"), (Field::Languages, "go")]);
    act(&mut rig, &v, |v, w, cx| v.add(w, cx));
    assert_eq!(v.read_with(&rig.cx, |v, _| v.selected().map(str::to_owned)).as_deref(), Some("ghost"));
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.reset(cx)));
    rig.cx.run_until_parked();
    assert_eq!(v.read_with(&rig.cx, |v, _| v.selected().map(str::to_owned)), None);
    assert_eq!(text(&rig, &v, Field::Name), "");
    assert!(!modified(&mut rig, &d), "nothing is staged by the form after Reset");

    act(&mut rig, &v, |v, w, cx| v.select("keep", w, cx));
    type_in(&mut rig, &v, Field::Command, "y");
    apply(&mut rig, &d);
    // After Apply the form starts from what was written: typing and undoing a character leaves nothing.
    type_in(&mut rig, &v, Field::Command, "yz");
    assert!(modified(&mut rig, &d));
    type_in(&mut rig, &v, Field::Command, "y");
    assert!(!modified(&mut rig, &d), "undoing the edit leaves nothing pending");
    let keep = effective(&rig, "keep");
    assert_eq!(
        (keep.command.as_str(), keep.env["A"].as_str(), keep.features),
        ("y", "1", Some(vec!["hover".to_owned()]))
    );

    act(&mut rig, &v, |v, w, cx| v.remove(w, cx));
    apply(&mut rig, &d);
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let all = host.global_settings.effective().language_servers;
    assert!(!all.contains_key("keep"));
    assert!(!all["pyright"].enabled && all["pyright"].languages.is_empty());
    assert_eq!(all["other"].env["B"], "2");
    assert_eq!(table(&user_file(&rig), "other"), table(&before, "other"));
}

#[cfg(unix)]
#[gpui_kit::test]
fn an_untrusted_project_starts_nothing_and_a_trusted_one_follows_the_checkbox(cx: &mut TestAppContext) {
    let mut rig = common::rig_opened(cx, &[("a.fk", b"let a = 1;\n"), ("b.fk", b"let b = 1;\n")], true, true, |_| {});
    let starts = rig.dir.path().join("starts");
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_ls.py");
    let code = format!(
        "import runpy, os; open('{}', 'a').write(str(os.getpid()) + chr(10)); runpy.run_path('{script}', run_name='__main__')",
        starts.display()
    );
    let d = draft(&mut rig);
    let v = view(&mut rig, &d);
    fill(
        &mut rig,
        &v,
        &[
            (Field::Name, "fake-extra"),
            (Field::Command, "python3"),
            (Field::Args, &format!("-c \"{code}\"")),
            (Field::Languages, "fake"),
        ],
    );
    act(&mut rig, &v, |v, w, cx| v.add(w, cx));
    open_file(&mut rig, "a.fk");
    apply(&mut rig, &d);
    std::thread::sleep(std::time::Duration::from_millis(500));
    rig.cx.run_until_parked();
    assert!(!starts.exists(), "an untrusted project starts no server");

    rig.trust();
    open_file(&mut rig, "b.fk");
    let pids = |starts: &std::path::Path| -> Vec<String> {
        std::fs::read_to_string(starts).unwrap_or_default().lines().map(str::to_owned).collect()
    };
    rig.until("the configured command", |_| !pids(&starts).is_empty());
    let first = pids(&starts)[0].clone();
    let alive = |pid: &str| {
        std::process::Command::new("kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    assert!(alive(&first), "the server runs");

    act(&mut rig, &v, |v, _, cx| v.set_enabled("fake-extra", false, cx));
    apply(&mut rig, &d);
    rig.until("the server to end", |_| !alive(&first));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let defined = host.languages.get(&ide_core::LanguageId::new("fake")).unwrap().language_servers;
    let used = |host: &ide_host::Host| {
        let names = ide_sdk::apply::language_servers("fake", &defined, &host.global_settings.effective());
        names.into_iter().map(|s| s.name).collect::<Vec<_>>()
    };
    assert_eq!(used(&host), ["fake-ls"], "a turned-off server is not used");
    let ended = pids(&starts).len();

    act(&mut rig, &v, |v, _, cx| v.set_enabled("fake-extra", true, cx));
    apply(&mut rig, &d);
    rig.until("the server to start again", |_| pids(&starts).len() > ended);
    assert_eq!(used(&host), ["fake-ls", "fake-extra"]);
}

#[gpui_kit::test]
fn the_registered_page_takes_typing_and_stages_each_edit(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::cmake::current;
    let mut rig = common::rig(cx);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|window, cx| ide_gpui::settings::open(backend, Some("languages.languageServers"), window, cx));
    rig.until("the page", |cx| {
        cx.update(|window, cx| {
            window.refresh();
            current::<ServersView>(cx).is_some()
        })
    });
    let view = rig.cx.update(|_, cx| current::<ServersView>(cx)).unwrap();
    let settings = rig.cx.update(|_, cx| ide_gpui::settings::dialog_view(cx)).expect("Settings is open");
    let d = settings.read_with(&rig.cx, |v, _| v.draft.clone());
    for (field, input) in [(Field::Name, "typed-ls"), (Field::Command, "typed-bin"), (Field::Languages, "python")] {
        rig.cx.update(|window, cx| view.update(cx, |v, cx| v.focus(field, window, cx)));
        rig.cx.simulate_input(input);
    }
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &view, Field::Name), "typed-ls");
    assert!(view.read_with(&rig.cx, |v, cx| v.can_add(cx)), "{:?}", view.read_with(&rig.cx, |v, cx| v.errors(cx)));
    act(&mut rig, &view, |v, w, cx| v.add(w, cx));
    apply(&mut rig, &d);
    assert!(!modified(&mut rig, &d));

    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.focus(Field::Command, window, cx)));
    rig.cx.simulate_input("2");
    rig.cx.run_until_parked();
    let staged = rig.cx.update(|_, cx| d.read(cx).get("languageServers.typed-ls.command", PageScope::Global));
    assert_eq!(staged, "typed-bin2", "typing in the field stages the edit");
}

#[cfg(unix)]
fn open_file(rig: &mut common::Rig, name: &str) {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx: &mut gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file))
    });
}

#[gpui_kit::test]
fn leaving_the_page_with_an_invalid_field_drops_only_that_edit(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    seed(&mut rig, &[("keep", json!({"command": "x", "languages": ["python"]}))]);
    let d = draft(&mut rig);
    let v = view(&mut rig, &d);
    act(&mut rig, &v, |v, w, cx| v.select("keep", w, cx));
    type_in(&mut rig, &v, Field::Command, "y");
    type_in(&mut rig, &v, Field::Init, "{\"a\": 1}");
    type_in(&mut rig, &v, Field::Init, "{\"a\": ");
    assert_blocked(&mut rig, &d);
    drop(v);
    rig.cx.update(|_, _| {});
    rig.cx.run_until_parked();
    apply(&mut rig, &d);
    let keep = effective(&rig, "keep");
    assert_eq!(keep.command, "y", "the valid edit is written");
    assert_eq!(keep.initialization_options, None, "the invalid field is as before");
}

fn try_apply(rig: &mut common::Rig, d: &Entity<Draft>) -> bool {
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    let draft = d.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the answer", |_| done.get().is_some());
    rig.cx.run_until_parked();
    done.get().unwrap()
}

#[gpui_kit::test]
fn a_removed_and_added_again_server_is_edited_whole(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    seed(&mut rig, &[("keep", json!({"command": "old", "languages": ["python"], "enabled": false}))]);
    let d = draft(&mut rig);
    let v = view(&mut rig, &d);
    act(&mut rig, &v, |v, w, cx| v.select("keep", w, cx));
    act(&mut rig, &v, |v, w, cx| v.remove(w, cx));
    fill(&mut rig, &v, &[(Field::Name, "keep"), (Field::Command, "new"), (Field::Languages, "python")]);
    act(&mut rig, &v, |v, w, cx| v.add(w, cx));
    type_in(&mut rig, &v, Field::Command, "old");
    apply(&mut rig, &d);
    assert_eq!(effective(&rig, "keep").command, "old", "the edit is not compared with the removed entry");
    assert!(effective(&rig, "keep").enabled);

    act(&mut rig, &v, |v, w, cx| v.remove(w, cx));
    fill(&mut rig, &v, &[(Field::Name, "keep"), (Field::Command, "old"), (Field::Languages, "python")]);
    act(&mut rig, &v, |v, w, cx| v.add(w, cx));
    act(&mut rig, &v, |v, _, cx| v.set_enabled("keep", false, cx));
    apply(&mut rig, &d);
    assert!(!effective(&rig, "keep").enabled);
}

#[gpui_kit::test]
fn an_edit_of_a_server_removed_elsewhere_is_dropped_with_a_message(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    seed(&mut rig, &[("keep", json!({"command": "x", "languages": ["python"]}))]);
    let d = draft(&mut rig);
    let v = view(&mut rig, &d);
    act(&mut rig, &v, |v, w, cx| v.select("keep", w, cx));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    host.global_settings.set(ide_workspace::SettingsScope::Global, "languageServers.keep", Json::Null).unwrap();
    type_in(&mut rig, &v, Field::Command, "y");
    assert!(!try_apply(&mut rig, &d));
    let error = rig.cx.update(|_, cx| d.read(cx).error().map(str::to_owned)).unwrap_or_default();
    assert!(error.contains("`keep` no longer exists"), "{error}");
    assert!(!user_file(&rig).contains("keep"), "no half entry is written");
    assert!(!modified(&mut rig, &d), "the edit is dropped");
}

#[gpui_kit::test]
fn a_hand_written_server_with_an_unknown_language_blocks_nothing_until_edited(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    seed(
        &mut rig,
        &[
            ("odd", json!({"command": "x", "languages": ["klingon"]})),
            ("other", json!({"command": "o", "languages": ["go"]})),
        ],
    );
    let d = draft(&mut rig);
    let v = view(&mut rig, &d);
    act(&mut rig, &v, |v, w, cx| v.select("odd", w, cx));
    assert!(v.read_with(&rig.cx, |v, cx| v.errors(cx)).is_empty());
    act(&mut rig, &v, |v, w, cx| v.select("other", w, cx));
    assert_eq!(v.read_with(&rig.cx, |v, _| v.selected().map(str::to_owned)).as_deref(), Some("other"));
    act(&mut rig, &v, |v, w, cx| v.select("odd", w, cx));
    type_in(&mut rig, &v, Field::Command, "y");
    apply(&mut rig, &d);
    assert_eq!(effective(&rig, "odd").languages, ["klingon"]);
    type_in(&mut rig, &v, Field::Languages, "klingon, vulcan");
    assert!(error(&rig, &v, Field::Languages).is_some());
}

#[gpui_kit::test]
fn reset_restores_a_field_that_was_invalid(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    seed(&mut rig, &[("keep", json!({"command": "x", "languages": ["python"]}))]);
    let d = draft(&mut rig);
    let v = view(&mut rig, &d);
    act(&mut rig, &v, |v, w, cx| v.select("keep", w, cx));
    type_in(&mut rig, &v, Field::Command, "");
    assert_blocked(&mut rig, &d);
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.reset(cx)));
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &v, Field::Command), "x");
    apply(&mut rig, &d);
}
