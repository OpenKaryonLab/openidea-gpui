//! A program for a script of the tests on Windows, which runs no script as a program: runs `python3` with the script
//! next to this executable, named like it with `.py`, and its own arguments, and exits as that does. Built by
//! `common::python_program`, by `rustc` alone, so it has no crate to take the Windows calls from.
//! The script is in a job object that ends it, and what it started, once this program is gone, however it ended.

#[cfg(windows)]
mod job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct BasicLimits {
        per_process_user_time: i64,
        per_job_user_time: i64,
        flags: u32,
        minimum_working_set: usize,
        maximum_working_set: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io: [u64; 6],
        process_memory: usize,
        job_memory: usize,
        peak_process_memory: usize,
        peak_job_memory: usize,
    }

    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, size: u32) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
    }

    const EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const KILL_ON_JOB_CLOSE: u32 = 0x2000;

    /// A job that ends its processes when this process's last handle to it closes with the process.
    pub fn new() -> *mut c_void {
        // SAFETY: plain calls; the structure is sized as the API requires, and the handle stays open until exit.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if !job.is_null() {
                let mut limits: ExtendedLimits = std::mem::zeroed();
                limits.basic.flags = KILL_ON_JOB_CLOSE;
                SetInformationJobObject(
                    job,
                    EXTENDED_LIMIT_INFORMATION,
                    (&raw const limits).cast(),
                    size_of::<ExtendedLimits>() as u32,
                );
            }
            job
        }
    }

    pub fn adopt(job: *mut c_void, child: &std::process::Child) {
        // SAFETY: the child's handle is live.
        if !job.is_null() && unsafe { AssignProcessToJobObject(job, child.as_raw_handle()) } == 0 {
            eprintln!("could not put the script in a job: {}", std::io::Error::last_os_error());
        }
    }
}

fn main() {
    let script = std::env::current_exe().expect("the launcher's path").with_extension("py");
    #[cfg(windows)]
    let job = job::new();
    let mut command = std::process::Command::new("python3");
    command.arg(script).args(std::env::args_os().skip(1));
    match command.spawn() {
        Ok(mut child) => {
            #[cfg(windows)]
            job::adopt(job, &child);
            let status = child.wait();
            std::process::exit(status.ok().and_then(|s| s.code()).unwrap_or(1))
        }
        Err(error) => {
            eprintln!("could not run python3: {error}");
            std::process::exit(127)
        }
    }
}
