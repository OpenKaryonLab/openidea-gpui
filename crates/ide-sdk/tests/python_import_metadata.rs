//! `import_metadata` against a venv (no pip, no network) whose site-packages holds hand-written dist-info folders.

use ide_core::CancellationToken;
use ide_sdk::python::import_metadata;
use std::path::{Path, PathBuf};
use std::process::Command;

fn python3() -> Option<PathBuf> {
    let path = ide_core::tool_path::search_path_in(&std::env::temp_dir());
    ide_core::tool_path::find_command("python3", &path, &std::env::temp_dir())
}

fn dist(site: &Path, folder: &str, name: &str, files: &[&str]) {
    let dir = site.join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("METADATA"), format!("Metadata-Version: 2.1\nName: {name}\nVersion: 1\n")).unwrap();
    std::fs::write(dir.join("RECORD"), files.iter().map(|f| format!("{f},,\n")).collect::<String>()).unwrap();
    // Python 3.12 leaves the files of RECORD that are missing out of the distribution's file list.
    for file in files {
        let path = site.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        if !path.exists() {
            std::fs::write(path, "").unwrap();
        }
    }
}

#[test]
fn names_map_to_installed_distributions() {
    let Some(base) = python3() else { return };
    let temp = tempfile::tempdir().unwrap();
    let venv = temp.path().join("venv");
    let made = Command::new(&base).args(["-I", "-m", "venv", "--without-pip"]).arg(&venv).status().unwrap();
    assert!(made.success());
    let python = [venv.join("bin/python"), venv.join("Scripts/python.exe")].into_iter().find(|p| p.exists()).unwrap();
    let site = Command::new(&python)
        .args(["-I", "-c", "import sysconfig; print(sysconfig.get_paths()['purelib'])"])
        .output()
        .unwrap();
    let site = PathBuf::from(String::from_utf8(site.stdout).unwrap().trim());
    dist(&site, "Requests-2.0.dist-info", "Requests", &["requests/__init__.py"]);
    dist(&site, "PyYAML-6.dist-info", "PyYAML", &["yaml/__init__.py", "PyYAML-6.dist-info/METADATA"]);
    dist(&site, "google_x-1.dist-info", "google-x", &["google/shared/__init__.py", "google/x.py"]);
    dist(&site, "google_y-1.dist-info", "google-y", &["google/shared/__init__.py"]);
    dist(&site, "single-1.dist-info", "single_file", &["onefile.py", "../bin/tool"]);
    dist(&site, "gcs-1.dist-info", "google-cloud-storage", &["google/cloud/storage/__init__.py"]);
    dist(&site, "pb-1.dist-info", "protobuf", &["google/protobuf/message.py", "google/protobuf/__init__.py"]);
    dist(&site, "cv-1.dist-info", "opencv-python", &["cv2/__init__.py", "cv2/cv2.abi3.so"]);
    dist(&site, "loc-1.dist-info", "localdist", &["localmod.py"]);
    std::fs::write(site.join("loc-1.dist-info/direct_url.json"), "{\"url\": \"file:///src/localdist\"}").unwrap();
    let names: Vec<String> = [
        "os.path",
        "json",
        "requests.adapters",
        "yaml",
        "onefile",
        "missing",
        "localmod",
        "cv2.imread",
        "cv2.imshow",
        "google",
        "google.shared.thing",
        "google.cloud.storage.Client",
        "google.protobuf.message",
        "google.cloud.bigquery.Client",
        "google.cloud.bigquery.Table",
    ]
    .map(String::from)
    .to_vec();
    let found = import_metadata(&python, &names, &CancellationToken::new()).unwrap();
    let mut stdlib = found.stdlib.clone();
    stdlib.sort();
    assert_eq!(stdlib, ["json", "os.path"]);
    let dists = |module: &str| found.distributions.get(module).cloned();
    let owned = |names: &[&str]| Some(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>());
    assert_eq!(dists("requests"), owned(&["Requests"]));
    assert_eq!(dists("yaml"), owned(&["PyYAML"]));
    assert_eq!(dists("localmod"), owned(&["localdist"]));
    assert_eq!(dists("onefile"), owned(&["single_file"]));
    assert_eq!(found.direct.get("localdist").map(String::as_str), Some("file:///src/localdist"));
    // The symbols of one module are one module.
    assert_eq!(dists("cv2"), owned(&["opencv-python"]));
    assert_eq!((found.module("cv2.imread"), found.module("cv2.imshow")), ("cv2", "cv2"));
    // A namespace is told apart by the module a distribution ships.
    assert_eq!(dists("google.shared"), owned(&["google-x", "google-y"]));
    assert_eq!(found.module("google.shared.thing"), "google.shared");
    assert_eq!(dists("google.cloud.storage"), owned(&["google-cloud-storage"]));
    assert_eq!(dists("google.protobuf"), owned(&["protobuf"]));
    assert_eq!(found.module("google.protobuf.message"), "google.protobuf");
    // Nothing ships it: not resolved, once per module.
    assert_eq!(found.module("google.cloud.bigquery.Client"), "google.cloud.bigquery");
    assert_eq!(found.module("google.cloud.bigquery.Table"), "google.cloud.bigquery");
    assert_eq!(dists("google.cloud.bigquery"), None);
    assert_eq!(dists("google"), None);
    assert_eq!(found.module("google"), "google");
    assert_eq!((found.module("missing"), dists("missing")), ("missing", None));
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(import_metadata(&python, &names, &cancel).is_err());
}
