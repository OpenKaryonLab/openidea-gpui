//! The Debug window's Memory and Disassembly tabs for native sessions: what they show and the text of their rows.

use ide_core::DebugSessionId;
use ide_dap::{Instruction, MemoryBlock};

/// Bytes a Memory tab page shows.
pub const PAGE: u32 = 256;
/// Bytes on a row of the Memory tab.
pub const ROW: usize = 16;
/// Instructions a Disassembly read asks for, and how many of them before the pc.
pub const INSTRUCTIONS: u32 = 48;
pub const BEFORE: u32 = 8;

/// The Memory tab: an address (or what it came from) and the page read there.
#[derive(Default)]
pub struct MemoryView {
    /// The memory reference read from (`0x7ffd…`).
    pub address: Option<String>,
    /// What the address belongs to: a variable's path (`bytes`), or the text typed in the address field.
    pub label: String,
    /// Bytes from `address` to the first byte shown (Previous/Next page).
    pub offset: i64,
    pub block: Option<MemoryBlock>,
    pub error: Option<String>,
    /// The tab follows the variable selected in Variables, until an address is typed.
    pub follow: bool,
}

/// The Disassembly tab: instructions around the selected frame's pc.
#[derive(Default)]
pub struct DisassemblyView {
    /// The session the rows were read from.
    pub session: Option<DebugSessionId>,
    pub pc: Option<String>,
    pub rows: Vec<Instruction>,
    pub error: Option<String>,
}

impl DisassemblyView {
    /// The row of the pc, when the rows hold it.
    pub fn pc_row(&self) -> Option<usize> {
        let pc = address_value(self.pc.as_deref()?)?;
        self.rows.iter().position(|i| address_value(&i.address) == Some(pc))
    }
}

/// `0x7FFF_FFFF_AAD8`, `0x7fffffffaad8` or `140737488333528` as a number; anything else is not an address.
pub fn address_value(text: &str) -> Option<u128> {
    let text = text.trim().replace('_', "");
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) if !hex.is_empty() => u128::from_str_radix(hex, 16).ok(),
        Some(_) => None,
        None if !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) => text.parse().ok(),
        None => None,
    }
}

/// An address as a memory reference: `0x` and upper-case hex digits, as lldb-dap writes them.
pub fn reference(value: u128) -> String {
    format!("0x{value:X}")
}

/// Where a pointer points, from the value Variables shows: a raw pointer or a `Box` (`0x00007fffffffaa14`), also
/// with lldb's string after it (`0x000055555555a9f0 "hello"`).
pub fn pointee(value: &str, type_name: Option<&str>) -> Option<u128> {
    let first = value.split_whitespace().next()?;
    let pointer = type_name.is_some_and(|t| t.trim_end().ends_with('*')) || first.starts_with("0x");
    if !pointer {
        return None;
    }
    address_value(first).filter(|a| *a != 0)
}

/// A value whose bytes are its items: a slice, a `Vec`, an array, a `String`. Its first item's address is where they
/// start (the variable's own address holds the pointer and the length).
pub fn is_sequence(value: &str, type_name: Option<&str>) -> bool {
    let t = type_name.unwrap_or("").trim();
    value.starts_with("size=")
        || t.starts_with("&[")
        || t.starts_with("&mut [")
        || t.starts_with('[')
        || t.starts_with("ref$<slice2$<")
        || t.starts_with("ref_mut$<slice2$<")
        || t.starts_with("alloc::vec::Vec<")
        || t.starts_with("Vec<")
}

/// The rows of a page: address, the bytes in hex (`??` where unreadable) and as text (`.` for what is not printable).
pub fn rows(block: &MemoryBlock) -> Vec<(String, String, String)> {
    let start = address_value(&block.address).unwrap_or(0);
    let readable = block.data.len();
    let total = readable + block.unreadable_bytes as usize;
    (0..total.div_ceil(ROW))
        .map(|r| {
            let at = r * ROW;
            let end = (at + ROW).min(total);
            let mut hex = Vec::with_capacity(ROW);
            let mut text = String::with_capacity(ROW);
            for i in at..end {
                match block.data.get(i) {
                    Some(b) => {
                        hex.push(format!("{b:02X}"));
                        text.push(if b.is_ascii_graphic() || *b == b' ' { *b as char } else { '.' });
                    }
                    None => {
                        hex.push("??".into());
                        text.push(' ');
                    }
                }
            }
            (format!("{:016X}", start + at as u128), hex.join(" "), text)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_pointers() {
        assert_eq!(address_value("0x7FFFFFFFAAD8"), Some(0x7FFF_FFFF_AAD8));
        assert_eq!(address_value("0x7fff_ffff_aad8"), Some(0x7FFF_FFFF_AAD8));
        assert_eq!(address_value("140737488333528"), Some(140737488333528));
        assert_eq!(address_value("bytes"), None);
        assert_eq!(address_value("0x"), None);
        assert_eq!(reference(0x5555_5555_A9F0), "0x55555555A9F0");
        assert_eq!(pointee("0x00007fffffffaa14", Some("unsigned int *")), Some(0x7FFF_FFFF_AA14));
        assert_eq!(pointee("0x000055555555a9f0 \"hello\"", Some("unsigned char *")), Some(0x5555_5555_A9F0));
        assert_eq!(pointee("287454020", Some("unsigned int")), None);
        assert_eq!(pointee("0x0000000000000000", Some("int *")), None, "null");
        assert!(is_sequence("size=12", Some("&[u8]")));
        assert!(is_sequence("{...}", Some("ref$<slice2$<u8> >")));
        assert!(is_sequence("{...}", Some("alloc::vec::Vec<i32,alloc::alloc::Global>")));
        assert!(!is_sequence("0x00007fffffffaa14", Some("unsigned int *")));
    }

    #[test]
    fn a_page_reads_as_hex_and_text_rows() {
        let mut data = b"hello memory".to_vec();
        data.extend([0, 1, 0x7f, 0xff, 0x41]);
        let block = MemoryBlock { address: "0x55555555A9F0".into(), data, unreadable_bytes: 3 };
        let rows = rows(&block);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "000055555555A9F0");
        assert_eq!(rows[0].1, "68 65 6C 6C 6F 20 6D 65 6D 6F 72 79 00 01 7F FF");
        assert_eq!(rows[0].2, "hello memory....");
        assert_eq!(rows[1], ("000055555555AA00".to_owned(), "41 ?? ?? ??".to_owned(), "A   ".to_owned()));
    }

    #[test]
    fn the_pc_row_matches_whatever_case_the_addresses_use() {
        let at = |a: &str| Instruction { address: a.into(), instruction: "nop".into(), bytes: None, symbol: None };
        let view = DisassemblyView {
            session: None,
            pc: Some("0x5555555698ce".into()),
            rows: vec![at("0x5555555698C0"), at("0x5555555698CE")],
            error: None,
        };
        assert_eq!(view.pc_row(), Some(1));
    }
}
