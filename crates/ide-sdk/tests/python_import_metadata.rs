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

fn venv_site() -> Option<(tempfile::TempDir, PathBuf, PathBuf)> {
    let base = python3()?;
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
    Some((temp, python, site))
}

#[test]
fn names_map_to_installed_distributions() {
    let Some((_temp, python, site)) = venv_site() else { return };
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
        "winreg",
        "msvcrt",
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
    assert_eq!(stdlib, ["json", "msvcrt", "os.path", "winreg"]);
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

fn write(site: &Path, file: &str, text: &str) {
    std::fs::write(site.join(file), text).unwrap();
}

#[test]
fn a_module_is_what_a_distribution_ships_even_without_its_file() {
    let Some((_temp, python, site)) = venv_site() else { return };
    // An editable install and pywin32 name the module in top_level.txt only.
    dist(&site, "foo-1.dist-info", "foo", &["__editable__.foo-1.pth"]);
    write(&site, "foo-1.dist-info/top_level.txt", "foo\n");
    write(&site, "foo-1.dist-info/direct_url.json", "{\"url\": \"file:///src/foo\"}");
    dist(&site, "pywin32-1.dist-info", "pywin32", &["win32/win32api.pyd"]);
    write(&site, "pywin32-1.dist-info/top_level.txt", "win32api\n");
    // A name whose files are data, not a module.
    dist(&site, "data-1.dist-info", "datadist", &["data/readme.txt"]);
    write(&site, "data-1.dist-info/top_level.txt", "data\n");
    // Several distributions share a package; the deepest shipped module tells them apart.
    dist(&site, "bt-1.dist-info", "backports.tarfile", &["backports/__init__.py", "backports/tarfile/__init__.py"]);
    dist(&site, "bz-1.dist-info", "backports.zoneinfo", &["backports/__init__.py", "backports/zoneinfo/__init__.py"]);
    dist(&site, "af-1.dist-info", "apache-airflow", &["airflow/__init__.py", "airflow/providers/__init__.py"]);
    dist(&site, "ag-1.dist-info", "apache-airflow-providers-google", &["airflow/providers/google/__init__.py"]);
    // Conda records the build machine's path in direct_url.json.
    dist(&site, "cp-1.dist-info", "condapkg", &["condamod.py"]);
    write(&site, "cp-1.dist-info/direct_url.json", "{\"url\": \"file:///build/condapkg\"}");
    write(&site, "cp-1.dist-info/INSTALLER", "conda\n");
    dist(&site, "pp-1.dist-info", "pippkg", &["pipmod.py"]);
    write(&site, "pp-1.dist-info/direct_url.json", "{\"url\": \"file:///src/pippkg\"}");
    write(&site, "pp-1.dist-info/INSTALLER", "pip\n");
    let names: Vec<String> = [
        "foo.core.X",
        "win32api.GetTickCount",
        "data.x",
        "backports.zoneinfo.ZoneInfo",
        "backports.other.X",
        "airflow.providers.google.x",
        "airflow.DAG",
        "condamod",
        "pipmod",
    ]
    .map(String::from)
    .to_vec();
    let found = import_metadata(&python, &names, &CancellationToken::new()).unwrap();
    let dists = |module: &str| found.distributions.get(module).cloned();
    let owned = |names: &[&str]| Some(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>());
    assert_eq!((found.module("foo.core.X"), dists("foo")), ("foo", owned(&["foo"])));
    assert_eq!(found.direct.get("foo").map(String::as_str), Some("file:///src/foo"));
    assert_eq!((found.module("win32api.GetTickCount"), dists("win32api")), ("win32api", owned(&["pywin32"])));
    assert_eq!(dists("data"), None);
    assert_eq!(found.module("backports.zoneinfo.ZoneInfo"), "backports.zoneinfo");
    assert_eq!(dists("backports.zoneinfo"), owned(&["backports.zoneinfo"]));
    assert_eq!(found.module("backports.other.X"), "backports");
    assert_eq!(dists("backports"), owned(&["backports.tarfile", "backports.zoneinfo"]));
    assert_eq!(found.module("airflow.providers.google.x"), "airflow.providers.google");
    assert_eq!(dists("airflow.providers.google"), owned(&["apache-airflow-providers-google"]));
    assert_eq!((found.module("airflow.DAG"), dists("airflow")), ("airflow", owned(&["apache-airflow"])));
    assert!(found.direct.contains_key("pippkg") && !found.direct.contains_key("condapkg"));
}
