use ide_core::CancellationToken;
use ide_scaffold::{CreateRequest, create};
use std::fs;

#[test]
fn study_wizard_creates_only_selected_files_and_keeps_existing_folders() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    for (example, file) in
        [("empty", None), ("flow", Some("main.nf")), ("snake", Some("Snakefile")), ("counts", Some("analysis.R"))]
    {
        let req = CreateRequest {
            generator: "scientific-study".into(),
            name: example.into(),
            location: dir.path().into(),
            git: false,
            values: [("example".to_string(), example.to_string())].into(),
            tool_dirs: Vec::new(),
        };
        let target = create(&req, &cancel, &|_| {}).unwrap();
        assert!(target.join("README.md").is_file() && target.join("data/README.md").is_file());
        assert_eq!(target.join("data/observations.tsv").is_file(), file.is_some());
        for path in ["main.nf", "Snakefile", "analysis.R"] {
            assert_eq!(target.join(path).exists(), file == Some(path));
        }
        let book: serde_json::Value =
            serde_json::from_slice(&fs::read(target.join("analysis.ipynb")).unwrap()).unwrap();
        assert_eq!(book["cells"][1]["outputs"], serde_json::json!([]));
        assert!(book["cells"][1]["execution_count"].is_null());
        fs::write(target.join("README.md"), "keep").unwrap();
        assert!(create(&req, &cancel, &|_| {}).is_err());
        assert_eq!(fs::read_to_string(target.join("README.md")).unwrap(), "keep");
        let empty = dir.path().join(format!("{example}-taken"));
        fs::create_dir(&empty).unwrap();
        let other = CreateRequest { name: format!("{example}-taken"), ..req };
        assert!(create(&other, &cancel, &|_| {}).is_err());
        assert_eq!(fs::read_dir(empty).unwrap().count(), 0);
    }
}
