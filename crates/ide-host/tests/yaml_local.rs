//! YAML answered from the syntax tree, without yaml-language-server: GitLab CI jobs across
//! local includes, Copy Reference, and the status bar's per-file schema choice.

mod common;

use ide_core::{Pos, Range, RequestId};
use ide_host::Host;
use ide_host::ops;
use ide_host::ops::yaml::{SchemaChoice, choose_schema, chosen_schema};
use ide_lsp::types::GotoKind;
use std::sync::Arc;

fn host(base: &std::path::Path) -> (Arc<Host>, std::path::PathBuf) {
    let root = base.join("app");
    std::fs::create_dir_all(&root).unwrap();
    let host = Arc::new(Host::new(common::host_config(base)));
    host.trust.decide(&root, true, false).unwrap();
    (host, root)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_choice_names_only_its_own_file() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, root) = host(&dunce::canonicalize(tmp.path()).unwrap());
    host.open_project("main", &root).unwrap();
    let schema = SchemaChoice::Schema { name: "CI".into(), uri: "ci.json".into() };
    for file in ["config[1].yaml", "!settings.yaml", "a*b.yaml"] {
        choose_schema(&host, "main", &root.join(file), schema.clone()).unwrap();
        assert_eq!(chosen_schema(&host, "main", &root.join(file)).as_deref(), Some("ci.json"), "{file}");
    }
    for other in ["config1.yaml", "settings.yaml", "aXb.yaml"] {
        assert_eq!(chosen_schema(&host, "main", &root.join(other)), None, "{other}");
    }
    let settings = ops::project::settings_get(&host, "main");
    assert_eq!(settings.files.schema_overrides["!settings.yaml"], "ci.json");
    assert!(settings.json_schemas.is_empty());
}

/// A choice saved by an older version is a project mapping of exactly that file: Automatic clears it
/// and leaves the project's other patterns alone.
#[tokio::test(flavor = "multi_thread")]
async fn automatic_clears_a_choice_saved_by_an_older_version() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, root) = host(&dunce::canonicalize(tmp.path()).unwrap());
    std::fs::create_dir_all(root.join(".openidea")).unwrap();
    let legacy = r#"
[[jsonSchemas]]
name = "CI"
schema = "ci.json"
files = ["ci[[]1[]].yml"]

[[jsonSchemas]]
name = "Deploy"
schema = "deploy.json"
files = ["deploy/*.yaml", "other.yml"]
"#;
    std::fs::write(root.join(".openidea/settings.toml"), legacy).unwrap();
    host.open_project("main", &root).unwrap();
    let schemas = || ops::project::settings_get(&host, "main").json_schemas;
    assert_eq!(schemas().len(), 2);
    choose_schema(&host, "main", &root.join("ci[1].yml"), SchemaChoice::Automatic).unwrap();
    assert_eq!(schemas().len(), 1);
    assert_eq!(schemas()[0].files, ["deploy/*.yaml", "other.yml"]);
    choose_schema(&host, "main", &root.join("deploy/a.yaml"), SchemaChoice::Automatic).unwrap();
    assert_eq!(schemas()[0].files, ["deploy/*.yaml", "other.yml"]);
    choose_schema(&host, "main", &root.join("other.yml"), SchemaChoice::Automatic).unwrap();
    assert_eq!(schemas()[0].files, ["deploy/*.yaml"]);
    std::fs::write(
        root.join(".openidea/settings.toml"),
        &legacy[..legacy.find("\n[[jsonSchemas]]\nname = \"Deploy\"").unwrap()],
    )
    .unwrap();
    host.project("main").unwrap().settings.reload();
    choose_schema(&host, "main", &root.join("ci[1].yml"), SchemaChoice::Automatic).unwrap();
    assert!(schemas().is_empty());
    let saved = std::fs::read_to_string(root.join(".openidea/settings.toml")).unwrap();
    assert!(!saved.contains("jsonSchemas"), "{saved}");
}

#[tokio::test(flavor = "multi_thread")]
async fn picking_then_clearing_a_schema_preserves_global_mappings_without_copying_them() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let (host, root) = host(&base);
    host.open_project("main", &root).unwrap();
    let global = |schema: &str| {
        ops::project::settings_set(
            &host,
            "main",
            ide_workspace::SettingsScope::Global,
            "jsonSchemas".into(),
            serde_json::json!([{"name":"Deploy", "schema":schema, "files":["deploy/*.yaml"]}]).to_string(),
        )
        .unwrap();
    };
    global("/private/path.json");
    let file = root.join("ci.yml");
    choose_schema(&host, "main", &file, SchemaChoice::NoSchema).unwrap();
    let effective = || ops::project::settings_get(&host, "main");
    assert_eq!(effective().json_schemas[0].schema, "/private/path.json");
    assert_eq!(effective().files.schema_overrides["ci.yml"], ide_lsp::NO_SCHEMA_URL);
    global("/private/updated.json");
    assert_eq!(effective().json_schemas[0].schema, "/private/updated.json");
    let saved = || std::fs::read_to_string(root.join(".openidea/settings.toml")).unwrap();
    assert!(!saved().contains("jsonSchemas") && !saved().contains("/private/"));
    choose_schema(&host, "main", &file, SchemaChoice::Automatic).unwrap();
    assert!(effective().files.schema_overrides.is_empty() && !saved().contains("ci.yml"));
    assert_eq!(effective().json_schemas[0].schema, "/private/updated.json");
}

#[tokio::test(flavor = "multi_thread")]
async fn choices_made_at_once_in_two_windows_all_stay() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, root) = host(&dunce::canonicalize(tmp.path()).unwrap());
    host.open_project("a", &root).unwrap();
    host.open_project("b", &root).unwrap();
    let files: Vec<String> = (0..24).map(|i| format!("f{i}.yaml")).collect();
    let threads: Vec<_> = files
        .iter()
        .enumerate()
        .map(|(i, file)| {
            let (host, path) = (host.clone(), root.join(file));
            std::thread::spawn(move || {
                let window = if i % 2 == 0 { "a" } else { "b" };
                choose_schema(&host, window, &path, SchemaChoice::NoSchema).unwrap();
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let lost: Vec<&String> = files.iter().filter(|f| chosen_schema(&host, "a", &root.join(f)).is_none()).collect();
    assert!(lost.is_empty(), "choices lost: {lost:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn gitlab_jobs_from_local_includes_navigate_and_complete() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, root) = host(&dunce::canonicalize(tmp.path()).unwrap());
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::create_dir_all(root.join("ci")).unwrap();
    std::fs::write(root.join("ci/base.yml"), "include: [{local: /ci/more.yml}]\n.base:\n  image: rust\n").unwrap();
    std::fs::write(root.join("ci/more.yml"), "include: [{local: /ci/base.yml}]\nlint:\n  script: [x]\n").unwrap();
    let ci = "include:\n  - local: /ci/base.yml\ntest:\n  extends: .base\n  needs: []\n  script: [cargo test]\n";
    std::fs::write(root.join(".gitlab-ci.yml"), ci).unwrap();
    host.open_project("main", &root).unwrap();
    let doc = ops::doc::doc_open(&host, "main", root.join(".gitlab-ci.yml")).await.unwrap().id;
    let found = ops::lsp::lsp_goto(&host, "main", doc, Pos::new(3, 12), GotoKind::Definition).await.unwrap();
    let found: Vec<_> = found.into_iter().map(|l| (std::path::PathBuf::from(&*l.path), l.range)).collect();
    let base = Range::new(Pos::new(1, 0), Pos::new(1, 5));
    assert_eq!(found, [(root.join("ci/base.yml"), base)], "`.base` from the included file");
    let items =
        ops::lsp::lsp_completion(&host, "main", RequestId(3), doc, Pos::new(4, 10), None, ops::Channel::new(|_| {}))
            .await
            .unwrap();
    let labels: Vec<_> = items.items.into_iter().map(|i| i.label).collect();
    assert!(labels.iter().any(|l| l == "lint"), "a job of a file included in turn: {labels:?}");
    assert!(!labels.iter().any(|l| l == ".base"), "`needs` takes no hidden job: {labels:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn copy_reference_reads_the_editor_text() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, root) = host(&dunce::canonicalize(tmp.path()).unwrap());
    std::fs::write(root.join("config.yaml"), "foo: 1\n").unwrap();
    host.open_project("main", &root).unwrap();
    let doc = ops::doc::doc_open(&host, "main", root.join("config.yaml")).await.unwrap().id;
    let path = |text: &str| ops::yaml::key_path(&host, "main", doc, text, Pos::new(0, 1)).unwrap();
    assert_eq!(path("foo: 1\n").as_deref(), Some("foo"));
    assert_eq!(path("bar: 1\n").as_deref(), Some("bar"), "an edit the host has not received yet");
}
