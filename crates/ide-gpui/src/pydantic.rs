//! Pydantic `field_validator("…")` names in a Python tab: a warning on each name no field of the model
//! declares. The host reads the model and its bases (`nav_pydantic_check`); the warnings go to the problems
//! of the file under their own inspection.

use crate::editor::DocView;
use crate::lsp::{Intel, Slot};
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The producer of the problems, as the inspection profile names it.
pub const PRODUCER: &str = "pydantic-fields";
/// How long the text rests before it is checked.
const DELAY: Duration = Duration::from_millis(600);

#[derive(Default)]
pub struct Check {
    slot: Slot,
    task: Option<Task<()>>,
    /// Warnings of the last check are in the problems of the file.
    published: bool,
}

pub fn applies(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "py")
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if !applies(&view.path) {
        return;
    }
    let Some(provider) = view.provider() else { return };
    let slot = view.pydantic.slot.clone();
    view.pydantic.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let Ok(task) = this.update(cx, |v, cx| {
            let len = v.state.read(cx).text().len();
            provider.ask(&slot, len, cx, |host, w, _, doc| async move {
                ide_host::ops::nav::nav_pydantic_check(&host, &w, doc).await
            })
        }) else {
            return;
        };
        let Ok(found) = task.await else { return };
        this.update(cx, |v, cx| {
            if found.is_empty() && !v.pydantic.published {
                return;
            }
            v.pydantic.published = !found.is_empty();
            let (path, intel) = (v.path.clone(), v.provider().map(|p| p.intel().clone()));
            if let Some(intel) = intel {
                intel.update(cx, |i, cx| i.publish(path, PRODUCER, found, cx));
            }
        })
        .ok();
    }));
}

/// The tab closed: its warnings go.
pub fn forget(path: PathBuf, intel: &Entity<Intel>, cx: &mut App) {
    intel.update(cx, |i, cx| i.publish(path, PRODUCER, Vec::new(), cx));
}
