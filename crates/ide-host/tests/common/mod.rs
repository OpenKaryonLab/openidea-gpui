//! Shared by the integration tests (each declares `mod common;`).

use ide_host::HostConfig;
use std::path::Path;
use std::sync::Arc;

/// A host under `base`: `config`, `data` and `data` again for the machine-local directory,
/// built-in languages, no grammars, a sink that drops events, the window as its own owner, the
/// current tokio runtime and no project environment. Override fields with
/// `HostConfig { sink_for: .., ..common::host_config(base) }`. Call it inside a runtime.
pub fn host_config(base: &Path) -> HostConfig {
    HostConfig {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        local_data_dir: base.join("data"),
        languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        syntax: Arc::default(),
        sink_for: Box::new(|_| Arc::new(ide_core::NullSink)),
        owner: |w| w,
        runtime: tokio::runtime::Handle::current(),
        project_environment: false,
    }
}

/// Links the directory `link` to `target`: a symlink, on Windows a junction (which needs no privilege).
#[allow(dead_code)]
pub fn dir_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(link.to_string_lossy().replace('/', "\\"))
            .arg(target.to_string_lossy().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}

/// Recreates the symlink `from` at `to`; on Windows a junction to its directory, or a copy of its file.
#[allow(dead_code)]
pub fn copy_link(from: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(std::fs::read_link(from).unwrap(), to).unwrap();
    #[cfg(windows)]
    if from.is_dir() {
        let target = from.parent().unwrap().join(std::fs::read_link(from).unwrap());
        dir_link(&std::path::absolute(target).unwrap(), to);
    } else {
        std::fs::copy(from, to).unwrap();
    }
}
