//! Offline HPROF editor. Every open tab owns a host index, including captures after detach.
use super::*;
use futures::StreamExt as _;
use ide_core::RequestId;
use ops::heap::{
    self, HeapCaptureResult, HeapClassDiff, HeapObjectRef, HeapOpenResult, HeapProgress, HeapSnapshotId,
    HeapSnapshotInfo,
};

const PAGE: u32 = 150;

#[derive(Default)]
pub(super) struct Snapshots {
    open: Vec<HeapSnapshotInfo>,
    active: Option<HeapSnapshotId>,
    request: Option<RequestId>,
    progress: Option<String>,
    error: Option<String>,
    serial: u64,
    history: Vec<Query>,
    rows: Rc<Vec<SnapshotRow>>,
    loading: bool,
}

impl Snapshots {
    pub(super) fn visible(&self) -> bool {
        !self.open.is_empty() || self.request.is_some() || self.error.is_some()
    }

    fn baseline(&self) -> Option<HeapSnapshotId> {
        self.open.iter().rev().find(|s| Some(s.id) != self.active).map(|s| s.id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Query {
    Classes,
    Objects { parent: Option<HeapObjectRef>, class: Option<u32>, offset: u32 },
    Path(HeapObjectRef),
    Compare(HeapSnapshotId),
}

impl Query {
    fn children(parent: Option<HeapObjectRef>, class: Option<u32>) -> Self {
        Self::Objects { parent, class, offset: 0 }
    }
}

struct SnapshotRow {
    text: String,
    open: Option<Query>,
    root_path: Option<HeapObjectRef>,
}

impl SnapshotRow {
    fn new(text: String, open: Option<Query>) -> Self {
        Self { text, open, root_path: None }
    }
}

fn diff(row: HeapClassDiff) -> String {
    if row.ambiguous {
        return format!("{} · multiple class loaders, no reliable delta", row.name);
    }
    let count = i128::from(row.count) - i128::from(row.base_count);
    let retained = i128::from(row.retained) - i128::from(row.base_retained);
    format!("{} · {} → {} ({count:+} objects) · {retained:+} B retained", row.name, row.base_count, row.count)
}

async fn query(host: &ide_host::Host, window: &str, id: HeapSnapshotId, query: Query) -> IdeResult<Vec<SnapshotRow>> {
    let mut rows = Vec::new();
    match query {
        Query::Classes => {
            for class in heap::debug_heap_classes(host, window, id).await? {
                rows.push(SnapshotRow::new(
                    format!(
                        "{} · {} objects · {} shallow · {} retained",
                        class.name,
                        class.count,
                        size(class.shallow),
                        size(class.retained)
                    ),
                    Some(Query::children(None, Some(class.class_index))),
                ));
            }
        }
        Query::Objects { parent, class, offset } => {
            let page = heap::debug_heap_dominators(host, window, id, parent, class, offset, PAGE).await?;
            let next = offset.saturating_add(page.rows.len() as u32);
            for obj in page.rows {
                let preview = obj.preview.as_deref().unwrap_or_default();
                rows.push(SnapshotRow {
                    text: format!(
                        "{} {} · {} retained · {} shallow   {preview}",
                        obj.class_name,
                        obj.address,
                        size(obj.retained),
                        size(obj.shallow)
                    ),
                    open: obj.has_children.then_some(Query::children(Some(obj.object), None)),
                    root_path: Some(obj.object),
                });
            }
            if next < page.total && next > offset {
                rows.push(SnapshotRow::new(
                    format!("Next page · {next} of {}", page.total),
                    Some(Query::Objects { parent, class, offset: next }),
                ));
            }
        }
        Query::Path(object) => {
            let Some(path) = heap::debug_heap_path(host, window, id, object).await? else {
                return Ok(vec![SnapshotRow::new("No path to a GC root. This object is unreachable.".into(), None)]);
            };
            for (index, step) in path.steps.into_iter().enumerate() {
                if path.omitted > 0 && index == path.omitted_after as usize {
                    rows.push(SnapshotRow::new(format!("… {} intermediate references omitted …", path.omitted), None));
                }
                let obj = step.object;
                rows.push(SnapshotRow::new(
                    format!("{} {} ← {:?}", obj.class_name, obj.address, step.via),
                    obj.has_children.then_some(Query::children(Some(obj.object), None)),
                ));
            }
        }
        Query::Compare(base) => {
            rows = heap::debug_heap_compare(host, window, base, id)
                .await?
                .into_iter()
                .map(|r| SnapshotRow::new(diff(r), None))
                .collect();
        }
    }
    Ok(rows)
}

impl Debugger {
    pub fn open_heap_snapshot(&mut self, cx: &mut Context<Self>) {
        if self.snapshots.request.is_some() {
            return self.show_tab(DebugTab::Snapshot, cx);
        }
        let asked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open HPROF".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = asked.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |d, cx| d.load_snapshot(Some(path), cx)).ok();
            }
        })
        .detach();
    }

    pub(super) fn load_snapshot(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        let session = self.active;
        if self.snapshots.request.is_some() || (path.is_none() && (session.is_none() || !self.caps().jvm_memory)) {
            return;
        }
        let request = RequestId::next();
        self.snapshots.request = Some(request);
        self.snapshots.progress = Some("Preparing heap snapshot…".into());
        self.snapshots.error = None;
        self.show_tab(DebugTab::Snapshot, cx);
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let task = self.backend.call_trusted(cx, move |host, window| async move {
            let progress = ops::Channel::new(move |event: HeapProgress| {
                tx.unbounded_send(event).ok();
            });
            match (path, session) {
                (Some(path), _) => match heap::debug_heap_open(&host, &window, path.into(), request, progress).await? {
                    HeapOpenResult::Ready { snapshot } => Ok(Some(snapshot)),
                    HeapOpenResult::Cancelled => Ok(None),
                    HeapOpenResult::NotEnoughDiskSpace { needed, available } => Err(IdeError::unavailable(format!(
                        "Not enough space to index this dump. Need {}, available {}.",
                        size(needed),
                        size(available)
                    ))),
                },
                (None, Some(id)) => match heap::debug_heap_capture(&host, &window, id, request, progress).await? {
                    HeapCaptureResult::Ready { snapshot } => Ok(Some(snapshot)),
                    HeapCaptureResult::Cancelled => Ok(None),
                    HeapCaptureResult::Unavailable { reason } => {
                        Err(IdeError::unavailable(format!("Cannot capture the heap. {reason:?}")))
                    }
                },
                _ => Err(IdeError::invalid("Select a JVM session.")),
            }
        });
        cx.spawn(async move |this, cx| {
            while let Some(progress) = rx.next().await {
                this.update(cx, |d, cx| {
                    if d.snapshots.request == Some(request) {
                        d.snapshots.progress = Some(match progress {
                            HeapProgress::Dumping => "Capturing heap…".into(),
                            HeapProgress::Analyzing { phase, done, total } => format!("{phase:?} · {done} of {total}"),
                        });
                        cx.notify();
                    }
                })
                .ok();
            }
            let result = task.await;
            this.update(cx, |d, cx| {
                if d.snapshots.request != Some(request) {
                    if let Ok(Some(snapshot)) = result {
                        d.release_snapshot(snapshot.id, cx);
                    }
                    return;
                }
                d.snapshots.request = None;
                d.snapshots.progress = None;
                match result {
                    Ok(Some(snapshot)) => {
                        let id = snapshot.id;
                        d.snapshots.open.push(snapshot);
                        d.select_snapshot(id, cx);
                    }
                    Ok(None) => {}
                    Err(e) => d.snapshots.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn select_snapshot(&mut self, id: HeapSnapshotId, cx: &mut Context<Self>) {
        self.snapshots.active = Some(id);
        self.snapshots.history.clear();
        self.query_snapshot(Query::Classes, cx);
    }

    fn query_snapshot(&mut self, view: Query, cx: &mut Context<Self>) {
        let Some(id) = self.snapshots.active else { return };
        self.snapshots.serial += 1;
        let serial = self.snapshots.serial;
        self.snapshots.error = None;
        self.snapshots.loading = true;
        if self.snapshots.history.last() != Some(&view) {
            self.snapshots.history.push(view);
        }
        self.snapshots.rows = Rc::default();
        let task =
            self.backend.call_trusted(cx, move |host, window| async move { query(&host, &window, id, view).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |d, cx| {
                let s = &mut d.snapshots;
                if s.serial == serial && s.active == Some(id) {
                    s.loading = false;
                    match result {
                        Ok(rows) => s.rows = Rc::new(rows),
                        Err(e) => s.error = Some(e.message),
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn release_snapshot(&self, id: HeapSnapshotId, cx: &mut Context<Self>) {
        let task = self
            .backend
            .call_trusted(cx, move |host, window| async move { heap::debug_heap_close(&host, &window, id).await });
        self.report(task, cx);
    }

    fn close_snapshot(&mut self, id: HeapSnapshotId, cx: &mut Context<Self>) {
        self.release_snapshot(id, cx);
        self.snapshots.open.retain(|s| s.id != id);
        if self.snapshots.active == Some(id) || self.snapshots.history.contains(&Query::Compare(id)) {
            self.snapshots.active = None;
            self.snapshots.history.clear();
            self.snapshots.rows = Rc::default();
            self.snapshots.loading = false;
            self.snapshots.error = None;
            if let Some(next) = self.snapshots.open.last() {
                self.select_snapshot(next.id, cx);
            }
        }
        cx.notify();
    }

    fn save_snapshot(&self, cx: &mut Context<Self>) {
        let Some(id) = self.snapshots.active else { return };
        let dir = self.key.as_ref().map(|k| k.0.clone()).unwrap_or_default();
        let asked = cx.prompt_for_new_path(&dir, Some("heap.hprof"));
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(path))) = asked.await {
                this.update(cx, |d, cx| {
                    let task = d.backend.call_trusted(cx, move |host, window| async move {
                        heap::debug_heap_save(&host, &window, id, path.into()).await
                    });
                    d.report(task, cx);
                })
                .ok();
            }
        })
        .detach();
    }
}

impl DebugPanel {
    pub(super) fn snapshot_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let d = self.debugger.read(cx);
        let s = &d.snapshots;
        let request = s.request;
        let active = s.active;
        let current = s.history.last().copied();
        let status = s.progress.clone().or_else(|| s.error.clone()).unwrap_or_else(|| {
            if s.loading {
                return "Reading snapshot…".into();
            }
            match current {
                Some(Query::Classes) => "Classes · choose a class to inspect instances".into(),
                Some(Query::Objects { .. }) => "Dominators · expand an object or follow its path to a GC root".into(),
                Some(Query::Path(_)) => "Shortest path to a GC root".into(),
                Some(Query::Compare(base)) => format!("Class changes from snapshot #{}", base.0),
                None => String::new(),
            }
        });
        let tabs = s
            .open
            .iter()
            .map(|info| {
                let (id, select, close) = (info.id, self.debugger.clone(), self.debugger.clone());
                div()
                    .flex()
                    .items_center()
                    .child(
                        Button::new(("snapshot-switch", id.0 as usize))
                            .ghost()
                            .small()
                            .label(format!("#{} {}", id.0, info.label))
                            .disabled(active == Some(id))
                            .on_click(move |_, _, cx| select.update(cx, |d, cx| d.select_snapshot(id, cx))),
                    )
                    .child(
                        Button::new(("snapshot-close", id.0 as usize))
                            .ghost()
                            .small()
                            .label("×")
                            .on_click(move |_, _, cx| close.update(cx, |d, cx| d.close_snapshot(id, cx))),
                    )
            })
            .collect::<Vec<_>>();
        let capture = d.caps().jvm_memory && d.active.is_some();
        let baseline = s.baseline();
        let back = s.history.len() > 1;
        let data = s.rows.clone();
        let query_button = |name: &'static str, label: &'static str, target: Option<Query>| {
            let debugger = self.debugger.clone();
            Button::new(name).ghost().small().label(label).disabled(target.is_none() || active.is_none()).on_click(
                move |_, _, cx| {
                    if let Some(target) = target {
                        debugger.update(cx, |d, cx| d.query_snapshot(target, cx));
                    }
                },
            )
        };
        let controls = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                Button::new("snapshot-open")
                    .ghost()
                    .small()
                    .label("Open HPROF…")
                    .disabled(request.is_some())
                    .on_click(cx.listener(|this, _, _, cx| this.debugger.update(cx, |d, cx| d.open_heap_snapshot(cx)))),
            )
            .child(
                Button::new("snapshot-capture")
                    .ghost()
                    .small()
                    .label("Capture")
                    .disabled(!capture || request.is_some())
                    .on_click(
                        cx.listener(|this, _, _, cx| this.debugger.update(cx, |d, cx| d.load_snapshot(None, cx))),
                    ),
            )
            .child(
                Button::new("snapshot-save")
                    .ghost()
                    .small()
                    .label("Save As…")
                    .disabled(active.is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.debugger.update(cx, |d, cx| d.save_snapshot(cx)))),
            )
            .child(Button::new("snapshot-back").ghost().small().label("Back").disabled(!back).on_click(cx.listener(
                |this, _, _, cx| {
                    this.debugger.update(cx, |d, cx| {
                        d.snapshots.history.pop();
                        if let Some(target) = d.snapshots.history.last().copied() {
                            d.query_snapshot(target, cx);
                        }
                    })
                },
            )))
            .child(query_button("snapshot-classes", "Classes", Some(Query::Classes)))
            .child(query_button("snapshot-objects", "Dominators", Some(Query::children(None, None))))
            .child(query_button("snapshot-compare", "Compare", baseline.map(Query::Compare)))
            .when(request.is_some(), |bar| {
                bar.child(Button::new("snapshot-cancel").small().label("Cancel").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.debugger.update(cx, |d, cx| {
                            if let Some(id) = d.snapshots.request.take() {
                                d.backend.host.cancel_request(id);
                            }
                            d.snapshots.progress = None;
                            cx.notify();
                        })
                    },
                )))
            })
            .when(s.error.is_some(), |bar| {
                bar.child(div().debug_selector(|| "dbg-snapshot-dismiss".into()).child(
                    Button::new("snapshot-dismiss").small().label("Dismiss").on_click(cx.listener(|this, _, _, cx| {
                        this.debugger.update(cx, |d, cx| {
                            d.snapshots.error = None;
                            cx.notify();
                        })
                    })),
                ))
            });
        let filtering = matches!(current, Some(Query::Classes | Query::Compare(_)));
        let filter =
            if filtering { self.snapshot_filter.read(cx).value().trim().to_lowercase() } else { String::new() };
        let indices: Vec<_> = data
            .iter()
            .enumerate()
            .filter(|(_, row)| filter.is_empty() || row.text.to_lowercase().contains(&filter))
            .map(|(i, _)| i)
            .collect();
        let table = uniform_list(
            "snapshot-rows",
            indices.len(),
            cx.processor(move |this, range: Range<usize>, _, cx| {
                let hover = cx.theme().list_hover;
                range
                    .map(|i| {
                        let row = &data[indices[i]];
                        let open = row.open;
                        let debugger = this.debugger.clone();
                        div()
                            .id(("snapshot-row", i))
                            .h(px(26.))
                            .flex()
                            .items_center()
                            .px_2()
                            .hover(move |s| s.bg(hover))
                            .when(open.is_some(), |d| d.cursor_pointer())
                            .child(div().flex_1().truncate().child(format!(
                                "{}{}",
                                if open.is_some() { "▸ " } else { "" },
                                row.text
                            )))
                            .children(row.root_path.map(|object| {
                                let debugger = debugger.clone();
                                Button::new(("snapshot-path", i)).ghost().small().label("Path to GC Root").on_click(
                                    move |_, _, cx| {
                                        cx.stop_propagation();
                                        debugger.update(cx, |d, cx| d.query_snapshot(Query::Path(object), cx));
                                    },
                                )
                            }))
                            .on_click(move |_, _, cx| {
                                if let Some(target) = open {
                                    debugger.update(cx, |d, cx| d.query_snapshot(target, cx));
                                }
                            })
                    })
                    .collect()
            }),
        )
        .flex_1()
        .min_h_0();
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(div().id("snapshot-tabs").flex().overflow_x_scroll().children(tabs))
            .child(controls)
            .child(
                div()
                    .flex()
                    .items_center()
                    .px_2()
                    .child(div().flex_1().child(status))
                    .when(filtering, |d| d.child(div().w(px(180.)).child(Input::new(&self.snapshot_filter).small()))),
            )
            .child(table)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn class_deltas_are_signed_and_loader_collisions_are_not_compared() {
        let mut row = HeapClassDiff {
            name: "Worker".into(),
            base_count: 5,
            count: 2,
            base_retained: 64,
            retained: 96,
            shallow: 0,
            base_shallow: 0,
            ambiguous: false,
        };
        assert_eq!(diff(row.clone()), "Worker · 5 → 2 (-3 objects) · +32 B retained");
        row.ambiguous = true;
        assert!(diff(row).contains("multiple class loaders"));
    }
}
