use std::env;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

fn requested(automatic: bool, flag: Option<&OsStr>, arena_max: Option<&OsStr>, tunables: Option<&OsStr>) -> bool {
    flag.map_or(automatic, |f| f == OsStr::new("1"))
        && arena_max.is_none()
        && !tunables
            .is_some_and(|s| s.as_bytes().split(|&b| b == b':').any(|kv| kv.starts_with(b"glibc.malloc.arena_max=")))
}

pub(super) fn configure(automatic: bool) {
    if requested(
        automatic,
        env::var_os("KARYOFORGE_GPUI_LOW_MEMORY").as_deref(),
        env::var_os("MALLOC_ARENA_MAX").as_deref(),
        env::var_os("GLIBC_TUNABLES").as_deref(),
    ) {
        // SAFETY: set a positive limit before starting workers. Unlike MALLOC_ARENA_MAX,
        // this setting does not propagate across exec to terminals, tools or language servers.
        if unsafe { libc::mallopt(libc::M_ARENA_MAX, 2) } == 0 {
            tracing::warn!("glibc declined the client arena limit");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_opt_in_outside_small_guests() {
        for flag in [None, Some("0"), Some("true"), Some("")] {
            assert!(!requested(false, flag.map(OsStr::new), None, None));
        }
        assert!(requested(false, Some(OsStr::new("1")), None, None));
    }

    #[test]
    fn explicit_allocator_limits_take_priority() {
        assert!(requested(true, None, None, None));
        assert!(!requested(true, Some(OsStr::new("0")), None, None));
        assert!(!requested(true, None, Some(OsStr::new("8")), None));
        let on = Some(OsStr::new("1"));
        assert!(!requested(true, on, Some(OsStr::new("8")), None));
        let custom = OsStr::from_bytes(b"other=\xff:glibc.malloc.arena_max=8:glibc.malloc.trim_threshold=0");
        assert!(!requested(true, on, None, Some(custom)));
        assert!(requested(true, on, None, Some(OsStr::new("glibc.malloc.arena_test=3"))));
    }
}
