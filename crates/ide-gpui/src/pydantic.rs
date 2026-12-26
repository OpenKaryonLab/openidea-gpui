//! Pydantic `field_validator("…")` names in a Python tab: a warning on each name no field of the model
//! declares. The host reads the model and its bases (`nav_pydantic_check`); the warnings go to the problems
//! of the file under their own inspection.

use crate::backend::BackendEvent;
use crate::editor::DocView;
use crate::lsp::{Intel, Slot};
use gpui_kit::*;
use ide_core::IdeEvent;
use std::cell::RefCell;
use std::collections::HashMap;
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

thread_local! {
    /// The tabs open on each file, by producer: split views share the warnings.
    static OPEN: RefCell<HashMap<(EntityId, &'static str, PathBuf), usize>> = RefCell::default();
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

/// Counts the tab; what `producer` published goes when the last tab of the file closes.
pub fn track(path: PathBuf, producer: &'static str, intel: Entity<Intel>, cx: &mut Context<DocView>) {
    let key = (intel.entity_id(), producer, path.clone());
    OPEN.with(|open| *open.borrow_mut().entry(key.clone()).or_default() += 1);
    cx.on_release(move |_, cx| {
        let last = OPEN.with(|open| {
            let mut open = open.borrow_mut();
            let left = open.get_mut(&key).map_or(0, |n| {
                *n -= 1;
                *n
            });
            if left == 0 {
                open.remove(&key);
            }
            left == 0
        });
        if last {
            intel.update(cx, |i, cx| i.publish(path, producer, Vec::new(), cx));
        }
    })
    .detach();
}

/// A Python document changed or was saved (this file's own text reaching the host included, which repeats a check
/// that gave up waiting for it), or the project became trusted: the models this file reads may differ.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    let python = |doc: &ide_core::DocId| {
        let project = view.backend.host.project(&view.backend.window).ok();
        project.and_then(|p| p.documents.identity(*doc).ok()).is_some_and(|(path, _)| applies(&path))
    };
    let stale = match event {
        BackendEvent::Edited { doc, .. } | BackendEvent::Saved { doc, .. } => python(doc),
        BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. }) => true,
        _ => false,
    };
    if stale {
        schedule(view, false, cx);
    }
}
