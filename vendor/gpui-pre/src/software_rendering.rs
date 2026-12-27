//! Per-process defaults selected by the desktop client before creating the first window.
use std::ffi::OsStr;
use std::sync::OnceLock;

static ENABLED: OnceLock<bool> = OnceLock::new();

pub fn configure(enabled: bool) {
    let _ = ENABLED.set(enabled);
}

fn requested(default: bool, value: Option<&OsStr>, full: bool) -> bool {
    !full && value.map_or(default, |v| v == "1")
}

fn enabled(key: &str) -> bool {
    requested(
        ENABLED.get().copied().unwrap_or(false),
        std::env::var_os(key).as_deref(),
        std::env::var_os("KARYOFORGE_FULL_REDRAW").is_some(),
    )
}

pub fn scroll_copy() -> bool {
    enabled("KARYOFORGE_SCROLL_COPY")
}

pub fn direct_x11() -> bool {
    enabled("KARYOFORGE_X11_DIRTY")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_are_independent_and_full_redraw_wins() {
        assert!(requested(true, None, false));
        assert!(!requested(false, None, false));
        assert!(!requested(true, Some(OsStr::new("0")), false));
        assert!(!requested(true, Some(OsStr::new("invalid")), false));
        assert!(requested(false, Some(OsStr::new("1")), false));
        assert!(!requested(true, Some(OsStr::new("1")), true));
    }
}
