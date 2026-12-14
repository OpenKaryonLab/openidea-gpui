//! Extra JDI suspension counts and receiver filters belong to one VM. They never enter
//! the persistent breakpoint store or change an expression, a hit count or a logpoint.
use crate::{Breakpoint, DebugManager, DebugSessionId, IdeError, IdeResult, JvmObjectRef, Session, jvm_memory};
use ide_jvm_inspect::{JvmInspector, ThreadCommand};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Location = (PathBuf, u32);

#[derive(Default)]
pub(crate) struct Controls {
    turn: tokio::sync::Mutex<()>,
    frozen: Mutex<BTreeSet<i64>>,
    filters: Mutex<BTreeMap<Location, BTreeSet<u64>>>,
}

impl Controls {
    pub fn check_step(&self, thread: i64) -> IdeResult<()> {
        if self.frozen.lock().contains(&thread) {
            return Err(IdeError::invalid("Thaw this thread before stepping."));
        }
        Ok(())
    }

    pub fn exited(&self, thread: i64) {
        self.frozen.lock().remove(&thread);
    }

    pub fn retain(&self, path: &Path, lines: &[Breakpoint]) {
        self.filters
            .lock()
            .retain(|(file, line), _| file != path || lines.iter().any(|b| b.line == *line && b.log_message.is_none()));
    }

    fn excludes(&self, location: &Location, receiver: u64) -> bool {
        // Missing receiver / static method is ambiguous. Prefer a visible stop to losing it.
        receiver != 0 && self.filters.lock().get(location).is_some_and(|ids| !ids.contains(&receiver))
    }
}

fn inspector(s: &Session) -> IdeResult<Arc<dyn JvmInspector>> {
    s.jvm_inspector.lock().clone().filter(|i| s.adapter == "java-debug" && i.supports_thread_control()).ok_or_else(
        || IdeError::invalid("Thread control and instance filters require Java Debug with the JVM inspector."),
    )
}

impl DebugManager {
    pub fn supports_jvm_controls(&self, id: DebugSessionId) -> bool {
        self.session(id).is_ok_and(|s| inspector(&s).is_ok())
    }

    pub fn jvm_frozen_threads(&self, id: DebugSessionId) -> BTreeSet<i64> {
        self.session(id).map(|s| s.jvm_controls.frozen.lock().clone()).unwrap_or_default()
    }

    /// Only balance the additional suspend count this client requested. Never fall back
    /// to the DAP pause request, which could suspend the entire process.
    pub async fn freeze_jvm_thread(&self, id: DebugSessionId, thread: i64, frozen: bool) -> IdeResult<()> {
        let s = self.session(id)?;
        let _turn = s.jvm_controls.turn.lock().await;
        let inspector = inspector(&s)?;
        if thread <= 0 || s.ended.is_cancelled() {
            return Err(IdeError::invalid("The thread is no longer available."));
        }
        let held = &s.jvm_controls.frozen;
        if held.lock().contains(&thread) == frozen {
            return Ok(());
        }
        let command = if frozen { ThreadCommand::Freeze } else { ThreadCommand::Thaw };
        let found = inspector
            .thread_control(&jvm_memory::vm_target(&s), thread, command)
            .await
            .map_err(|e| IdeError::internal(e.to_string()))?;
        if frozen && found == thread as u64 {
            held.lock().insert(thread);
        } else {
            held.lock().remove(&thread);
            if frozen {
                return Err(IdeError::invalid("The thread has exited."));
            }
        }
        Ok(())
    }

    pub fn jvm_instance_filter(&self, id: DebugSessionId, path: &Path, line: u32) -> Vec<u64> {
        self.session(id)
            .ok()
            .and_then(|s| s.jvm_controls.filters.lock().get(&(path.to_owned(), line)).cloned())
            .unwrap_or_default()
            .into_iter()
            .collect()
    }

    /// Toggle one of the paused VM's live objects, or clear all receivers with None.
    pub fn toggle_jvm_instance_filter(
        &self,
        id: DebugSessionId,
        path: PathBuf,
        line: u32,
        object: Option<JvmObjectRef>,
    ) -> IdeResult<()> {
        let s = self.session(id)?;
        let location = (path, line);
        if let Some(object) = object {
            inspector(&s)?;
            if object.id == 0 || !s.suspended.get() || s.suspended.ticket() != object.generation {
                return Err(IdeError::invalid("Select a live object from the current stop."));
            }
            if !self
                .stored_breakpoints(&s.owner.key, &location.0)
                .iter()
                .any(|b| b.line == line && b.log_message.is_none())
            {
                return Err(IdeError::invalid("Select a line breakpoint that stops execution."));
            }
            let mut filters = s.jvm_controls.filters.lock();
            let ids = filters.entry(location.clone()).or_default();
            if !ids.insert(object.id) {
                ids.remove(&object.id);
            }
            if ids.is_empty() {
                filters.remove(&location);
            }
        } else {
            s.jvm_controls.filters.lock().remove(&location);
        }
        Ok(())
    }
}

/// java-debug's continue drains *every* suspend count of its thread. For a breakpoint
/// on a frozen worker release only the event count, preserving the extra freeze count.
pub(crate) async fn continue_frozen(s: &Session, thread: i64) -> IdeResult<bool> {
    if s.adapter != "java-debug" {
        return Ok(false);
    }
    let _turn = s.jvm_controls.turn.lock().await;
    if !s.jvm_controls.frozen.lock().contains(&thread) {
        return Ok(false);
    }
    let found = inspector(s)?
        .thread_control(&jvm_memory::vm_target(s), thread, ThreadCommand::ContinueFrozen)
        .await
        .map_err(|e| IdeError::internal(e.to_string()))?;
    if found == 0 {
        s.jvm_controls.exited(thread);
    }
    Ok(true)
}

/// java-debug has already checked the original condition. Inspect this without evaluating
/// code in the debuggee. Any error leaves the session stopped for the user to inspect.
pub(crate) async fn skip_instance(manager: &DebugManager, s: &Session, thread: i64, all: bool) -> bool {
    let controls = &s.jvm_controls;
    if controls.filters.lock().is_empty() || s.suspended.get() {
        return false;
    }
    let Ok(inspector) = inspector(s) else { return false };
    let Ok(frames) = manager.stack_trace_levels(s.id, thread, Some(1)).await else { return false };
    let Some(frame) = frames.into_iter().next() else { return false };
    let Some(path) = frame.path else { return false };
    let location = (path.0, frame.line);
    if !controls.filters.lock().contains_key(&location) {
        return false;
    }
    let Ok(receiver) = inspector.thread_control(&jvm_memory::vm_target(s), thread, ThreadCommand::Receiver).await
    else {
        return false;
    };
    if !controls.excludes(&location, receiver) {
        return false;
    }
    s.conn
        .request_timeout("continue", json!({"threadId":thread, "singleThread":!all}), crate::REQUEST_TIMEOUT)
        .await
        .is_ok()
}

/// Stop waits for the thaws once, briefly: the disconnect that follows resumes the VM's threads anyway.
pub(crate) async fn release(s: &Session) {
    let thaw = async {
        let _turn = s.jvm_controls.turn.lock().await;
        s.jvm_controls.filters.lock().clear();
        let frozen = std::mem::take(&mut *s.jvm_controls.frozen.lock());
        if let Ok(inspector) = inspector(s) {
            for thread in frozen {
                let _ = inspector.thread_control(&jvm_memory::vm_target(s), thread, ThreadCommand::Thaw).await;
            }
        }
    };
    if tokio::time::timeout(crate::SHUTDOWN_TIMEOUT, thaw).await.is_err() {
        tracing::debug!("the JVM inspector did not thaw the frozen threads in time");
        s.jvm_controls.filters.lock().clear();
        s.jvm_controls.frozen.lock().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jvm_memory::test_support::{FakeInspector, bare_session, bare_session_of};
    use ide_language::LanguageRegistry;

    #[tokio::test]
    async fn freeze_balances_only_its_own_suspend_count_and_exits_cleanly() {
        let mgr = DebugManager::new(Arc::new(LanguageRegistry::from_configs(Vec::new())));
        let bare = bare_session("launch");
        let s = &bare.session;
        mgr.sessions.lock().insert(s.id, s.clone());
        assert!(!mgr.supports_jvm_controls(s.id));
        assert!(mgr.freeze_jvm_thread(s.id, 1, true).await.is_err());
        let fake = Arc::new(FakeInspector::default());
        *s.jvm_inspector.lock() = Some(fake.clone());
        for (thread, frozen) in [(4, true), (4, true), (4, false), (6, true), (8, true)] {
            mgr.freeze_jvm_thread(s.id, thread, frozen).await.unwrap();
        }
        assert!(s.jvm_controls.check_step(8).is_err());
        assert!(continue_frozen(s, 8).await.unwrap());
        assert!(!continue_frozen(s, 4).await.unwrap());
        s.jvm_controls.exited(6);
        assert_eq!(mgr.jvm_frozen_threads(s.id), BTreeSet::from([8]));
        release(s).await;
        assert!(mgr.jvm_frozen_threads(s.id).is_empty());
        use ThreadCommand::{Freeze, Thaw};
        assert_eq!(
            *fake.controls.lock(),
            [(4, Freeze), (4, Thaw), (6, Freeze), (8, Freeze), (8, ThreadCommand::ContinueFrozen), (8, Thaw)]
        );
        let other = bare_session_of("debugpy", "launch");
        *other.session.jvm_inspector.lock() = Some(fake);
        mgr.sessions.lock().insert(s.id, other.session.clone());
        assert!(!mgr.supports_jvm_controls(s.id));
    }

    #[tokio::test(start_paused = true)]
    async fn stop_waits_for_an_unanswered_thaw_once_and_briefly() {
        let bare = bare_session("launch");
        let s = &bare.session;
        *s.jvm_inspector.lock() = Some(Arc::new(FakeInspector { hold: true, ..FakeInspector::default() }));
        s.jvm_controls.frozen.lock().extend([4, 6, 8]);
        let started = tokio::time::Instant::now();
        tokio::time::timeout(std::time::Duration::from_secs(60), release(s)).await.expect("Stop is not held up");
        assert!(started.elapsed() <= crate::SHUTDOWN_TIMEOUT, "{:?}", started.elapsed());
        assert!(s.jvm_controls.frozen.lock().is_empty());
    }

    #[tokio::test]
    async fn filters_use_receiver_identity_without_changing_the_breakpoint() {
        let mgr = DebugManager::new(Arc::new(LanguageRegistry::from_configs(Vec::new())));
        let bare = bare_session("launch");
        let s = &bare.session;
        mgr.sessions.lock().insert(s.id, s.clone());
        let path = PathBuf::from("Worker.java");
        let loc = (path.clone(), 9);
        let bp =
            Breakpoint { line: 9, enabled: true, condition: Some("ok".into()), log_message: None, hit_condition: None };
        mgr.set_breakpoints("test", path.clone(), vec![bp.clone()]).await.unwrap();
        let toggle = |id| mgr.toggle_jvm_instance_filter(s.id, path.clone(), 9, id);
        s.suspended.stopped(Some(3), true);
        let object = |id| Some(JvmObjectRef { generation: s.suspended.ticket(), id });
        let first = object(41);
        assert!(toggle(first).is_err());
        *s.jvm_inspector.lock() = Some(Arc::new(FakeInspector::default()));
        toggle(first).unwrap();
        assert!(!s.jvm_controls.excludes(&loc, 41));
        assert!(s.jvm_controls.excludes(&loc, 42));
        assert!(!s.jvm_controls.excludes(&loc, 0));
        toggle(object(42)).unwrap();
        assert_eq!(mgr.jvm_instance_filter(s.id, &path, 9), [41, 42]);
        toggle(None).unwrap();
        assert!(!s.jvm_controls.excludes(&loc, 42));
        toggle(first).unwrap();
        s.suspended.continued(Some(3), true);
        assert!(toggle(first).is_err());
        release(s).await;
        assert!(mgr.jvm_instance_filter(s.id, &path, 9).is_empty());
        assert_eq!(mgr.stored_breakpoints("test", &path), vec![bp]);
    }
}
