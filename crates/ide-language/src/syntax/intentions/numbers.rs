//! IDEA's number intentions for Java, JavaScript and TypeScript: write the integer literal at the caret in another
//! base, and add or remove the underscores between digit groups.

use super::{Ask, Intention};

struct Integer<'a> {
    radix: u32,
    prefix: &'a str,
    /// Without underscores.
    digits: String,
    /// `L` of a Java long, `n` of a BigInt.
    suffix: &'a str,
}

fn parse<'a>(text: &'a str, java: bool) -> Option<Integer<'a>> {
    let bytes = text.as_bytes();
    let prefix = match bytes {
        [b'0', b'x' | b'X' | b'b' | b'B' | b'o' | b'O', ..] => 2,
        // `017` is octal in Java; in JavaScript it is a legacy form that takes no underscores.
        [b'0', b'0'..=b'9' | b'_', ..] if java => 1,
        [b'0', b'0'..=b'9' | b'_', ..] => return None,
        _ => 0,
    };
    let (prefix, rest) = text.split_at(prefix);
    let radix = match prefix.as_bytes().get(1).map(u8::to_ascii_lowercase) {
        Some(b'x') => 16,
        Some(b'b') => 2,
        Some(_) => 8,
        None if prefix.is_empty() => 10,
        None => 8,
    };
    let (body, suffix) = rest.split_at(rest.len() - usize::from(rest.ends_with(['l', 'L', 'n'])));
    let digits = body.replace('_', "");
    (!digits.is_empty() && digits.chars().all(|c| c.is_digit(radix))).then_some(Integer {
        radix,
        prefix,
        digits,
        suffix,
    })
}

/// `1234567` as `1_234_567`; hexadecimal and binary digits go in fours.
fn grouped(digits: &str, radix: u32) -> String {
    let size = if matches!(radix, 2 | 16) { 4 } else { 3 };
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(size) {
            out.push('_');
        }
        out.push(c);
    }
    out
}

/// `digits` of base `from` in base `to`: long division on the digits, as a BigInt has no upper limit.
fn rebased(digits: &str, from: u32, to: u32) -> String {
    let mut number: Vec<u32> = digits.chars().filter_map(|c| c.to_digit(from)).collect();
    let mut out = Vec::new();
    while !number.is_empty() {
        let mut rest = 0;
        let mut quotient = Vec::with_capacity(number.len());
        for digit in number {
            let value = rest * from + digit;
            rest = value % to;
            if !quotient.is_empty() || value / to > 0 {
                quotient.push(value / to);
            }
        }
        out.extend(char::from_digit(rest, to));
        number = quotient;
    }
    out.iter().rev().collect()
}

/// `text` in base `radix`, or `None` when it isn't an integer or can't be written that way.
fn converted(text: &str, radix: u32, java: bool) -> Option<String> {
    let literal = parse(text, java)?;
    // Zero reads the same in every base.
    if literal.radix == radix || literal.digits.bytes().all(|b| b == b'0') {
        return None;
    }
    if java {
        let value = u128::from_str_radix(&literal.digits, literal.radix).ok()?;
        let sign = 1u128 << if literal.suffix.is_empty() { 31 } else { 63 };
        // A decimal literal has no sign bit: `0xFFFFFFFF` is -1. `2147483648` is only valid after a minus.
        if value >= sign * 2 || (radix == 10 && value >= sign) || (literal.radix == 10 && value > sign) {
            return None;
        }
    }
    let digits = rebased(&literal.digits, literal.radix, radix);
    let prefix = match radix {
        2 => "0b",
        8 if java => "0",
        8 => "0o",
        16 => "0x",
        _ => "",
    };
    let digits = if text.contains('_') { grouped(&digits, radix) } else { digits };
    Some(format!("{prefix}{digits}{}", literal.suffix))
}

/// `text` with underscores between its digit groups, or `None` when it has no group to split off.
fn with_underscores(text: &str, java: bool) -> Option<String> {
    let out = match parse(text, java) {
        Some(i) => format!("{}{}{}", i.prefix, grouped(&i.digits, i.radix), i.suffix),
        None => {
            let digits = |t: &str| t.len() - t.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let (whole, rest) = text.split_at(digits(text));
            if whole.len() > 1 && whole.starts_with('0') {
                return None;
            }
            let (fraction, rest) = match rest.strip_prefix('.') {
                Some(after) => rest.split_at(1 + digits(after)),
                None => ("", rest),
            };
            if whole.is_empty() && fraction.len() < 2 {
                return None;
            }
            let exponent = rest.strip_prefix(['e', 'E']).map_or(rest, |e| {
                let e = e.strip_prefix(['+', '-']).unwrap_or(e);
                &e[digits(e)..]
            });
            if !matches!(exponent, "" | "f" | "F" | "d" | "D") {
                return None;
            }
            let mut out = grouped(whole, 10);
            for (i, c) in fraction.chars().enumerate() {
                if i > 1 && i % 3 == 1 {
                    out.push('_');
                }
                out.push(c);
            }
            out + rest
        }
    };
    (out != text).then_some(out)
}

pub fn find(ask: &Ask, out: &mut Vec<Intention>) {
    let Some(caret) = ask.caret() else { return };
    let java = ask.lang == "java";
    let Some(node) = ask.node_at(caret, |n| n.kind() == "number" || n.kind().ends_with("_literal") && java) else {
        return;
    };
    if java && !(node.kind().ends_with("integer_literal") || node.kind().ends_with("floating_point_literal")) {
        return;
    }
    let range = node.byte_range();
    let text = &ask.text[range.clone()];
    let after = ask.text[range.end..].chars().next();
    // A grammar may end a malformed number early (`0x1__0`).
    if after.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '$')) || text.contains("__") {
        return;
    }
    let mut offer = |title, new: Option<String>| {
        if let Some(new) = new {
            out.push(ask.offer(title, vec![(range.clone(), new)]));
        }
    };
    // `0xff.toString()` is a call; `255.toString()` is a syntax error.
    if after != Some('.') {
        offer("Convert to decimal", converted(text, 10, java));
    }
    offer("Convert to hex", converted(text, 16, java));
    offer("Convert to binary", converted(text, 2, java));
    offer("Convert to octal", converted(text, 8, java));
    if text.contains('_') {
        offer("Remove underscores from number", Some(text.replace('_', "")));
    } else {
        offer("Insert underscores into number", with_underscores(text, java));
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{run, text, titles};

    fn java(literal: &str) -> Vec<String> {
        all("java", "class X { Object a = ", literal, "; }")
    }

    fn ts(literal: &str) -> Vec<String> {
        all("typescript", "const a = ", literal, ";")
    }

    /// The literal after each action offered on it.
    fn all(lang: &str, before: &str, literal: &str, after: &str) -> Vec<String> {
        let marked = format!("{before}|{literal}{after}");
        let of = |title: &String| text(lang, &marked, title).unwrap();
        titles(lang, &marked).iter().map(of).map(|t| t[before.len()..t.len() - after.len()].to_owned()).collect()
    }

    #[test]
    fn a_java_integer_is_written_in_the_other_bases() {
        assert_eq!(java("255"), ["0xff", "0b11111111", "0377"]);
        assert_eq!(java("0XfF"), ["255", "0b11111111", "0377"]);
        assert_eq!(java("017"), ["15", "0xf", "0b1111"]);
        assert_eq!(java("10l"), ["0xal", "0b1010l", "012l"]);
        assert_eq!(
            java("0xFFFF_FFFFL"),
            ["4_294_967_295L", "0b1111_1111_1111_1111_1111_1111_1111_1111L", "037_777_777_777L", "0xFFFFFFFFL"]
        );
    }

    #[test]
    fn a_value_its_type_cannot_hold_in_that_base_is_not_offered() {
        assert_eq!(java("0x80000000"), [&format!("0b1{}", "0".repeat(31)), "020000000000", "0x8000_0000"]);
        assert_eq!(java("2147483649"), ["2_147_483_649"]);
        assert_eq!(java("0x1_0000_0000"), ["0x100000000"]);
        for literal in ["0", "0L", "0x0", "1.5", "10f", "1e3", "0x1__0", "0b1__1"] {
            assert_eq!(java(literal), Vec::<String>::new(), "{literal}");
        }
    }

    #[test]
    fn underscores_go_into_both_sides_of_a_decimal_point() {
        for (from, to) in [
            ("1000000", "1_000_000"),
            ("0xCAFEBABE", "0xCAFE_BABE"),
            ("12345.67891f", "12_345.678_91f"),
            ("10000e10", "10_000e10"),
            ("1000d", "1_000d"),
            (".12345", ".123_45"),
        ] {
            assert_eq!(java(from).last().unwrap(), to);
        }
    }

    #[test]
    fn typescript_has_its_own_octal_and_big_integers() {
        assert_eq!(ts("493"), ["0x1ed", "0b111101101", "0o755"]);
        assert_eq!(ts("0o755")[0], "493");
        assert_eq!(ts("0xffffffffffffffffffn")[0], "4722366482869645213695n");
        assert_eq!(ts("01234"), Vec::<String>::new());
        assert_eq!(ts("1234.5678"), ["1_234.567_8"]);
        assert_eq!(titles("typescript", "const a = |0xff.toString();"), ["Convert to binary", "Convert to octal"]);
    }

    #[test]
    fn the_caret_stays_on_the_literal() {
        assert_eq!(run("typescript", "f(0b11111111|, 7)", "Convert to decimal").unwrap(), "f(255|, 7)");
        assert_eq!(run("typescript", "f(2|55, 7)", "Convert to hex").unwrap(), "f(0|xff, 7)");
        for marked in ["f(\"2|55\")", "f() // 2|55", "a2|55()", "f(|255|)"] {
            assert!(titles("typescript", marked).is_empty(), "{marked}");
        }
    }
}
