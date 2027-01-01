//! Optional frame boundary events and inclusive timings. Only enable for diagnostic runs.
use std::{cell::RefCell, io::Write, sync::LazyLock, time::Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Counts,
    Details,
    Summary,
}

static MODE: LazyLock<Mode> = LazyLock::new(|| match std::env::var_os("KARYOFORGE_TRACE_FRAME") {
    None => Mode::Off,
    Some(v) if v == "counts" => Mode::Counts,
    Some(v) if v == "summary" => Mode::Summary,
    Some(_) => Mode::Details,
});

struct Total {
    name: &'static str,
    count: u64,
    wall: u128,
    cpu: Option<u64>,
}

#[derive(Default)]
struct Summary {
    totals: Vec<Total>,
    line: Vec<u8>,
}

impl Summary {
    fn add(&mut self, name: &'static str, wall: u128, cpu: Option<u64>) {
        if let Some(t) = self.totals.iter_mut().find(|t| t.name == name) {
            t.count += 1;
            t.wall += wall;
            t.cpu = t.cpu.zip(cpu).map(|(a, b)| a.saturating_add(b));
        } else {
            self.totals.push(Total { name, count: 1, wall, cpu });
        }
    }

    fn flush(&mut self, mut out: impl Write) {
        self.line.clear();
        self.line.extend_from_slice(b"kf-frame");
        for t in self.totals.drain(..) {
            let cpu = t.cpu.map_or(-1, i128::from);
            let _ = write!(self.line, " {}={},{},{}", t.name, t.count, t.wall, cpu);
        }
        self.line.push(b'\n');
        let _ = out.write_all(&self.line);
    }
}

thread_local! {
    static TOTALS: RefCell<Summary> = RefCell::default();
}

/// Time spent on the current thread. Worker costs need process-level sampling.
#[cfg(target_os = "linux")]
fn thread_ns() -> Option<u64> {
    let mut stamp = std::mem::MaybeUninit::uninit();
    // SAFETY: the output is valid for one timespec and only read on success.
    unsafe {
        if libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, stamp.as_mut_ptr()) != 0 {
            return None;
        }
        let stamp = stamp.assume_init();
        Some(stamp.tv_sec as u64 * 1_000_000_000 + stamp.tv_nsec as u64)
    }
}

#[cfg(not(target_os = "linux"))]
fn thread_ns() -> Option<u64> {
    None
}

/// Records inclusive elapsed and thread CPU times when dropped.
#[must_use]
pub struct Stage(&'static str, Instant, Option<u64>);

impl Drop for Stage {
    fn drop(&mut self) {
        let wall = self.1.elapsed().as_nanos();
        let cpu = self.2.zip(thread_ns()).map(|(a, b)| b.saturating_sub(a));
        if *MODE == Mode::Summary {
            TOTALS.with_borrow_mut(|totals| {
                totals.add(self.0, wall, cpu);
                if self.0 == "platform" {
                    totals.flush(std::io::stderr().lock());
                }
            });
        } else {
            let cpu = cpu.map_or(-1, i128::from);
            let _ = writeln!(std::io::stderr().lock(), "kf-stage {} {wall} {cpu}", self.0);
        }
    }
}

/// Return a guard only if frame tracing was requested at startup.
#[inline]
pub fn stage(name: &'static str) -> Option<Stage> {
    let mode = *MODE;
    if mode == Mode::Off {
        return None;
    }
    if mode == Mode::Counts {
        if let Some(line) = count_line(name) {
            let _ = std::io::stderr().lock().write_all(line);
        }
        return None;
    }
    Some(Stage(name, Instant::now(), thread_ns()))
}

fn count_line(name: &str) -> Option<&'static [u8]> {
    match name {
        "draw" => Some(b"kf-count draw\n"),
        "present" => Some(b"kf-count present\n"),
        _ => None,
    }
}

// The detailed trace times every stateful view, including nested layout work.
#[inline]
pub(crate) fn view(name: &'static str) -> Option<Stage> {
    (*MODE == Mode::Details).then(|| Stage(name, Instant::now(), thread_ns()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_records_only_draw_and_present_attempts() {
        let out: Vec<_> = ["input", "draw", "paint", "present", "platform", "draw", "finish"]
            .into_iter()
            .filter_map(count_line)
            .flatten()
            .copied()
            .collect();
        assert_eq!(out, b"kf-count draw\nkf-count present\nkf-count draw\n");
    }

    #[test]
    fn count_mode_skips_nested_stage_and_view_names() {
        for name in ["request", "syntax", "input", "submit", "SampleEditor", "arbitrary-view"] {
            assert!(count_line(name).is_none());
        }
    }

    #[test]
    fn totals_reset_on_present_and_propagate_missing_cpu_samples() {
        let mut totals = Summary::default();
        let mut out = Vec::new();
        totals.add("paint", 7, Some(4));
        totals.add("filter", 2, None);
        totals.add("paint", 5, Some(3));
        totals.add("filter", 4, Some(3));
        totals.flush(&mut out);
        totals.add("paint", 3, Some(2));
        totals.flush(&mut out);
        assert_eq!(out, b"kf-frame paint=2,12,7 filter=2,6,-1\nkf-frame paint=1,3,2\n");
    }
}
