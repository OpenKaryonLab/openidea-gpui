//! Go Change Signature through the commands the app calls. `#[ignore]`d: it needs `gopls` 0.17 or later on `PATH`.

mod common;

use ide_core::{Pos, RequestId};
use ide_host::{Host, ops};

const STORE: &str = "package app\n\nfunc load(path, mode string, _ int) (string, error) { return path + mode, nil }\n";
const USE: &str = "package app\n\nfunc use() { _, _ = load(\"a\", \"b\", 3) }\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs gopls on PATH"]
async fn parameters_are_reordered_and_removed_from_a_call_in_another_file() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("app");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("go.mod"), "module app\n\ngo 1.21\n").unwrap();
    std::fs::write(root.join("store.go"), STORE).unwrap();
    std::fs::write(root.join("use.go"), USE).unwrap();
    let host = Host::new(common::host_config(&tmp.path().join(".app")));
    host.set_project_trust(&root, true, false).await.unwrap();
    let project = host.open_project("main", &root).unwrap();
    let doc = ops::doc::doc_open(&host, "main", root.join("use.go")).await.unwrap().id;
    let call = Pos::new(2, 21);

    let info = {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            match ops::lsp::lsp_signature_info(&host, "main", RequestId(1), doc, call).await {
                Ok(info) => break info,
                Err(e) if std::time::Instant::now() > deadline => panic!("{e:?}"),
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
            }
        }
    };
    let names: Vec<_> = info.parameters.iter().map(|p| (p.name.as_str(), p.type_name.as_str())).collect();
    assert_eq!(names, [("path", "string"), ("mode", "string"), ("_0", "int")]);
    assert_eq!((info.method_name.as_str(), info.return_type.as_str()), ("load", "(string, error)"));

    let change = async |order: &[usize]| {
        let mut wanted = info.clone();
        wanted.parameters = order.iter().map(|i| info.parameters[*i].clone()).collect();
        ops::lsp::lsp_change_signature(&host, "main", RequestId(2), doc, call, wanted, false, None).await
    };
    assert!(change(&[0, 1, 2]).await.unwrap().edit.is_none(), "nothing changed");
    let mut renamed = info.clone();
    renamed.method_name = "read".into();
    let refused =
        ops::lsp::lsp_change_signature(&host, "main", RequestId(3), doc, call, renamed, false, None).await.unwrap_err();
    assert_eq!(refused.message, "Go supports reordering and removing parameters only");

    let edit = change(&[1, 0]).await.unwrap().edit.unwrap();
    ops::lsp::apply_workspace_edit(&host, "main", edit).await.unwrap();
    let text = project.documents.snapshot(doc).unwrap().text;
    assert_eq!(text, USE.replace("\"a\", \"b\", 3", "\"b\", \"a\""));
    let store = project.documents.open(&root.join("store.go")).unwrap().id;
    let text = project.documents.snapshot(store).unwrap().text;
    // Some versions of gopls join parameters of one type.
    let written = ["func load(mode string, path string) (", "func load(mode, path string) ("];
    assert!(written.iter().any(|w| text.contains(w)), "{text}");
}
