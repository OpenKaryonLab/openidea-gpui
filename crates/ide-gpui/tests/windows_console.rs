//! A release build on Windows is a GUI program, so no console window opens with the IDE; a debug build keeps its
//! console for the logs.
#![cfg(windows)]

/// The subsystem in the PE header of `exe`: 2 for a GUI program, 3 for a console one.
fn subsystem(exe: &std::path::Path) -> u16 {
    let bytes = std::fs::read(exe).unwrap();
    let pe = u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap()) as usize;
    assert_eq!(&bytes[pe..pe + 4], b"PE\0\0");
    // The optional header follows the signature and the 20-byte file header; its subsystem is at 68.
    let at = pe + 4 + 20 + 68;
    u16::from_le_bytes(bytes[at..at + 2].try_into().unwrap())
}

#[test]
fn a_release_build_opens_no_console_window() {
    let expected = if cfg!(debug_assertions) { 3 } else { 2 };
    assert_eq!(subsystem(env!("CARGO_BIN_EXE_openidea-gpui").as_ref()), expected);
}
