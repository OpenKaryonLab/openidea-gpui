//! How long the app took to start, in one line of the log once the first window has painted (`RUST_LOG=info`).

use std::sync::Mutex;
use std::time::{Duration, Instant};

struct Timing {
    start: Instant,
    steps: Vec<(&'static str, Duration)>,
}

static TIMING: Mutex<Option<Timing>> = Mutex::new(None);

pub fn begin() {
    *TIMING.lock().unwrap_or_else(|e| e.into_inner()) = Some(Timing { start: Instant::now(), steps: Vec::new() });
}

/// `step` of the start is over.
pub fn mark(step: &'static str) {
    if let Some(t) = TIMING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        t.steps.push((step, t.start.elapsed()));
    }
}

/// The first frame is painted: the start is over, and what comes later is not logged. Returns the line it logged.
pub fn painted() -> Option<String> {
    mark("first frame");
    let line = line(&TIMING.lock().unwrap_or_else(|e| e.into_inner()).take()?.steps);
    tracing::info!("startup: {line}");
    Some(line)
}

fn line(steps: &[(&str, Duration)]) -> String {
    steps.iter().map(|(step, at)| format!("{step} {} ms", at.as_millis())).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn the_start_is_logged_once_with_its_steps_in_order() {
        assert_eq!(painted(), None, "nothing was measured");
        begin();
        mark("backend");
        let line = painted().unwrap();
        let steps: Vec<_> = line.split(", ").map(|s| s.split(" ms").next().unwrap()).collect();
        assert!(steps[0].starts_with("backend ") && steps[1].starts_with("first frame "), "{line}");
        assert_eq!(painted(), None, "a second window logs nothing");
        assert_eq!(super::line(&[("a", Duration::from_millis(12))]), "a 12 ms");
    }
}
