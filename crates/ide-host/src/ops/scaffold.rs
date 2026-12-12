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
) -> IdeResult<Vec<Requirement>> {
    host.require_trust_if_project(window)?;
    blocking(move || ide_scaffold::requirements(&generator, &values)).await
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
    req: CreateRequest,
    request: RequestId,
    on_event: Channel<ScaffoldEvent>,
) -> IdeResult<IpcPath> {
    // Trust is granted only after the generator succeeds.
    let cancel = host.begin_request(request);
    let result = blocking(move || {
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
