//! Settings › Settings Sync › Sync automatically: a sync on startup and a few seconds after the
//! settings change, without prompts. A change that does not touch the synced settings stays off the
//! network; a repository that asks how to combine its settings waits for Sync Now.

use crate::backend::Backend;
use gpui_kit::*;
use std::time::Duration;

const DELAY: Duration = Duration::from_secs(3);

#[derive(Default)]
struct AutoSync {
    started: bool,
    /// The next sync; a newer change replaces it.
    due: Option<Task<()>>,
}

impl Global for AutoSync {}

/// The startup sync, once per run of the app.
pub fn startup(backend: &Backend, cx: &mut App) {
    let state = cx.default_global::<AutoSync>();
    if std::mem::replace(&mut state.started, true) {
        return;
    }
    schedule(backend, true, cx);
}

/// After a settings write: a sync when the synced settings differ from the last sync.
pub fn changed(backend: &Backend, cx: &mut App) {
    schedule(backend, false, cx);
}

fn schedule(backend: &Backend, always: bool, cx: &mut App) {
    let Some(settings) = Backend::settings(cx) else { return };
    let repository = ide_host::ops::settings_sync::destination(&settings.settings_sync);
    if !settings.settings_sync.auto || repository.is_empty() {
        cx.default_global::<AutoSync>().due = None;
        return;
    }
    let backend = backend.clone();
    let task = cx.spawn(async move |cx| {
        cx.background_executor().timer(DELAY).await;
        let run = cx.update(|cx| {
            backend.call(cx, move |host, _| async move {
                tokio::task::spawn_blocking(move || {
                    use ide_host::ops::settings_sync as sync;
                    if !always && !sync::has_local_native_changes(&host)? {
                        return Ok(None);
                    }
                    sync::sync_native(&host, &repository, None, false).map(Some)
                })
                .await
                .map_err(|e| ide_core::IdeError::invalid(e.to_string()))?
            })
        });
        match run.await {
            Ok(Some(result)) if result.settings_changed => {
                backend.emit(ide_core::IdeEvent::SettingsChanged { key: "settings.toml".into() })
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("automatic settings sync: {}", e.message),
        }
    });
    cx.default_global::<AutoSync>().due = Some(task);
}
