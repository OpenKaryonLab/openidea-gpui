//! SIGTERM and SIGHUP end the app the way quitting does: children are stopped first.

use std::io::Read as _;
use std::os::fd::{FromRawFd as _, RawFd};
use std::sync::atomic::{AtomicI32, Ordering};

static WRITE_END: AtomicI32 = AtomicI32::new(-1);

extern "C" fn on_signal(_: libc::c_int) {
    let fd: RawFd = WRITE_END.load(Ordering::Relaxed);
    // Only async-signal-safe work here: wake the thread that does the real work.
    unsafe { libc::write(fd, [1u8].as_ptr().cast(), 1) };
}

/// Runs `then` once on a thread when SIGTERM or SIGHUP arrives; the default action (dying with
/// every child left behind) no longer applies. A second signal ends the process at once.
pub fn on_terminate(then: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    WRITE_END.store(fds[1], Ordering::Relaxed);
    let mut read_end = unsafe { std::fs::File::from_raw_fd(fds[0]) };
    std::thread::Builder::new().name("terminate".into()).spawn(move || {
        let mut byte = [0u8; 1];
        let mut then = Some(then);
        while read_end.read_exact(&mut byte).is_ok() {
            match then.take() {
                Some(then) => {
                    std::thread::Builder::new().name("terminate-run".into()).spawn(then).ok();
                }
                None => unsafe { libc::_exit(143) },
            }
        }
    })?;
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        unsafe { libc::signal(signal, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t) };
    }
    Ok(())
}
