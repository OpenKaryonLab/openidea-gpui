//! Optional, inclusive stage timings. Only enable for diagnostic runs.
use std::{sync::LazyLock, time::Instant};

static ENABLED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("KARYOFORGE_TRACE_FRAME").is_some());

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

/// Emits a single timing record when dropped.
#[must_use]
pub struct Stage(&'static str, Instant, Option<u64>);

impl Drop for Stage {
    fn drop(&mut self) {
        use std::io::Write;
        let wall = self.1.elapsed().as_nanos();
        let cpu = self.2.zip(thread_ns()).map_or(-1, |(a, b)| b.saturating_sub(a) as i64);
        let _ = writeln!(std::io::stderr().lock(), "kf-stage {} {wall} {cpu}", self.0);
    }
}

/// Return a guard only if frame tracing was requested at startup.
#[inline]
pub fn stage(name: &'static str) -> Option<Stage> {
    ENABLED.then(|| Stage(name, Instant::now(), thread_ns()))
}
