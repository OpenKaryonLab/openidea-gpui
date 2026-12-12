//! Trace real Java stream executions. Always show the chosen source and side effects
//! before resuming. A candidate is valid only for one session, stop and top frame.
use super::*;
use futures::StreamExt as _;
use ide_core::RequestId;
use ops::stream_trace::{
    self, AbortState, StreamChainInfo, StreamTraceResult, TerminalView, TraceBanner, TraceProgress, TraceRecordView,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stop {
    session: DebugSessionId,
    epoch: u64,
    thread: i64,
    frame: i64,
}

#[derive(Default)]
pub(super) struct Streams {
    pub(super) visible: bool,
    found: Option<(Stop, Vec<StreamChainInfo>)>,
    choosing: Option<Stop>,
    request: Option<(DebugSessionId, RequestId)>,
    title: String,
    status: String,
    rows: Rc<Vec<String>>,
}

impl Streams {
    pub(super) fn running(&self, id: DebugSessionId) -> bool {
        self.request.is_some_and(|(session, _)| session == id)
    }
}

fn chain_label(chain: &StreamChainInfo) -> String {
    let at = chain.range.start;
    format!("{}:{}   {}", at.line + 1, at.col + 1, chain.text.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn trace_rows(
    steps: &[String],
    records: &[TraceRecordView],
    links: &[stream_trace::Link],
    complete: bool,
) -> Vec<String> {
    let mut linked = vec![false; records.len()];
    let mut grouped = vec![Vec::new(); steps.len()];
    for (index, record) in records.iter().enumerate() {
        let Some(group) = grouped.get_mut(usize::from(record.step)) else { continue };
        group.push(index);
        if let Some(parent) = links.get(index).and_then(|link| link.parent).and_then(|i| linked.get_mut(i as usize)) {
            *parent = true;
        }
    }
    let mut rows = Vec::with_capacity(records.len());
    for (step, indexes) in grouped.iter().enumerate() {
        let name = &steps[step];
        let title = if name.is_empty() { "Source" } else { name.as_str() };
        rows.push(format!("{} · {title} ({} outputs)", step + 1, indexes.len()));
        for &i in indexes {
            let output = memory::value_text(&records[i].value);
            let previous = links.get(i).and_then(|link| {
                let parent = records.get(link.parent? as usize)?;
                let ambiguity = if link.ambiguous { " (possible input)" } else { "" };
                Some(format!("{}{ambiguity} → ", memory::value_text(&parent.value)))
            });
            rows.push(format!("    {}{output}", previous.unwrap_or_default()));
        }
        // A missing link is meaningful for a complete synchronous filter only. A truncated
        // trace or an unlinked operation must never imply that an element was discarded.
        if complete && name == "filter" && step > 0 {
            for &i in &grouped[step - 1] {
                if !linked[i] {
                    rows.push(format!("    {} → filtered out", memory::value_text(&records[i].value)));
                }
            }
        }
    }
    rows
}

fn view(result: StreamTraceResult) -> (String, Vec<String>) {
    match result {
        StreamTraceResult::Ready { steps, records, links, terminal, banners, .. } => {
            let status = match terminal {
                TerminalView::Value { value } => format!("Result · {}", memory::value_text(&value)),
                TerminalView::Threw { exception } => format!("Threw {}", memory::value_text(&exception)),
                TerminalView::Void => "Completed".into(),
            };
            let complete = !banners.iter().any(|b| matches!(b, TraceBanner::Truncated { .. } | TraceBanner::Threw));
            let mut rows = banners
                .into_iter()
                .map(|banner| match banner {
                    TraceBanner::Truncated { dropped } => format!("Trace truncated · {dropped} records omitted"),
                    TraceBanner::CountFromSize => "count() used the known size and skipped the pipeline.".into(),
                    TraceBanner::SortedPassThrough { step } => format!("Step {step} was already sorted."),
                    TraceBanner::Sequentialized => "The parallel stream ran sequentially for this trace.".into(),
                    TraceBanner::BreakpointsSkipped { count } => format!("{count} breakpoints skipped during tracing"),
                    TraceBanner::BreakpointsResumed { count } => {
                        format!("{count} breakpoint stops resumed during tracing")
                    }
                    TraceBanner::Threw => "The terminal operation threw an exception.".into(),
                })
                .collect::<Vec<_>>();
            rows.extend(trace_rows(&steps, &records, &links, complete));
            (status, rows)
        }
        StreamTraceResult::Failed { detail } | StreamTraceResult::Cancelled { detail } => (detail, Vec::new()),
        StreamTraceResult::Unavailable { reason } => (format!("Trace unavailable. {reason:?}"), Vec::new()),
    }
}

impl Debugger {
    fn stream_stop(&self) -> Option<Stop> {
        let s = self.current().filter(|s| !s.running && s.frame == 0)?;
        let thread = s.thread?;
        if self.backend.host.debugger.jvm_frozen_threads(s.id).contains(&thread) {
            return None;
        }
        Some(Stop { session: s.id, epoch: s.epoch, thread, frame: s.frame()?.id })
    }

    pub(super) fn find_streams(&mut self, cx: &mut Context<Self>) {
        if self.streams.request.is_some() || !self.caps().stream_trace {
            return;
        }
        self.streams.found = None;
        let Some(stop) = self.stream_stop() else { return };
        let Some(frame) = self.current().and_then(|s| s.frame()).cloned() else { return };
        let task = self.backend.call_trusted(cx, move |host, window| async move {
            stream_trace::debug_stream_chains(&host, &window, stop.session, frame, true).await
        });
        cx.spawn(async move |this, cx| {
            let Ok(chains) = task.await else { return };
            this.update(cx, |d, cx| {
                if d.stream_stop() == Some(stop) {
                    d.streams.found = Some((stop, chains.into_iter().filter(|c| c.available).collect()));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn can_trace(&self) -> bool {
        self.streams.request.is_none()
            && self
                .streams
                .found
                .as_ref()
                .is_some_and(|(stop, chains)| !chains.is_empty() && Some(*stop) == self.stream_stop())
    }

    pub(super) fn choose_stream(&mut self, cx: &mut Context<Self>) {
        if !self.can_trace() {
            return;
        }
        self.streams.visible = true;
        self.streams.choosing = self.stream_stop();
        self.streams.rows = Rc::default();
        self.streams.title = "Trace Current Stream Chain".into();
        self.streams.status = "Choose a chain to run. Tracing resumes the program, executes side effects and can skip breakpoints. Parallel streams may run sequentially.".into();
        self.show_tab(DebugTab::Streams, cx);
    }

    fn trace_chain(&mut self, chain: StreamChainInfo, cx: &mut Context<Self>) {
        let Some(stop) = self.streams.choosing.filter(|s| Some(*s) == self.stream_stop()) else { return };
        if !self.can_trace() || !chain.available {
            return;
        }
        let Some(frame) = self.current().and_then(|s| s.frame()).cloned() else { return };
        let request = RequestId::next();
        self.streams.choosing = None;
        self.streams.title = chain_label(&chain);
        self.streams.status = "Arming…".into();
        self.streams.request = Some((stop.session, request));
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let task = self.backend.call_trusted(cx, move |host, window| async move {
            let progress = ops::Channel::new(move |event: TraceProgress| {
                tx.unbounded_send(event).ok();
            });
            let result = stream_trace::debug_stream_trace(
                &host,
                &window,
                stop.session,
                request,
                stop.thread,
                frame,
                chain.index,
                chain.range,
                progress,
            )
            .await?;
            Ok(view(result))
        });
        cx.spawn(async move |this, cx| {
            while let Some(progress) = rx.next().await {
                this.update(cx, |d, cx| {
                    if d.streams.request == Some((stop.session, request)) {
                        d.streams.status =
                            format!("{:?} · {} records · {} ms", progress.phase, progress.records, progress.elapsed_ms);
                        cx.notify();
                    }
                })
                .ok();
            }
            let result = task.await;
            this.update(cx, |d, cx| {
                if d.streams.request != Some((stop.session, request)) {
                    return;
                }
                d.streams.request = None;
                let (status, rows) = result.unwrap_or_else(|e| (e.message, Vec::new()));
                d.streams.status = status;
                d.streams.rows = Rc::new(rows);
                if d.active == Some(stop.session) {
                    d.show_tab(DebugTab::Streams, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn abort_stream(&mut self, cx: &mut Context<Self>) {
        let Some((session, request)) = self.streams.request else { return };
        let task = self.backend.call_trusted(cx, move |host, window| async move {
            stream_trace::debug_stream_trace_abort(&host, &window, session).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |d, cx| {
                if d.streams.request != Some((session, request)) {
                    return;
                }
                match result {
                    Ok(Some(AbortState::Stuck { holders })) => {
                        d.tell(Level::Info, format!("Operation blocked by suspended monitor owners. {holders:?}"), cx)
                    }
                    Ok(None) => d.backend.host.cancel_request(request),
                    Ok(Some(_)) => d.streams.status = "Ending trace…".into(),
                    Err(e) => d.fail(e.message, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl DebugPanel {
    pub(super) fn stream_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let debugger = self.debugger.read(cx);
        let state = &debugger.streams;
        let choosing = state.choosing.is_some();
        let current = choosing && debugger.can_trace() && state.choosing == debugger.stream_stop();
        let mut bar =
            div().flex().items_center().gap_1().px_2().child(div().truncate().flex_1().child(state.title.clone()));
        if let Some((_, request)) = state.request {
            bar = bar
                .child(Button::new("stream-cancel").small().label("Stop Recording").on_click(
                    cx.listener(move |this, _, _, cx| this.debugger.read(cx).backend.host.cancel_request(request)),
                ))
                .child(
                    Button::new("stream-abort")
                        .small()
                        .label("Abort Operation")
                        .on_click(cx.listener(|this, _, _, cx| this.debugger.update(cx, |d, cx| d.abort_stream(cx)))),
                );
        } else {
            bar = bar.child(Button::new("stream-close").small().label("Close").on_click(cx.listener(
                |this, _, _, cx| {
                    this.debugger.update(cx, |d, cx| {
                        d.streams = Streams::default();
                        cx.notify();
                    })
                },
            )));
        }
        let status = if choosing && !current {
            "Frame changed. Choose the stream again from the paused frame.".into()
        } else {
            state.status.clone()
        };
        let mut panel = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(bar)
            .child(div().px_2().py_1().when(choosing, |d| d.text_color(cx.theme().warning)).child(status));
        if current && let Some((_, chains)) = &state.found {
            let choices = chains.iter().cloned().map(|chain| {
                let debugger = self.debugger.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .child(Button::new(("trace-chain", chain.index as usize)).small().label("Trace").on_click({
                        let selected = chain.clone();
                        move |_, _, cx| debugger.update(cx, |d, cx| d.trace_chain(selected.clone(), cx))
                    }))
                    .child(chain_label(&chain))
            });
            panel = panel.child(div().id("stream-choices").flex_1().overflow_y_scroll().children(choices));
        } else if !state.rows.is_empty() {
            let rows = state.rows.clone();
            panel = panel.child(
                uniform_list(
                    "stream-records",
                    rows.len(),
                    cx.processor(move |_, range: Range<usize>, _, _| {
                        range.map(|i| div().h(px(23.)).px_2().truncate().child(rows[i].clone())).collect()
                    }),
                )
                .flex_1()
                .min_h_0(),
            );
        }
        panel.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn trace_links_preserve_filter_drops_and_map_values() {
        let steps = ["source", "filter", "map"].map(String::from);
        let records = [(0, 1), (0, 2), (1, 2), (2, 20)].map(|(step, n)| TraceRecordView {
            step,
            value: stream_trace::JvmValue::Primitive { type_name: "int".into(), text: n.to_string() },
        });
        let links = [None, None, Some(1), Some(2)].map(|parent| stream_trace::Link { parent, ambiguous: false });
        let rows = trace_rows(&steps, &records, &links, true);
        assert!(rows.iter().any(|r| r.trim() == "1 → filtered out"));
        assert!(rows.iter().any(|r| r.trim() == "2 → 2"));
        assert!(rows.iter().any(|r| r.trim() == "2 → 20"));
        assert!(!trace_rows(&steps, &records, &links, false).iter().any(|r| r.contains("filtered out")));
    }

    #[test]
    fn two_chains_on_a_line_have_distinct_source_labels() {
        let chain = |index, col| StreamChainInfo {
            index,
            range: ide_core::Range::point(Pos::new(8, col)),
            text: "list.stream().count()".into(),
            steps: vec![],
            terminal: "count".into(),
            available: true,
            reason: None,
        };
        assert_ne!(chain_label(&chain(0, 2)), chain_label(&chain(1, 27)));
    }
}
