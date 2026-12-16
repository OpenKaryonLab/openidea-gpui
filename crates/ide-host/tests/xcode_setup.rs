//! The Xcode project setup steps through the host with stand-in `xcode-build-server` and `xcodebuild` found on the
//! project's own `PATH`: what setup offers, what generating runs and writes, a failing generator, refused names.
//! One test in its own binary: it changes this process's environment for the login shell and `HOME`.
#![cfg(unix)]

use ide_core::error::ErrorKind;
use ide_host::ops::xcode_bsp::{XcodeBspSetup, xcode_bsp_generate, xcode_bsp_setup};
use ide_host::{Host, HostConfig};
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn setup_names_the_generator_and_generate_runs_it_in_the_project() {
    let tmp = tempfile::tempdir().unwrap();
    let tmp = dunce::canonicalize(tmp.path()).unwrap();
    // SAFETY: no other thread runs yet.
    unsafe {
        std::env::set_var("OPENIDEA_SKIP_SHELL_ENV", "1");
        std::env::set_var("HOME", &tmp);
    }
    let root = tmp.join("App");
    let bin = tmp.join("bin");
    std::fs::create_dir_all(root.join("App.xcodeproj")).unwrap();
    std::fs::create_dir_all(&bin).unwrap();
    assert!(Command::new("git").arg("-C").arg(&root).args(["init", "-q"]).status().unwrap().success());
    let (record, fail, xcodebuild_ran) = (tmp.join("record"), tmp.join("fail"), tmp.join("xcodebuild_ran"));
    let project_path = |dirs: &[&Path]| {
        let path = std::env::join_paths(dirs).unwrap();
        ide_core::project_env::set(&root, vec![(OsString::from("PATH"), Some(path))]);
    };

    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let base = tmp.join("host");
    let host = Arc::new(Host::new(HostConfig {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        local_data_dir: base.join("data"),
        languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        syntax: Arc::default(),
        sink_for: Box::new(|_| Arc::new(ide_core::NullSink)),
        owner: |w| w,
        runtime: runtime.handle().clone(),
        project_environment: false,
    }));
    runtime.block_on(ide_host::ops::project::open(&host, "main", &root)).unwrap();
    project_path(&[bin.as_path()]);
    let setup = || xcode_bsp_setup(&host, "main").unwrap();
    let generate = |tool: &str, container: &str| {
        runtime.block_on(xcode_bsp_generate(&host, "main", tool.to_owned(), container.to_owned()))
    };

    // No generator: the container is named, no tool. System directories are searched whatever the project's `PATH`.
    let installed = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"]
        .iter()
        .any(|d| ["xcode-build-server", "sourcekit-xcode-bsp"].iter().any(|t| Path::new(d).join(t).exists()));
    if !installed {
        assert_eq!(setup(), Some(XcodeBspSetup { container: "App.xcodeproj".into(), tool: None }));
    }

    script(&bin.join("xcodebuild"), &format!("touch '{}'\nexit 1\n", xcodebuild_ran.display()));
    script(
        &bin.join("xcode-build-server"),
        &format!(
            "printf '%s\\n' \"$PWD\" \"$@\" > '{}'\n[ -f '{}' ] && {{ echo 'no scheme found' >&2; exit 1; }}\n\
             echo '{{\"kind\":\"xcode\"}}' > buildServer.json\n",
            record.display(),
            fail.display()
        ),
    );
    project_path(&[bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")]);
    let offered = Some(XcodeBspSetup { container: "App.xcodeproj".into(), tool: Some("xcode-build-server".into()) });
    assert_eq!(setup(), offered);

    // A failing generator: its name and its message, and the step is still offered.
    std::fs::write(&fail, "").unwrap();
    let err = generate("xcode-build-server", "App.xcodeproj").unwrap_err();
    assert!(err.message.contains("xcode-build-server") && err.message.contains("no scheme found"), "{}", err.message);
    assert_eq!(setup(), offered);
    std::fs::remove_file(&fail).unwrap();
    std::fs::remove_file(&record).unwrap();

    // Not one of the two tools, or a container with a path: refused before anything runs.
    for (tool, container) in [("sh", "App.xcodeproj"), ("xcode-build-server", "../App.xcodeproj")] {
        assert_eq!(generate(tool, container).unwrap_err().kind, ErrorKind::InvalidInput);
    }
    assert!(!record.exists());

    generate("xcode-build-server", "App.xcodeproj").unwrap();
    let recorded = std::fs::read_to_string(&record).unwrap();
    let want = format!("{}\nconfig\n-project\n{}\n", root.display(), root.join("App.xcodeproj").display());
    assert_eq!(recorded, want);
    assert!(root.join("buildServer.json").is_file());
    assert_eq!(setup(), None);
    let exclude = std::fs::read_to_string(root.join(".git/info/exclude")).unwrap();
    assert!(exclude.lines().any(|l| l == "/buildServer.json"), "{exclude}");
    assert!(!xcodebuild_ran.exists());

    #[cfg(not(target_os = "macos"))]
    assert_eq!(
        runtime.block_on(xcode_index_build(&host, "main")).unwrap(),
        ide_run::xcode_index::XcodeIndexBuild::NotNeeded
    );

    runtime.block_on(host.shutdown());
}
