//! File › New Project (`ide-scaffold`). Probing a typed executable needs the same trust as SDK detection.
use super::{blocking, blocking_value};
use crate::Host;
use crate::ops::Channel;
use ide_command::command;

use ide_core::{IdeResult, IpcPath, RequestId};
use ide_scaffold::{CreateRequest, Field, GeneratorInfo, Requirement, ScaffoldEvent, Values};
use std::path::PathBuf;

/// The project generators File › New Project offers, in list order.
#[command(trust = always)]
pub fn scaffold_catalog() -> Vec<GeneratorInfo> {
    ide_scaffold::catalog()
}

/// The fields a generator's project service adds for `values`; cancellable with
/// `cancel_request(request)`.
#[command(trust = always)]
pub async fn scaffold_options(
    host: &Host,
    generator: String,
    values: Values,
    request: RequestId,
) -> IdeResult<Vec<Field>> {
    // Spring Initializr's Boot versions and dependencies…; empty for other generators.
    let cancel = host.begin_request(request);
    let result = blocking(move || ide_scaffold::options(&generator, &values, &cancel)).await;
    host.end_request(request);
    result
}

/// The programs a generator needs for `values`, and whether they are installed.
#[command(trust = outside_restricted)]
pub async fn scaffold_requirements(
    host: &Host,
    window: &str,
    generator: String,
    values: Values,
    #[default] mut tool_dirs: Vec<PathBuf>,
) -> IdeResult<Vec<Requirement>> {
    host.require_trust_if_project(window)?;
    let configured = configured_goroot(host);
    blocking(move || {
        tool_dirs.extend(go_bin(configured, &generator, &values));
        ide_scaffold::requirements_in(&generator, &values, &tool_dirs)
    })
    .await
}

/// The GOROOT chosen in the global settings (those of new projects).
fn configured_goroot(host: &Host) -> Option<PathBuf> {
    host.global_settings.read_effective(|s| ide_sdk::apply::absolute_setting_path(&s.languages.go.goroot))
}

/// The folder of the `go` a generator that needs it runs: the GOROOT chosen in Settings while it still holds one;
/// else `None` for the `go` on `PATH`, where a version manager picks it for the target folder; else, with none there
/// (an app started from the Dock or Finder), the first Go found on this machine. Blocking: detection runs `go version`.
fn go_bin(configured: Option<PathBuf>, generator: &str, values: &Values) -> Option<PathBuf> {
    if !ide_scaffold::needs_program(generator, values, "go") {
        return None;
    }
    let holds_go = |bin: &PathBuf| ide_core::process::find_executable("go", bin.as_os_str()).is_some();
    if let Some(bin) = configured.map(|root| root.join("bin")).filter(holds_go) {
        return Some(bin);
    }
    let path = ide_core::process::host_var_os("PATH").unwrap_or_default();
    if ide_core::process::find_executable("go", &path).is_some() {
        return None;
    }
    let found = ide_sdk::detect(ide_sdk::SdkKind::Go, None);
    found.into_iter().find_map(|sdk| sdk.home).map(|home| home.into_path_buf().join("bin"))
}

/// Whether a project named `name` cannot be created in `location`: something other than an
/// empty folder is already there.
#[command(trust = always)]
pub async fn scaffold_target_taken(location: PathBuf, name: String) -> IdeResult<bool> {
    blocking_value(move || ide_scaffold::target_taken(&location.join(name.trim()))).await
}

/// The first of `base`, `base1`, `base2`, … that names nothing in `location` yet.
#[command(trust = always)]
pub async fn scaffold_free_name(location: PathBuf, base: String) -> IdeResult<String> {
    blocking_value(move || ide_scaffold::free_name(&location, &base)).await
}

/// Creates a project, streaming progress through `on_event`, and returns its directory,
/// trusted. Cancellable with `cancel_request(request)`; rollback preserves new or changed files.
#[command(trust = always)]
pub async fn scaffold_create(
    host: &Host,
    mut req: CreateRequest,
    request: RequestId,
    on_event: Channel<ScaffoldEvent>,
) -> IdeResult<IpcPath> {
    // Trust is granted only after the generator succeeds.
    let cancel = host.begin_request(request);
    let configured = configured_goroot(host);
    let result = blocking(move || {
        req.tool_dirs.extend(go_bin(configured, &req.generator, &req.values).map(IpcPath::from));
        ide_scaffold::create(&req, &cancel, &|e| {
            let _ = on_event.send(e);
        })
    })
    .await;
    host.end_request(request);
    let dir = result?;
    host.set_project_trust(&dir, true, false).await?;
    Ok(dir.into())
}

ide_command::domain!(
    scaffold:
    scaffold_catalog,
    scaffold_create,
    scaffold_free_name,
    scaffold_options,
    scaffold_requirements,
    scaffold_target_taken,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_go_chosen_in_settings_is_used_only_by_the_generators_that_run_go() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("go-sdk");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let go = bin.join(if cfg!(windows) { "go.exe" } else { "go" });
        std::fs::write(&go, "#!/bin/sh\necho 1.99.0\n").unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&go, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        assert_eq!(go_bin(Some(root.clone()), "go", &Values::new()), Some(bin.clone()));
        assert_eq!(go_bin(Some(root.clone()), "node", &Values::new()), None);
        // A GOROOT that lost its `go` is not used.
        std::fs::remove_file(&go).unwrap();
        assert_ne!(go_bin(Some(root), "go", &Values::new()), Some(bin));
    }
}
