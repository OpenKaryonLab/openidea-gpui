//! Thread holds and instance filters are properties of the debug session, never of the saved launch.
use super::*;

impl Debugger {
    pub(super) fn thread_picker(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(id) = self.active.filter(|id| self.backend.host.debugger.supports_jvm_controls(*id)) else {
            return;
        };
        let task =
            self.backend.call_trusted(cx, move |host, _| async move { ops::debug::debug_threads(&host, id).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |d, cx| {
                if d.active != Some(id) {
                    return;
                }
                let threads = match result {
                    Ok(threads) if !threads.is_empty() => threads,
                    Ok(_) => return d.tell(Level::Info, "No JVM threads are available.".into(), cx),
                    Err(e) => return d.fail(e.message, cx),
                };
                let frozen = d.backend.host.debugger.jvm_frozen_threads(id);
                let choices = threads.iter().map(|t| (t.id, t.name.clone(), frozen.contains(&t.id))).collect();
                d.session_mut(id).threads = threads;
                d.open_menu(at, DbgMenu::Workers(id, choices), cx);
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn freeze_thread(&mut self, id: DebugSessionId, thread: i64, frozen: bool, cx: &mut Context<Self>) {
        if self.active != Some(id) {
            return;
        }
        let task = self
            .backend
            .call_trusted(cx, move |host, _| async move { host.debugger.freeze_jvm_thread(id, thread, frozen).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |d, cx| {
                if d.active == Some(id) {
                    match result {
                        Ok(()) => {
                            let state = if frozen { "frozen" } else { "thawed" };
                            d.tell(Level::Info, format!("Thread {thread} {state}."), cx);
                            cx.notify();
                        }
                        Err(e) => d.fail(e.message, cx),
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn receiver_picker(&mut self, at: Point<Pixels>, path: PathBuf, line: u32, cx: &mut Context<Self>) {
        let Some(session) = self.active.filter(|id| self.backend.host.debugger.supports_jvm_controls(*id)) else {
            return self.tell(
                Level::Info,
                "Instance filters require a Java Debug session with the JVM inspector.".into(),
                cx,
            );
        };
        let selected = self.backend.host.debugger.jvm_instance_filter(session, &path, line);
        let objects = if self.is_stopped() { self.heap.live_objects(session) } else { Vec::new() };
        self.open_menu(at, DbgMenu::Receivers { session, path, line, selected, objects }, cx);
    }

    pub(super) fn receiver_pick(&mut self, menu: DbgMenu, action: usize, cx: &mut Context<Self>) {
        let DbgMenu::Receivers { session, path, line, objects, .. } = menu else { return };
        if self.active != Some(session) {
            return;
        }
        if action == SHOW_INSTANCES {
            self.show_tab(DebugTab::Heap, cx);
            self.tell(Level::Info, "Pause, show a class’s instances, then pick the object in Breakpoints.".into(), cx);
            return;
        }
        let object = if action == CLEAR_FILTER {
            None
        } else {
            let Some((object, _)) = objects.get(action.saturating_sub(TARGET)) else { return };
            Some(*object)
        };
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            host.debugger.toggle_jvm_instance_filter(session, path, line, object)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |d, cx| {
                if d.active == Some(session) {
                    if let Err(e) = result {
                        d.fail(e.message, cx);
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn picker_distinguishes_frozen_workers_and_live_receivers() {
        let id = DebugSessionId(5);
        let workers = DbgMenu::Workers(id, vec![(1, "one".into(), false), (2, "two".into(), true)]);
        let rows = menu_rows(&workers, false, false, &DebugCapabilities::default());
        assert!(matches!(&rows[0], Row::Item {label, ..} if label.starts_with("Freeze ")));
        assert!(matches!(&rows[1], Row::Item {label, ..} if label.starts_with("Thaw ")));
        let receivers = DbgMenu::Receivers {
            session: id,
            path: "Worker.java".into(),
            line: 3,
            selected: vec![22],
            objects: vec![(ide_dap::JvmObjectRef { generation: 1, id: 22 }, "worker".into())],
        };
        let rows = menu_rows(&receivers, true, true, &DebugCapabilities::default());
        assert!(matches!(rows.last(), Some(Row::Item { active: true, .. })));
    }
}
