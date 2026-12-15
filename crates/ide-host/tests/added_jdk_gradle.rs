//! Settings › SDKs › JDKs added from disk: the next Gradle sync of a project that asks for that Java
//! version runs on the added JDK. The fake JDK is a `#!` script: Unix only.
#![cfg(unix)]

mod common;

use ide_host::{Host, HostConfig, ops};
use ide_workspace::SettingsScope;
use std::path::Path;

fn fake_jdk(home: &Path, major: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::write(home.join("release"), format!("JAVA_VERSION=\"{major}.0.1\"\n")).unwrap();
    let java = home.join("bin/java");
    std::fs::write(&java, format!("#!/bin/sh\necho 'openjdk version \"{major}.0.1\"' >&2\n")).unwrap();
    std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_jdk_added_in_settings_is_the_one_the_next_gradle_sync_runs_on() {
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let root = base.join("app");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("settings.gradle.kts"), "rootProject.name = \"app\"").unwrap();
    std::fs::write(root.join("build.gradle.kts"), "kotlin { jvmToolchain(22) }").unwrap();
    let jdk = base.join("added/jdk-22");
    fake_jdk(&jdk, 22);

    let host =
        std::sync::Arc::new(Host::new(HostConfig { local_data_dir: base.join("local"), ..common::host_config(&base) }));
    host.open_project("main", &root).unwrap();
    host.set_project_trust(&root, true, false).await.unwrap();
    let java_home = |model: &ide_build::BuildModel| model.gradle[0].env.get("JAVA_HOME").cloned();
    let jdk = jdk.to_string_lossy().into_owned();

    let before = ops::build::build_model(&host, "main").await.unwrap();
    assert_ne!(java_home(&before).as_deref(), Some(jdk.as_str()));

    let value = serde_json::to_string(&[&jdk]).unwrap();
    ops::project::settings_set(&host, "main", SettingsScope::Global, "languages.java.addedJdks".into(), value).unwrap();
    let after = ops::build::build_model(&host, "main").await.unwrap();
    assert_eq!(java_home(&after).as_deref(), Some(jdk.as_str()));
    host.shutdown().await;
}
