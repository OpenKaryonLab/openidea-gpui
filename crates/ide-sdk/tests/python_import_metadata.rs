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
    dist(&site, "google_x-1.dist-info", "google-x", &["google/x.py"]);
    dist(&site, "google_y-1.dist-info", "google-y", &["google/y.py"]);
    dist(&site, "single-1.dist-info", "single_file", &["onefile.py", "../../bin/tool"]);
    let names: Vec<String> =
        ["os", "json", "requests", "yaml", "google", "onefile", "missing"].map(String::from).to_vec();
    let found = import_metadata(&python, &names, &CancellationToken::new()).unwrap();
    assert_eq!(found.stdlib, ["json", "os"]);
    let dists = |name: &str| found.distributions.get(name).cloned();
    assert_eq!(dists("requests"), Some(vec!["Requests".to_owned()]));
    assert_eq!(dists("yaml"), Some(vec!["PyYAML".to_owned()]));
    assert_eq!(dists("google"), Some(vec!["google-x".to_owned(), "google-y".to_owned()]));
    assert_eq!(dists("onefile"), Some(vec!["single_file".to_owned()]));
    assert_eq!(dists("missing"), None);
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(import_metadata(&python, &names, &cancel).is_err());
}
