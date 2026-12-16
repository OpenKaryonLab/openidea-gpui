//! The LSP Console's record of one server's client requests: method, time and outcome only.
//! Parameters, results, error messages, `$/logTrace` text and paths never enter it.

use ide_jsonrpc::RpcError;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::VecDeque;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_ROWS: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Running,
    Ok,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TraceRow {
    pub seq: u32,
    pub method: String,
    /// Milliseconds since the Unix epoch.
    pub started: f64,
    pub duration_ms: Option<u32>,
    pub outcome: Outcome,
    /// A server error code, or one of `timeout`, `closed`, `protocol`.
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TraceCounts {
    pub ok: u32,
    pub cancelled: u32,
    pub failed: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LspTrace {
    pub enabled: bool,
    pub rows: Vec<TraceRow>,
    pub counts: TraceCounts,
    pub log_traces: u32,
}

#[derive(Default)]
struct Inner {
    epoch: u64,
    seq: u32,
    rows: VecDeque<TraceRow>,
    counts: TraceCounts,
    log_traces: u32,
}

#[derive(Default)]
pub struct Trace {
    on: AtomicBool,
    inner: Mutex<Inner>,
}

impl Trace {
    pub fn enabled(&self) -> bool {
        self.on.load(Ordering::Acquire)
    }

    /// Turning it off drops the rows still running; finished ones stay.
    /// Returns whether the setting changed; asking for what is already set changes nothing.
    pub fn set_enabled(&self, enabled: bool) -> bool {
        let mut inner = self.inner.lock();
        if self.enabled() == enabled {
            return false;
        }
        inner.epoch += 1;
        inner.rows.retain(|r| r.outcome != Outcome::Running);
        self.on.store(enabled, Ordering::Release);
        true
    }

    pub fn clear(&self) {
        let mut inner = self.inner.lock();
        let epoch = inner.epoch + 1;
        *inner = Inner { epoch, ..Inner::default() };
    }

    pub fn snapshot(&self) -> LspTrace {
        let inner = self.inner.lock();
        LspTrace {
            enabled: self.enabled(),
            rows: inner.rows.iter().cloned().collect(),
            counts: inner.counts,
            log_traces: inner.log_traces,
        }
    }

    /// A `$/logTrace` arrived; only the fact is kept.
    pub fn log_trace(&self) {
        if self.enabled() {
            let mut inner = self.inner.lock();
            inner.log_traces = inner.log_traces.saturating_add(1);
        }
    }

    /// Records a request as sent. Inert, and allocation-free, while tracing is off.
    pub fn begin(&self, method: &str) -> Guard<'_> {
        if !self.enabled() {
            return Guard { live: None };
        }
        let mut inner = self.inner.lock();
        if !self.enabled() {
            return Guard { live: None };
        }
        inner.seq = inner.seq.wrapping_add(1);
        let seq = inner.seq;
        if inner.rows.len() >= MAX_ROWS {
            // A stalled request stays visible: the oldest finished row goes first.
            let at = inner.rows.iter().position(|r| r.outcome != Outcome::Running).unwrap_or(0);
            inner.rows.remove(at);
        }
        let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0., |d| d.as_millis() as f64);
        inner.rows.push_back(TraceRow {
            seq,
            method: method.to_owned(),
            started,
            duration_ms: None,
            outcome: Outcome::Running,
            detail: None,
        });
        let live =
            Live { trace: self, epoch: inner.epoch, seq, start: Instant::now(), end: (Outcome::Cancelled, None) };
        Guard { live: Some(live) }
    }

    /// `tokio::time::timeout(timeout, fut)`, recorded.
    pub async fn timed<T>(
        &self,
        method: &str,
        timeout: Duration,
        fut: impl Future<Output = Result<T, RpcError>>,
    ) -> Result<Result<T, RpcError>, tokio::time::error::Elapsed> {
        self.timed_if(true, method, timeout, fut).await
    }

    /// [`Self::timed`] that leaves no row when `traced` is false: a request whose token was cancelled
    /// before it was sent never reached the server.
    pub async fn timed_if<T>(
        &self,
        traced: bool,
        method: &str,
        timeout: Duration,
        fut: impl Future<Output = Result<T, RpcError>>,
    ) -> Result<Result<T, RpcError>, tokio::time::error::Elapsed> {
        if !traced {
            return tokio::time::timeout(timeout, fut).await;
        }
        let mut guard = self.begin(method);
        let result = tokio::time::timeout(timeout, fut).await;
        match &result {
            Ok(r) => guard.finish(r),
            Err(_) => guard.end(Outcome::Failed, Some("timeout".into())),
        }
        result
    }

    /// `fut`, recorded; abandoned by the caller's own timeout, it counts as a timeout.
    pub async fn run_or_timeout<T>(
        &self,
        method: &str,
        fut: impl Future<Output = Result<T, RpcError>>,
    ) -> Result<T, RpcError> {
        let mut guard = self.begin(method);
        guard.end(Outcome::Failed, Some("timeout".into()));
        let result = fut.await;
        guard.finish(&result);
        result
    }

    /// `fut`, recorded.
    pub async fn run<T>(&self, method: &str, fut: impl Future<Output = Result<T, RpcError>>) -> Result<T, RpcError> {
        let mut guard = self.begin(method);
        let result = fut.await;
        guard.finish(&result);
        result
    }
}

struct Live<'a> {
    trace: &'a Trace,
    epoch: u64,
    seq: u32,
    start: Instant,
    end: (Outcome, Option<String>),
}

/// A request in flight; dropped without a result it counts as cancelled.
pub struct Guard<'a> {
    live: Option<Live<'a>>,
}

impl Guard<'_> {
    pub fn finish<T>(&mut self, result: &Result<T, RpcError>) {
        if self.live.is_none() {
            return;
        }
        let (outcome, detail) = match result {
            Ok(_) => (Outcome::Ok, None),
            // ContentModified, RequestCancelled, ServerCancelled
            Err(RpcError::Server { code: -32802..=-32800, .. }) => (Outcome::Cancelled, None),
            Err(RpcError::Server { code, .. }) => (Outcome::Failed, Some(code.to_string())),
            Err(RpcError::Cancelled) => (Outcome::Cancelled, None),
            Err(RpcError::Closed) => (Outcome::Failed, Some("closed".into())),
            Err(RpcError::Timeout) => (Outcome::Failed, Some("timeout".into())),
            Err(RpcError::Protocol(_)) => (Outcome::Failed, Some("protocol".into())),
        };
        self.end(outcome, detail);
    }

    pub(crate) fn end(&mut self, outcome: Outcome, detail: Option<String>) {
        if let Some(live) = &mut self.live {
            live.end = (outcome, detail);
        }
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let Some(live) = self.live.take() else { return };
        let mut inner = live.trace.inner.lock();
        if inner.epoch != live.epoch {
            return;
        }
        let (outcome, detail) = live.end;
        match outcome {
            Outcome::Ok => inner.counts.ok += 1,
            Outcome::Cancelled => inner.counts.cancelled += 1,
            _ => inner.counts.failed += 1,
        }
        // Rows are in `seq` order; one pushed out by the bound is no longer there.
        if let Some(row) = inner.rows.iter_mut().rev().find(|r| r.seq == live.seq) {
            row.outcome = outcome;
            row.detail = detail;
            row.duration_ms = Some(live.start.elapsed().as_millis().min(u32::MAX as u128) as u32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> Trace {
        let t = Trace::default();
        assert!(t.set_enabled(true));
        t
    }

    fn server_error(code: i64) -> Result<(), RpcError> {
        Err(RpcError::Server { code, message: "private".into(), data: None })
    }

    #[test]
    fn off_records_nothing() {
        let t = Trace::default();
        let mut g = t.begin("textDocument/hover");
        g.finish(&Ok::<_, RpcError>(()));
        drop(g);
        let s = t.snapshot();
        assert!(s.rows.is_empty() && s.counts.ok == 0);
    }

    #[test]
    fn outcomes_are_told_apart() {
        let t = on();
        for r in [
            Ok(()),
            server_error(-32801),
            server_error(-32800),
            server_error(-32802),
            Err(RpcError::Cancelled),
            server_error(-32603),
            Err(RpcError::Closed),
            Err(RpcError::Protocol("secret".into())),
        ] {
            t.begin("m").finish(&r);
        }
        drop(t.begin("dropped"));
        let s = t.snapshot();
        assert_eq!((s.counts.ok, s.counts.cancelled, s.counts.failed), (1, 5, 3));
        assert_eq!(s.rows.last().unwrap().outcome, Outcome::Cancelled);
        assert_eq!(s.rows[5].detail.as_deref(), Some("-32603"));
        assert_eq!(s.rows[7].detail.as_deref(), Some("protocol"));
        assert!(!serde_json::to_string(&s).unwrap().contains("private"));
    }

    #[test]
    fn the_row_bound_holds_and_keeps_a_running_request() {
        let t = on();
        let held = t.begin("first");
        for _ in 0..MAX_ROWS + 20 {
            t.begin("m").finish(&Ok::<_, RpcError>(()));
        }
        let s = t.snapshot();
        assert_eq!(s.rows.len(), MAX_ROWS);
        assert_eq!((s.rows[0].method.as_str(), s.rows[0].outcome), ("first", Outcome::Running));
        drop(held);
        assert_eq!(t.snapshot().counts.ok + t.snapshot().counts.cancelled, (MAX_ROWS + 21) as u32);
    }

    #[test]
    fn a_hung_shutdown_is_a_timeout() {
        let t = on();
        let mut fut = Box::pin(t.run_or_timeout("shutdown", std::future::pending::<Result<(), RpcError>>()));
        assert!(
            std::future::Future::poll(fut.as_mut(), &mut std::task::Context::from_waker(std::task::Waker::noop()))
                .is_pending()
        );
        drop(fut);
        let s = t.snapshot();
        assert_eq!((s.counts.failed, s.rows[0].detail.as_deref()), (1, Some("timeout")));
    }

    #[test]
    fn clear_and_off_make_a_running_request_change_nothing() {
        let t = on();
        let done = t.begin("done");
        let mut running = t.begin("running");
        t.clear();
        running.finish(&Ok::<_, RpcError>(()));
        drop(running);
        drop(done);
        assert!(t.snapshot().rows.is_empty());
        assert_eq!(t.snapshot().counts.ok + t.snapshot().counts.cancelled, 0);

        t.begin("finished").finish(&Ok::<_, RpcError>(()));
        let held = t.begin("held");
        assert!(t.set_enabled(false));
        assert!(!t.set_enabled(false), "no change, no epoch bump");
        drop(held);
        let s = t.snapshot();
        assert_eq!(s.rows.len(), 1);
        assert_eq!((s.counts.ok, s.counts.cancelled), (1, 0));
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_cancelled_before_it_was_sent_leaves_no_row() {
        let t = on();
        let r = t.timed_if(false, "m", Duration::from_secs(1), async { Ok::<_, RpcError>(()) }).await;
        assert!(r.is_ok());
        assert!(t.snapshot().rows.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_cancelled_before_it_was_sent_leaves_no_row() {
        let t = on();
        let r = t.timed_if(false, "m", Duration::from_secs(1), async { Ok::<_, RpcError>(()) }).await;
        assert!(r.is_ok());
        assert!(t.snapshot().rows.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_timeout_is_a_failure() {
        let t = on();
        let r = t.timed("slow", Duration::from_secs(1), std::future::pending::<Result<(), RpcError>>()).await;
        assert!(r.is_err());
        let s = t.snapshot();
        assert_eq!((s.counts.failed, s.rows[0].detail.as_deref()), (1, Some("timeout")));
    }
}
