//! Settings Sync between two machines through a local bare repository.

mod common;

use ide_host::Host;
use ide_host::ops::settings_sync::{
    SettingsSyncMode, SettingsSyncResult, destination, has_local_changes, sync_now, sync_settings_only,
};
use ide_ssh::secrets::testing::use_memory_store;
use std::collections::BTreeMap;
use std::path::Path;

type Storage = BTreeMap<String, BTreeMap<String, String>>;

fn machine(dir: &Path, remote: &Path, settings: &str) -> Host {
    std::fs::create_dir_all(dir.join("config")).unwrap();
    let repository = format!("[settingsSync]\nrepository = {:?}\n", remote.to_str().unwrap());
    std::fs::write(dir.join("config/settings.toml"), format!("{repository}{settings}")).unwrap();
    Host::new(common::host_config(dir))
}

fn storage(entries: &[(&str, &str, &str)]) -> Storage {
    let mut out = Storage::new();
    for (category, key, value) in entries {
        out.entry((*category).into()).or_default().insert((*key).into(), (*value).into());
    }
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_machines_sync_through_a_bare_repository() {
    use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("settings.git");
    assert!(std::process::Command::new("git").args(["init", "--bare", "-q"]).arg(&remote).status().unwrap().success());

    let a = machine(
        &tmp.path().join("a"),
        &remote,
        "[general]\nconfirmExit = false\nlastRunVersion = \"a\"\n[editor]\nfontSize = 15\n\
         [languages.python]\ninterpreter = \"/a/bin/python\"\n[proxy]\npassword = \"p\"\n[terminal.env]\nAWS_ACCESS_KEY_ID = \"AKIA-SECRET\"\n",
    );
    let b = machine(
        &tmp.path().join("b"),
        &remote,
        "[general]\nlastRunVersion = \"b\"\n[editor]\ntabSize = 2\n[languages.python]\ninterpreter = \"/b/bin/python\"\n",
    );
    let macros = storage(&[("macros", "openidea.macros.v1", "[\"a\"]")]);
    let a_storage = storage(&[("macros", "openidea.macros.v1", "[\"a\"]"), ("plugins", "acme.minimap", "Minimap")]);

    // A pushes first; B finds settings it never synced with and is asked.
    assert_eq!(sync_now(&a, &a_storage, None, false).unwrap(), SettingsSyncResult::default());
    assert!(sync_now(&b, &Storage::new(), None, false).unwrap().needs_choice);
    let merged = sync_now(&b, &Storage::new(), Some(SettingsSyncMode::Merge), false).unwrap();
    assert!(merged.settings_changed);
    assert_eq!(merged.storage, macros);
    let minimap = BTreeMap::from([("acme.minimap".to_owned(), "Minimap".to_owned())]);
    assert_eq!(merged.plugins_elsewhere, minimap, "offered, not installed");
    let settings = b.global_settings.effective();
    assert_eq!((settings.editor.font_size, settings.editor.tab_size), (15.0, 2));
    assert_eq!(settings.languages.python.interpreter, "/b/bin/python", "machine paths stay");
    assert_eq!((settings.general.confirm_exit, settings.general.last_run_version.as_str()), (false, "b"));

    // A picks up B's change; nothing secret or machine-specific reached the repository.
    assert!(sync_now(&a, &macros, None, false).unwrap().settings_changed);
    assert_eq!(a.global_settings.effective().editor.tab_size, 2);
    assert_eq!(a.global_settings.effective().languages.python.interpreter, "/a/bin/python");
    let log = std::process::Command::new("git").current_dir(&remote).args(["log", "-p", "main"]).output().unwrap();
    let log = String::from_utf8(log.stdout).unwrap();
    assert!(
        log.contains("\"fontSize\": 15")
            && !log.contains("python")
            && !log.contains("password")
            && !log.contains("lastRunVersion")
            && !log.contains("AKIA-SECRET"),
        "{log}"
    );

    // Nothing changed since: the check after a settings change stays off the network.
    assert!(!has_local_changes(&a, &macros).unwrap());
    assert!(has_local_changes(&a, &a_storage).unwrap(), "a newly installed plugin counts");
    a.global_settings
        .set(ide_workspace::settings::SettingsScope::Global, "languages.python.interpreter", "/a/py2".into())
        .unwrap();
    assert!(!has_local_changes(&a, &macros).unwrap(), "machine paths do not count");

    // Both change the font size: each machine's own value wins where it syncs, and is reported.
    a.global_settings.set(ide_workspace::settings::SettingsScope::Global, "editor.fontSize", 16.into()).unwrap();
    assert!(has_local_changes(&a, &macros).unwrap());
    b.global_settings.set(ide_workspace::settings::SettingsScope::Global, "editor.fontSize", 17.into()).unwrap();
    sync_now(&a, &macros, None, false).unwrap();
    let late = sync_now(&b, &macros, None, false).unwrap();
    assert_eq!(late.overwritten, ["editor.fontSize"]);
    sync_now(&a, &macros, None, false).unwrap();
    assert_eq!(a.global_settings.effective().editor.font_size, 17.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_folder_of_the_repository_holds_the_settings() {
    use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("settings.git");
    assert!(std::process::Command::new("git").args(["init", "--bare", "-q"]).arg(&remote).status().unwrap().success());
    // "<path> <blob>" per file, so a file kept in place keeps its line.
    let tree = || {
        let out =
            std::process::Command::new("git").current_dir(&remote).args(["ls-tree", "-r", "main"]).output().unwrap();
        assert!(out.status.success());
        let listing = String::from_utf8(out.stdout).unwrap();
        listing
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(meta, path)| format!("{path} {}\n", meta.rsplit(' ').next().unwrap()))
            .collect::<String>()
    };
    let in_folder = |folder: &str, settings: &str| format!("repositoryFolder = {folder:?}\n{settings}");
    let macros = storage(&[("macros", "openidea.macros.v1", "[\"a\"]")]);

    // A machine left at the root (settings from before the folder existed) syncs as before.
    let root = machine(&tmp.path().join("root"), &remote, "[editor]\nfontSize = 13\n");
    sync_now(&root, &Storage::new(), None, false).unwrap();
    let root_tree = tree();
    assert!(root_tree.lines().all(|f| !f.contains('/')) && root_tree.contains("editor.json"), "{root_tree}");

    // A writes into its folder only; the root's files stay as they are.
    let a = machine(&tmp.path().join("a"), &remote, &in_folder("ide/openidea", "[editor]\nfontSize = 15\n"));
    sync_now(&a, &macros, None, false).unwrap();
    let after = tree();
    let (inside, outside): (Vec<_>, Vec<_>) = after.lines().partition(|f| f.starts_with("ide/openidea/"));
    assert_eq!(outside.join("\n") + "\n", root_tree);
    assert!(
        inside.iter().any(|f| f.starts_with("ide/openidea/editor.json "))
            && inside.iter().any(|f| f.starts_with("ide/openidea/macros.json ")),
        "{after}"
    );

    // A fresh machine with the same folder gets A's settings, not the root's.
    let b = machine(&tmp.path().join("b"), &remote, &in_folder("ide/openidea/", ""));
    let asked = sync_now(&b, &Storage::new(), None, false).unwrap();
    assert!(asked.needs_choice);
    let pulled = sync_now(&b, &Storage::new(), Some(SettingsSyncMode::ReplaceLocal), false).unwrap();
    assert_eq!(pulled.storage, macros);
    assert_eq!(b.global_settings.effective().editor.font_size, 15.0);
    sync_now(&root, &Storage::new(), None, false).unwrap();
    assert_eq!(root.global_settings.effective().editor.font_size, 13.0, "the root keeps its own settings");

    // Moving to a folder that holds settings asks first, as a new repository does.
    root.global_settings
        .set(ide_workspace::settings::SettingsScope::Global, "settingsSync.repositoryFolder", "ide/openidea".into())
        .unwrap();
    let before_choice = tree();
    let asked = sync_now(&root, &Storage::new(), None, false).unwrap();
    assert!(asked.needs_choice);
    assert_eq!(tree(), before_choice);
    assert_eq!(root.global_settings.effective().editor.font_size, 13.0);

    // The folder changes again before the answer: the answer was about the other folder.
    let asked = destination(&root.global_settings.effective().settings_sync);
    root.global_settings
        .set(ide_workspace::settings::SettingsScope::Global, "settingsSync.repositoryFolder", "".into())
        .unwrap();
    let error = sync_settings_only(&root, &asked, Some(SettingsSyncMode::ReplaceRemote), false).unwrap_err();
    assert!(error.message.contains("the settings repository changed"), "{}", error.message);
    assert_eq!(tree(), before_choice);

    // Moving A to an empty folder uploads its settings there; the old folder is left alone.
    let old = tree();
    a.global_settings
        .set(ide_workspace::settings::SettingsScope::Global, "settingsSync.repositoryFolder", "moved".into())
        .unwrap();
    assert!(has_local_changes(&a, &macros).unwrap(), "no merge base for the new folder");
    assert_eq!(sync_now(&a, &macros, None, false).unwrap(), SettingsSyncResult::default());
    let moved = tree();
    assert!(old.lines().all(|f| moved.contains(f)) && moved.contains("moved/editor.json"), "{moved}");

    // An invalid folder stops the sync, naming the folder, before anything is written.
    a.global_settings
        .set(ide_workspace::settings::SettingsScope::Global, "settingsSync.repositoryFolder", "../up".into())
        .unwrap();
    let error = sync_now(&a, &macros, None, false).unwrap_err();
    assert!(error.message.contains("../up") && error.message.contains("relative path"), "{}", error.message);
    assert_eq!(tree(), moved);
}

/// Commits `contents` over `name` in the repository (`None` deletes it), as another tool would.
fn edit_remote(remote: &Path, work: &Path, name: &str, contents: Option<&str>) {
    let git = |dir: &Path, args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command.current_dir(dir).args(["-c", "user.name=t", "-c", "user.email=t@example.test"]).args(args);
        assert!(command.status().unwrap().success(), "{args:?}");
    };
    let _ = std::fs::remove_dir_all(work);
    git(remote.parent().unwrap(), &["clone", "-q", remote.to_str().unwrap(), work.to_str().unwrap()]);
    match contents {
        Some(text) => std::fs::write(work.join(name), text).unwrap(),
        None => std::fs::remove_file(work.join(name)).unwrap(),
    }
    git(work, &["commit", "-qam", "edit"]);
    git(work, &["push", "-q", "origin", "HEAD:main"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_broken_or_missing_file_never_clears_this_computers_settings() {
    use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("settings.git");
    assert!(
        std::process::Command::new("git")
            .args(["init", "--bare", "-q", "-b", "main"])
            .arg(&remote)
            .status()
            .unwrap()
            .success()
    );
    let a = machine(&tmp.path().join("a"), &remote, "[editor]\nfontSize = 15\n");
    let macros = storage(&[("macros", "openidea.macros.v1", "[\"a\"]")]);
    sync_now(&a, &macros, None, false).unwrap();
    let show = |name: &str| {
        let spec = format!("main:{name}");
        let out = std::process::Command::new("git").current_dir(&remote).args(["show", &spec]).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    };

    // Conflict markers or another shape: the sync stops, naming the file, and changes nothing.
    for (name, broken) in [("editor.json", "<<<<<<< theirs\n{}\n"), ("macros.json", "[]\n")] {
        let good = show(name);
        edit_remote(&remote, &tmp.path().join("work"), name, Some(broken));
        let error = sync_now(&a, &macros, None, false).unwrap_err();
        assert!(error.message.contains(name), "{}", error.message);
        assert_eq!(a.global_settings.effective().editor.font_size, 15.0, "{name}");
        assert_eq!(show(name), broken, "{name} is left for the user to repair");
        edit_remote(&remote, &tmp.path().join("work"), name, Some(&good));
        let repaired = sync_now(&a, &macros, None, false).unwrap();
        assert!(!repaired.settings_changed && repaired.storage.is_empty(), "{repaired:?}");
    }

    // An unreadable plugin list is left alone; the rest still syncs.
    let good = show("plugins.json");
    edit_remote(&remote, &tmp.path().join("work"), "plugins.json", Some("<<<<<<< theirs\n"));
    let with_plugin = storage(&[("macros", "openidea.macros.v1", "[\"a\"]"), ("plugins", "acme.minimap", "Minimap")]);
    assert!(sync_now(&a, &with_plugin, None, false).unwrap().plugins_elsewhere.is_empty());
    assert_eq!(show("plugins.json"), "<<<<<<< theirs\n");
    edit_remote(&remote, &tmp.path().join("work"), "plugins.json", Some(&good));

    // A deleted file is written again from this computer's settings.
    edit_remote(&remote, &tmp.path().join("work"), "editor.json", None);
    let result = sync_now(&a, &macros, None, false).unwrap();
    assert!(!result.settings_changed, "{result:?}");
    assert_eq!(a.global_settings.effective().editor.font_size, 15.0);
    assert!(show("editor.json").contains("\"fontSize\": 15"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_only_sync_keeps_repository_storage_and_plugins() {
    use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("settings.git");
    assert!(std::process::Command::new("git").args(["init", "--bare", "-q"]).arg(&remote).status().unwrap().success());
    let a = machine(&tmp.path().join("a"), &remote, "[editor]\nfontSize = 15\n");
    let b = machine(&tmp.path().join("b"), &remote, "[editor]\ntabSize = 2\n");
    let a_storage = storage(&[("macros", "openidea.macros.v1", "[\"a\"]"), ("plugins", "acme.minimap", "Minimap")]);
    sync_now(&a, &a_storage, None, false).unwrap();

    sync_settings_only(&b, &remote.to_string_lossy(), Some(SettingsSyncMode::ReplaceLocal), false).unwrap();
    sync_settings_only(&b, &remote.to_string_lossy(), None, false).unwrap();
    sync_settings_only(&b, &remote.to_string_lossy(), Some(SettingsSyncMode::ReplaceRemote), false).unwrap();

    assert!(sync_settings_only(&b, "https://elsewhere.example/other.git", None, false).is_err());
    let macros = storage(&[("macros", "openidea.macros.v1", "[\"a\"]")]);
    assert_eq!(sync_now(&a, &macros, None, false).unwrap().storage, Storage::new());
    let log =
        std::process::Command::new("git").current_dir(&remote).args(["show", "main:macros.json"]).output().unwrap();
    assert!(String::from_utf8(log.stdout).unwrap().contains("openidea.macros.v1"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn webdav_selective_two_profiles_auth_conflict_and_git_switch() {
    use ide_host::ops::settings_sync::webdav;
    use ide_workspace::settings::SettingsScope::Global;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    #[derive(Default)]
    struct Resource {
        body: String,
        rev: u32,
        race: bool,
        denied: bool,
    }
    use_memory_store();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let remote = Arc::new(Mutex::new(Resource::default()));
    let resource = remote.clone();
    let worker = std::thread::spawn(move || {
        for socket in server.incoming() {
            let mut stream = socket.unwrap();
            let mut read = BufReader::new(&mut stream);
            let mut header = String::new();
            loop {
                let mut line = String::new();
                if read.read_line(&mut line).unwrap() == 0 {
                    return;
                }
                if line == "\r\n" {
                    break;
                }
                header.push_str(&line.to_ascii_lowercase());
            }
            let mut store = resource.lock().unwrap();
            let mut data = String::new();
            let status = if store.denied || !header.contains("authorization: basic ") {
                "401 Unauthorized"
            } else if header.starts_with("put ") {
                let len = header.lines().find_map(|l| l.strip_prefix("content-length: ")).unwrap().parse().unwrap();
                let mut bytes = vec![0; len];
                read.read_exact(&mut bytes).unwrap();
                if store.rev == 0 {
                    assert!(header.contains("if-none-match: *"));
                } else {
                    assert!(header.contains(&format!("if-match: \"{}\"", store.rev)));
                }
                if store.race {
                    "412 Precondition Failed"
                } else {
                    store.rev += 1;
                    store.body = String::from_utf8(bytes).unwrap();
                    "201 Created"
                }
            } else if store.rev == 0 {
                "404 Not Found"
            } else {
                data = store.body.clone();
                "200 OK"
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nETag: \"{}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",
                store.rev,
                data.len()
            )
            .unwrap();
        }
    });
    let temp = tempfile::tempdir().unwrap();
    let create = |profile: &str, size: u32, confirm: bool| {
        let config = format!(
            "useWebdav = true\nwebdavUrl = \"http://{addr}/settings.json\"\nwebdavLogin = \"test\"\nother = false\n[general]\nconfirmExit = {confirm}\n[editor]\nfontSize = {size}\n"
        );
        let host = machine(&temp.path().join(profile), Path::new("git@example.com:ide.git"), &config);
        let destination = destination(&host.global_settings.effective().settings_sync);
        webdav::check(&host, &destination, "unique-test-password").unwrap();
        host
    };
    let a = create("a", 14, false);
    let b = create("b", 18, true);
    let endpoint = destination(&a.global_settings.effective().settings_sync);
    let refused = ide_host::ops::project::set_settings(
        &a,
        "test",
        Global,
        "settingsSync.webdavUrl",
        r#""https://test:embedded-password@example.org/""#,
    );
    assert!(refused.is_err());
    let config = std::fs::read_to_string(a.config_dir.join("settings.toml")).unwrap();
    assert!(!config.contains("embedded-password") && !config.contains("unique-test-password"));
    let sync = |h: &Host, mode| ide_host::ops::settings_sync::sync_native(h, &endpoint, mode, false);
    let templates = r#"{"templates":{"custom":{"body":"hello"}}}"#;
    std::fs::write(a.config_dir.join("live-templates.json"), templates).unwrap();
    sync(&a, None).unwrap();
    assert!(sync(&b, None).unwrap().needs_choice);
    sync(&b, Some(SettingsSyncMode::ReplaceLocal)).unwrap();
    assert_eq!(std::fs::read_to_string(b.config_dir.join("live-templates.json")).unwrap(), templates);
    assert_eq!(b.global_settings.effective().editor.font_size, 14.);
    assert!(b.global_settings.effective().general.confirm_exit);
    let c = create("c", 22, true);
    c.global_settings.set(Global, "settingsSync.editor", false.into()).unwrap();
    sync(&c, Some(SettingsSyncMode::ReplaceLocal)).unwrap();
    assert_eq!(c.global_settings.effective().editor.font_size, 22.);
    let unchanged = remote.lock().unwrap().body.clone();
    c.global_settings.set(Global, "settingsSync.editor", true.into()).unwrap();
    assert!(sync(&c, None).unwrap().needs_choice);
    assert_eq!(remote.lock().unwrap().body, unchanged);
    a.global_settings.set(Global, "editor.fontSize", 15.into()).unwrap();
    b.global_settings.set(Global, "editor.fontSize", 16.into()).unwrap();
    sync(&a, None).unwrap();
    let before = remote.lock().unwrap().body.clone();
    let conflict = sync(&b, None).unwrap();
    assert!(conflict.needs_choice);
    assert_eq!(conflict.overwritten, ["editor.fontSize"]);
    assert_eq!(before, remote.lock().unwrap().body);

    // The first GET raised a conflict. A second edit happens before the user confirms the
    // overwrite. Getting a fresh ETag at confirmation time must not authorize that overwrite.
    use ide_host::ops::settings_sync::sync_native_reviewed;
    let (choice, review) = sync_native_reviewed(&b, &endpoint, None, None).unwrap();
    assert!(choice.needs_choice && review.is_some());
    a.global_settings.set(Global, "editor.fontSize", 17.into()).unwrap();
    sync(&a, None).unwrap();
    let newer = remote.lock().unwrap().body.clone();
    assert_ne!(newer, before);
    let err =
        sync_native_reviewed(&b, &endpoint, Some(SettingsSyncMode::ReplaceRemote), review.as_deref()).unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::OutOfSync);
    assert_eq!(remote.lock().unwrap().body, newer);
    assert_eq!(b.global_settings.effective().editor.font_size, 16.);
    remote.lock().unwrap().race = true;
    assert_eq!(
        sync(&b, Some(SettingsSyncMode::ReplaceRemote)).unwrap_err().kind,
        ide_core::error::ErrorKind::OutOfSync
    );
    remote.lock().unwrap().denied = true;
    let err = sync(&b, Some(SettingsSyncMode::ReplaceLocal)).unwrap_err();
    assert_eq!(b.global_settings.effective().editor.font_size, 16.);
    assert!(
        !format!("{err:?} {before} {:?}", b.global_settings.global_layer().unwrap()).contains("unique-test-password")
    );
    assert!(!before.contains("webdavLogin") && !before.contains("confirmExit"));
    b.global_settings.set(Global, "settingsSync.useWebdav", false.into()).unwrap();
    assert_eq!(destination(&b.global_settings.effective().settings_sync), "git@example.com:ide.git");
    drop(TcpStream::connect(addr).unwrap());
    worker.join().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_git_sync_never_applies_a_stale_conflict_choice() {
    use ide_host::ops::settings_sync::{sync_native, sync_native_reviewed};
    use ide_workspace::settings::SettingsScope::Global;
    use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("settings.git");
    assert!(std::process::Command::new("git").args(["init", "--bare", "-q"]).arg(&remote).status().unwrap().success());
    let a = machine(&tmp.path().join("a"), &remote, "[editor]\nfontSize = 15\n");
    let b = machine(&tmp.path().join("b"), &remote, "[editor]\nfontSize = 17\n");
    let target = remote.to_str().unwrap();
    sync_native(&a, target, None, false).unwrap();
    let (first, key) = sync_native_reviewed(&b, target, None, None).unwrap();
    assert!(first.needs_choice && key.is_some());
    sync_native_reviewed(&b, target, Some(SettingsSyncMode::ReplaceLocal), key.as_deref()).unwrap();
    assert_eq!(b.global_settings.effective().editor.font_size, 15.);
    a.global_settings.set(Global, "editor.fontSize", 16.into()).unwrap();
    b.global_settings.set(Global, "editor.fontSize", 18.into()).unwrap();
    sync_native(&a, target, None, false).unwrap();
    let auto = sync_native(&b, target, None, false).unwrap();
    assert!(auto.needs_choice);
    assert_eq!(auto.overwritten, ["editor.fontSize"]);
    let (conflict, key) = sync_native_reviewed(&b, target, None, None).unwrap();
    assert!(conflict.needs_choice && key.is_some());
    b.global_settings.set(Global, "editor.fontSize", 20.into()).unwrap();
    let err = sync_native_reviewed(&b, target, Some(SettingsSyncMode::ReplaceLocal), key.as_deref()).unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::OutOfSync);
    assert_eq!(b.global_settings.effective().editor.font_size, 20.);
    let (_, fresh) = sync_native_reviewed(&b, target, None, None).unwrap();
    sync_native_reviewed(&b, target, Some(SettingsSyncMode::Merge), fresh.as_deref()).unwrap();
    sync_native(&a, target, None, false).unwrap();
    assert_eq!(a.global_settings.effective().editor.font_size, 20.);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_git_local_change_during_push_does_not_advance_the_merge_base() {
    use ide_host::ops::settings_sync::sync_native;
    use ide_vcs::settings_repo::SettingsRepo;
    use std::os::unix::fs::PermissionsExt;
    use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("settings.git");
    assert!(std::process::Command::new("git").args(["init", "--bare", "-q"]).arg(&remote).status().unwrap().success());
    let h = machine(&tmp.path().join("profile"), &remote, "[editor]\nfontSize = 15\n");
    let target = remote.to_str().unwrap();
    let repo = SettingsRepo::open(&h.data_dir.join("settings-sync"), target, "", false).unwrap();
    // Simulate the Settings dialog changing a local value while the bare fixture accepts a push.
    let hook = remote.join("hooks/pre-receive");
    std::fs::write(
        &hook,
        "#!/bin/sh\nprintf '\\n[general]\\nconfirmExit = false\\n' >> ../profile/config/settings.toml\n",
    )
    .unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o700)).unwrap();
    let err = sync_native(&h, target, None, false).unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::OutOfSync);
    assert!(repo.fetch().unwrap().commit.is_some());
    assert_eq!(repo.synced(), None);
    assert_eq!(h.global_settings.global_layer().unwrap()["general"]["confirmExit"], false);
}

/// The commit a profile last synced with also holds categories it never applied: an earlier build
/// synced the global settings only, or the category was off. Those files are no merge base, so
/// this computer's empty templates never replace the ones other computers have.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_git_sync_asks_before_merging_a_category_never_applied_here() {
    use ide_host::ops::settings_sync::sync_native;
    use ide_workspace::settings::SettingsScope::Global;
    use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("settings.git");
    assert!(
        std::process::Command::new("git")
            .args(["init", "--bare", "-q", "-b", "main"])
            .arg(&remote)
            .status()
            .unwrap()
            .success()
    );
    let a = machine(&tmp.path().join("a"), &remote, "[editor]\nfontSize = 15\n");
    let b = machine(&tmp.path().join("b"), &remote, "[editor]\nfontSize = 15\n");
    let target = remote.to_str().unwrap();
    let show = || {
        let out = std::process::Command::new("git")
            .current_dir(&remote)
            .args(["show", "main:templates.json"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let templates = r#"{"templates":{"custom":{"body":"hello"}}}"#;
    std::fs::write(a.config_dir.join("live-templates.json"), templates).unwrap();
    sync_native(&a, target, None, false).unwrap();
    let published = show();
    assert!(published.contains("hello"), "{published}");

    // An earlier build synced the global settings only and left no record of what it applied.
    sync_settings_only(&b, target, Some(SettingsSyncMode::ReplaceLocal), false).unwrap();
    let _ = std::fs::remove_file(b.data_dir.join("settings-sync/openidea-applied.json"));
    assert!(sync_native(&b, target, None, false).unwrap().needs_choice);
    assert_eq!(show(), published);
    sync_native(&b, target, Some(SettingsSyncMode::Merge), false).unwrap();
    assert_eq!(std::fs::read_to_string(b.config_dir.join("live-templates.json")).unwrap(), templates);
    assert!(!sync_native(&b, target, None, false).unwrap().needs_choice);

    // Templates were off here while another computer changed them.
    b.global_settings.set(Global, "settingsSync.templates", false.into()).unwrap();
    let edited = r#"{"templates":{"custom":{"body":"edited"}}}"#;
    std::fs::write(a.config_dir.join("live-templates.json"), edited).unwrap();
    sync_native(&a, target, None, false).unwrap();
    let published = show();
    assert!(published.contains("edited"), "{published}");
    sync_native(&b, target, None, false).unwrap();
    b.global_settings.set(Global, "settingsSync.templates", true.into()).unwrap();
    assert!(sync_native(&b, target, None, false).unwrap().needs_choice);
    assert_eq!(show(), published);
    sync_native(&a, target, None, false).unwrap();
    assert_eq!(std::fs::read_to_string(a.config_dir.join("live-templates.json")).unwrap(), edited);
}

/// An earlier build marked commits synced while a category was off and kept no record of what it
/// applied. Switching the category on after the upgrade asks, so this computer's empty keymaps
/// never replace the ones other computers have.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_git_sync_asks_after_an_upgrade_before_merging_a_category_that_was_off() {
    use ide_host::ops::settings_sync::sync_native;
    use ide_workspace::settings::SettingsScope::Global;
    use_memory_store();
    let tmp = tempfile::tempdir().unwrap();
    let remote = tmp.path().join("settings.git");
    assert!(
        std::process::Command::new("git")
            .args(["init", "--bare", "-q", "-b", "main"])
            .arg(&remote)
            .status()
            .unwrap()
            .success()
    );
    let a = machine(&tmp.path().join("a"), &remote, "[keymapOverrides]\n\"editor.action.x\" = [\"Meta+K\"]\n");
    let b = machine(&tmp.path().join("b"), &remote, "templates = false\nkeymaps = false\n");
    let target = remote.to_str().unwrap();
    let show = || {
        let out = std::process::Command::new("git")
            .current_dir(&remote)
            .args(["show", "main:keymaps.json"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    sync_native(&a, target, None, false).unwrap();
    let published = show();
    assert!(published.contains("Meta+K"), "{published}");

    sync_native(&b, target, Some(SettingsSyncMode::Merge), false).unwrap();
    std::fs::remove_file(b.data_dir.join("settings-sync/openidea-applied.json")).unwrap();
    b.global_settings.set(Global, "settingsSync.keymaps", true.into()).unwrap();
    assert!(sync_native(&b, target, None, false).unwrap().needs_choice);
    assert_eq!(show(), published);
    sync_native(&b, target, Some(SettingsSyncMode::Merge), false).unwrap();
    assert_eq!(b.global_settings.effective().keymap_overrides["editor.action.x"], ["Meta+K"]);
    assert_eq!(show(), published);
    assert!(!sync_native(&b, target, None, false).unwrap().needs_choice, "asked once");
}
