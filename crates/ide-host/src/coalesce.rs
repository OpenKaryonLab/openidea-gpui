//! Coalescing of diagnostics on their way to a window.
//!
//! `Diagnostics` replace all that a producer said of a file, so only the latest per
//! `(path, source)` matters and it can wait: for the frame to end, and for a server's client to
//! have room in its outbound queue, which disconnects a client it overflows. Every other event
//! is a step of a sequence and goes at once.

use ide_core::{IdeEvent, IpcPath, SharedSink};
use parking_lot::Mutex;
use std::collections::hash_map::Entry;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::runtime::Handle;

const COALESCE_WINDOW: Duration = Duration::from_millis(16);

/// Whether the receiver has room for diagnostics.
pub(crate) type Room = Box<dyn Fn() -> bool + Send + Sync>;

/// Makes the receiver of a window, by the window's name.
type Receiver = Box<dyn Fn(&str) -> (SharedSink, Room) + Send + Sync>;

#[derive(Clone, PartialEq, Eq, Hash)]
struct DiagnosticKey {
    path: IpcPath,
    source: String,
}

#[derive(Default)]
struct Pending {
    order: VecDeque<DiagnosticKey>,
    events: HashMap<DiagnosticKey, IdeEvent>,
    scheduled: bool,
}

fn diagnostic_key(event: &IdeEvent) -> Option<DiagnosticKey> {
    let IdeEvent::Diagnostics { path, source, .. } = event else {
        return None;
    };
    Some(DiagnosticKey { path: path.clone(), source: source.clone() })
}

struct Coalescer {
    inner: SharedSink,
    room: Room,
    runtime: Handle,
    pending: Mutex<Pending>,
    /// Held while events go to `inner`, which is what keeps them in order.
    dispatch: Mutex<()>,
}

impl Coalescer {
    fn new(inner: SharedSink, room: Room, runtime: Handle) -> Arc<Self> {
        let (pending, dispatch) = Default::default();
        Arc::new(Self { inner, room, runtime, pending, dispatch })
    }

    fn emit(self: &Arc<Self>, event: IdeEvent) {
        let Some(key) = diagnostic_key(&event) else {
            let _dispatch = self.dispatch.lock();
            self.drain();
            self.inner.emit(event);
            return;
        };
        let mut state = self.pending.lock();
        let pending = &mut *state;
        match pending.events.entry(key) {
            Entry::Occupied(mut entry) => {
                entry.insert(event);
            }
            Entry::Vacant(entry) => {
                pending.order.push_back(entry.key().clone());
                entry.insert(event);
            }
        }
        if !std::mem::replace(&mut pending.scheduled, true) {
            let coalescer = self.clone();
            // The task owns the coalescer: what waits is delivered even after the sink is gone.
            self.runtime.spawn(async move {
                loop {
                    tokio::time::sleep(COALESCE_WINDOW).await;
                    if !coalescer.flush_window() {
                        return;
                    }
                }
            });
        }
    }

    /// Delivers what the room allows. Whether something still waits for another window.
    fn flush_window(&self) -> bool {
        let _dispatch = self.dispatch.lock();
        self.drain();
        // One lock for both: diagnostics arriving in between would be left without a task.
        let mut state = self.pending.lock();
        state.scheduled = !state.order.is_empty();
        state.scheduled
    }

    /// The caller holds `dispatch`.
    fn drain(&self) {
        // Only what waits now: a producer that keeps publishing must not hold up the other
        // events, which wait for `dispatch`.
        let waiting = self.pending.lock().order.len();
        for _ in 0..waiting {
            if !(self.room)() {
                break;
            }
            let event = {
                let mut state = self.pending.lock();
                let Some(key) = state.order.pop_front() else { break };
                state.events.remove(&key)
            };
            if let Some(event) = event {
                self.inner.emit(event);
            }
        }
    }
}

fn sink_of(coalescer: Arc<Coalescer>) -> SharedSink {
    Arc::new(move |event| coalescer.emit(event))
}

/// The window sinks of one server: diagnostics wait while the client has no room, and other
/// events do not.
///
/// One window name has one queue while something waits in it: a host asks for a window's sink
/// again (a project reopened, a one-off event), and a second queue could deliver older
/// diagnostics after newer ones.
pub struct WindowSinks {
    receiver: Receiver,
    runtime: Handle,
    live: Mutex<HashMap<String, Weak<Coalescer>>>,
}

impl WindowSinks {
    pub(crate) fn new(runtime: Handle, receiver: impl Fn(&str) -> (SharedSink, Room) + Send + Sync + 'static) -> Self {
        Self { receiver: Box::new(receiver), runtime, live: Mutex::default() }
    }

    pub fn sink(&self, window: &str) -> SharedSink {
        let mut live = self.live.lock();
        live.retain(|_, coalescer| coalescer.strong_count() > 0);
        let coalescer = live.get(window).and_then(Weak::upgrade).unwrap_or_else(|| {
            let (inner, room) = (self.receiver)(window);
            let coalescer = Coalescer::new(inner, room, self.runtime.clone());
            live.insert(window.to_owned(), Arc::downgrade(&coalescer));
            coalescer
        });
        sink_of(coalescer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::{Diagnostic, Pos, Range, Severity, TaskId};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Instant;

    type Events = Arc<Mutex<Vec<IdeEvent>>>;

    fn diagnostics(path: &str, source: &str, message: &str) -> IdeEvent {
        IdeEvent::Diagnostics {
            path: IpcPath::from(path),
            source: source.into(),
            items: vec![Diagnostic {
                range: Range::point(Pos::new(0, 0)),
                severity: Severity::Error,
                message: message.into(),
                source: None,
                code: None,
                unnecessary: false,
                deprecated: false,
                server: None,
            }],
        }
    }

    fn task(message: &str, done: bool) -> IdeEvent {
        IdeEvent::Task {
            id: TaskId(1),
            title: "Indexing".into(),
            message: Some(message.into()),
            fraction: Some(if done { 1.0 } else { 0.5 }),
            done,
            cancellable: !done,
        }
    }

    fn window_sinks_of(inner: SharedSink, room: impl Fn() -> bool + Send + Sync + 'static) -> WindowSinks {
        let room = Arc::new(room);
        WindowSinks::new(Handle::current(), move |_| {
            let room = room.clone();
            (inner.clone(), Box::new(move || room()) as Room)
        })
    }

    fn recording() -> (SharedSink, Events) {
        let events = Events::default();
        let saved = events.clone();
        (Arc::new(move |event| saved.lock().push(event)), events)
    }

    /// A server window whose client has room while the flag is set.
    fn gated() -> (WindowSinks, Arc<AtomicBool>, Events) {
        let (inner, events) = recording();
        let room = Arc::new(AtomicBool::new(false));
        let has_room = room.clone();
        (window_sinks_of(inner, move || has_room.load(Ordering::Relaxed)), room, events)
    }

    async fn wait_until(done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !done() {
            assert!(Instant::now() < deadline, "diagnostics did not arrive");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Several coalescing windows: time enough for what must not happen to happen.
    async fn settle() {
        tokio::time::sleep(COALESCE_WINDOW * 5).await;
    }

    fn messages(events: &Events) -> Vec<String> {
        events
            .lock()
            .iter()
            .map(|event| match event {
                IdeEvent::Diagnostics { items, .. } => items.first().map_or(String::new(), |d| d.message.clone()),
                _ => "other".into(),
            })
            .collect()
    }

    fn empty(path: &str) -> IdeEvent {
        IdeEvent::Diagnostics { path: IpcPath::from(path), source: "rust-analyzer".into(), items: Vec::new() }
    }

    #[tokio::test]
    async fn without_room_a_newer_diagnostic_replaces_the_waiting_one() {
        let (sinks, room, events) = gated();
        let sink = sinks.sink("main");
        sink.emit(diagnostics("/p/a.rs", "rust-analyzer", "old"));
        sink.emit(diagnostics("/p/a.rs", "rust-analyzer", "new"));
        settle().await;
        assert!(events.lock().is_empty());

        room.store(true, Ordering::Relaxed);
        wait_until(|| !events.lock().is_empty()).await;
        settle().await;
        assert_eq!(messages(&events), ["new"]);
    }

    #[tokio::test]
    async fn a_last_empty_diagnostic_arrives() {
        let (sinks, room, events) = gated();
        let sink = sinks.sink("main");
        for round in 0..9 {
            sink.emit(diagnostics("/p/a.rs", "rust-analyzer", &format!("round {round}")));
        }
        sink.emit(empty("/p/a.rs"));
        room.store(true, Ordering::Relaxed);
        wait_until(|| !events.lock().is_empty()).await;
        settle().await;
        assert!(matches!(&events.lock()[..], [IdeEvent::Diagnostics { items, .. }] if items.is_empty()));
    }

    #[tokio::test]
    async fn another_event_does_not_wait_for_room() {
        let (sinks, room, events) = gated();
        let sink = sinks.sink("main");
        sink.emit(diagnostics("/p/a.rs", "rust-analyzer", "waits"));
        sink.emit(task("done", true));
        assert_eq!(messages(&events), ["other"]);

        room.store(true, Ordering::Relaxed);
        wait_until(|| events.lock().len() == 2).await;
        assert_eq!(messages(&events), ["other", "waits"]);
    }

    #[tokio::test]
    async fn room_running_out_leaves_the_rest_for_later() {
        let (inner, events) = recording();
        let free = Arc::new(AtomicUsize::new(2));
        let budget = free.clone();
        let inner: SharedSink = Arc::new(move |event| {
            budget.fetch_sub(1, Ordering::Relaxed);
            inner.emit(event);
        });
        let left = free.clone();
        let sinks = window_sinks_of(inner, move || left.load(Ordering::Relaxed) > 0);
        let sink = sinks.sink("main");
        for index in 0..5 {
            sink.emit(diagnostics(&format!("/p/{index}.rs"), "rust-analyzer", &index.to_string()));
        }
        wait_until(|| events.lock().len() == 2).await;
        settle().await;
        assert_eq!(messages(&events), ["0", "1"]);

        free.store(10, Ordering::Relaxed);
        wait_until(|| events.lock().len() >= 5).await;
        settle().await;
        assert_eq!(messages(&events), ["0", "1", "2", "3", "4"]);
    }

    #[tokio::test]
    async fn two_sinks_of_a_window_never_deliver_older_diagnostics_last() {
        let (sinks, room, events) = gated();
        let first = sinks.sink("main");
        first.emit(diagnostics("/p/a.rs", "rust-analyzer", "old"));
        let second = sinks.sink("main");
        second.emit(diagnostics("/p/a.rs", "rust-analyzer", "new"));
        room.store(true, Ordering::Relaxed);
        first.emit(task("done", true));
        settle().await;
        assert_eq!(messages(&events), ["new", "other"]);
    }

    #[tokio::test]
    async fn waiting_diagnostics_outlive_their_sink() {
        let (sinks, room, events) = gated();
        sinks.sink("main").emit(diagnostics("/p/a.rs", "rust-analyzer", "kept"));
        settle().await;
        room.store(true, Ordering::Relaxed);
        drop(sinks);
        wait_until(|| !events.lock().is_empty()).await;
        assert_eq!(messages(&events), ["kept"]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_producers_end_with_the_latest_of_every_file() {
        const THREADS: usize = 4;
        const KEYS: usize = 50;
        const PUBLICATIONS: usize = 1_000;
        let (inner, events) = recording();
        let asked = AtomicUsize::new(0);
        let sinks = Arc::new(window_sinks_of(inner, move || asked.fetch_add(1, Ordering::Relaxed) % 7 != 6));
        std::thread::scope(|scope| {
            for thread in 0..THREADS {
                let sink = sinks.sink("main");
                scope.spawn(move || {
                    for number in 0..PUBLICATIONS {
                        let path = format!("/p/{thread}-{}.rs", number % KEYS);
                        sink.emit(diagnostics(&path, "rust-analyzer", &number.to_string()));
                        if number % 13 == 0 {
                            sink.emit(task("indexing", false));
                        }
                    }
                });
            }
        });

        let latest = || {
            let mut latest = HashMap::<IpcPath, usize>::new();
            for event in events.lock().iter() {
                if let IdeEvent::Diagnostics { path, items, .. } = event {
                    let number = items[0].message.parse().unwrap();
                    let previous = latest.insert(path.clone(), number);
                    assert!(previous.is_none_or(|p| p <= number), "{path:?} went back from {previous:?}");
                }
            }
            latest
        };
        wait_until(|| {
            let latest = latest();
            latest.len() == THREADS * KEYS && latest.values().all(|n| *n >= PUBLICATIONS - KEYS)
        })
        .await;
    }
}
