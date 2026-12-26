//! The calculator of Search Everywhere: `1024 * 1024` or `sqrt(2) / 2` typed on the All tab shows its result.

use num::bigint::BigInt;
use num::rational::BigRational;
use num::traits::{One as _, Signed as _, ToPrimitive as _, Zero as _};
use std::sync::LazyLock;

const MAX_QUERY: usize = 200;
const MAX_POWER_BITS: u64 = 4096;

static PLAIN_NUMBER: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^[+-]?[0-9.]+$").unwrap());
/// `2026-12-23`, `23/12/2026` and `2026-12` name a file more often than a calculation.
static DATE: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"^(?:[0-9]{4}-[0-9]{1,2}-[0-9]{1,2}|[0-9]{4}/[0-9]{1,2}/[0-9]{1,2}|[0-9]{1,2}-[0-9]{1,2}-[0-9]{4}|[0-9]{1,2}/[0-9]{1,2}/[0-9]{4}|(?:19|20)[0-9]{2}-(?:0[1-9]|1[0-2]))$",
    )
    .unwrap()
});
static NUMBER: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"^(?i:0x([0-9a-f]+)|0b([01]+)|([0-9]*)\.?([0-9]*))").unwrap());

/// An exact fraction: decimals add up without rounding noise, and 64-bit integers keep every digit.
type Fraction = BigRational;

fn ten_to(exponent: usize) -> BigInt {
    num::pow(BigInt::from(10), exponent)
}

fn decimal(whole: &str, decimals: &str, exponent: i32) -> Option<Fraction> {
    let digits: BigInt = format!("{whole}{decimals}").parse().ok()?;
    let shift = exponent - decimals.len() as i32;
    let scale = ten_to(shift.unsigned_abs() as usize);
    Some(if shift < 0 { Fraction::new(digits, scale) } else { Fraction::from_integer(digits * scale) })
}

/// A rounded value (a root, a sine) to the 15 digits a double holds.
fn approximate(x: f64) -> Option<Fraction> {
    if !x.is_finite() {
        return None;
    }
    let text = format!("{:.14e}", x.abs());
    let (digits, exponent) = text.split_once('e')?;
    let (whole, decimals) = digits.split_once('.')?;
    let size = decimal(whole, decimals, exponent.parse().ok()?)?;
    Some(if x < 0. { -size } else { size })
}

fn power(a: &Fraction, b: &Fraction) -> Option<Fraction> {
    if b.is_integer() {
        let bits = a.numer().bits().max(a.denom().bits()).max(1);
        let exponent = b.numer().abs().to_u64().filter(|e| e.saturating_mul(bits) <= MAX_POWER_BITS);
        if let Some(exponent) = exponent {
            let raised = num::pow(a.clone(), exponent as usize);
            return if !b.is_negative() { Some(raised) } else { (!raised.is_zero()).then(|| raised.recip()) };
        }
    }
    approximate(a.to_f64()?.powf(b.to_f64()?))
}

/// Sine of an angle in degrees, exact at the multiples of 90 that radians only approximate.
fn sin(degrees: f64) -> f64 {
    if degrees % 90. == 0. {
        [0., 1., 0., -1.][(degrees / 90.).rem_euclid(4.) as usize]
    } else {
        degrees.to_radians().sin()
    }
}

fn function(name: &str) -> Option<fn(f64) -> f64> {
    Some(match name {
        "sqrt" => f64::sqrt,
        "sin" => sin,
        "cos" => |x| sin(x + 90.),
        "tan" => |x| sin(x) / sin(x + 90.),
        _ => return None,
    })
}

/// What is left to read. Every reader gives `None` for text that is no expression or has no finite value.
struct Reader<'a>(&'a str);

impl Reader<'_> {
    fn spaces(&mut self) -> bool {
        let before = self.0.len();
        self.0 = self.0.trim_start();
        self.0.len() < before
    }

    fn eat(&mut self, c: char) -> bool {
        self.spaces();
        let rest = self.0.strip_prefix(c);
        self.0 = rest.unwrap_or(self.0);
        rest.is_some()
    }

    fn sum(&mut self) -> Option<Fraction> {
        let mut x = self.product()?;
        loop {
            if self.eat('+') {
                x += self.product()?;
            } else if self.eat('-') {
                x -= self.product()?;
            } else {
                return Some(x);
            }
        }
    }

    fn product(&mut self) -> Option<Fraction> {
        let mut x = self.factor()?;
        loop {
            if self.eat('*') {
                x *= self.factor()?;
            } else if self.eat('/') {
                let by = self.factor()?;
                if by.is_zero() {
                    return None;
                }
                x /= by;
            } else {
                return Some(x);
            }
        }
    }

    fn factor(&mut self) -> Option<Fraction> {
        if self.eat('+') {
            return self.factor();
        }
        if self.eat('-') {
            return Some(-self.factor()?);
        }
        let x = self.primary()?;
        if self.eat('^') { power(&x, &self.factor()?) } else { Some(x) }
    }

    fn primary(&mut self) -> Option<Fraction> {
        if self.eat('(') {
            let x = self.sum()?;
            return self.eat(')').then_some(x);
        }
        if let Some(number) = self.number() {
            return Some(number);
        }
        let end = self.0.find(|c: char| !c.is_ascii_lowercase()).unwrap_or(self.0.len());
        let run = function(&self.0[..end])?;
        self.0 = &self.0[end..];
        let spaced = self.spaces();
        // `sin(30) ^ 2` squares the sine; `sqrt2` is a name.
        let argument = match self.0.starts_with('(') {
            true => self.primary()?,
            false if spaced => self.factor()?,
            false => return None,
        };
        approximate(run(argument.to_f64()?))
    }

    fn number(&mut self) -> Option<Fraction> {
        let found = NUMBER.captures(self.0)?;
        let part = |i: usize| found.get(i).map_or("", |m| m.as_str());
        let number = match (part(1), part(2)) {
            ("", "") => decimal(part(3), part(4), 0)?,
            (hex, "") => Fraction::from_integer(BigInt::parse_bytes(hex.as_bytes(), 16)?),
            (_, binary) => Fraction::from_integer(BigInt::parse_bytes(binary.as_bytes(), 2)?),
        };
        self.0 = &self.0[found[0].len()..];
        Some(number)
    }
}

/// At most nine decimals; ten significant digits when the value is too large or too small for that.
fn format(value: &Fraction) -> Option<String> {
    let size = value.to_f64()?.abs();
    if !value.is_zero() && !(1e-6..1e21).contains(&size) {
        if size == 0. || !size.is_finite() {
            return None;
        }
        let text = format!("{:.9e}", value.to_f64()?);
        let (digits, exponent) = text.split_once('e')?;
        let sign = if exponent.starts_with('-') { "" } else { "+" };
        return Some(format!("{}e{sign}{exponent}", digits.trim_end_matches('0').trim_end_matches('.')));
    }
    // Nine decimals, rounded half up.
    let half = Fraction::new(BigInt::one(), BigInt::from(2));
    let digits = (value.abs() * Fraction::from_integer(ten_to(9)) + half).floor().to_integer();
    let digits = format!("{digits:0>10}");
    let (whole, decimals) = digits.split_at(digits.len() - 9);
    let decimals = decimals.trim_end_matches('0');
    let (sign, point) = (if value.is_negative() { "-" } else { "" }, if decimals.is_empty() { "" } else { "." });
    Some(format!("{sign}{whole}{point}{decimals}"))
}

/// The result of an arithmetic query such as `2 + 2 * 2`, or `None` for a plain number, a date and any other text.
pub fn calculate(query: &str) -> Option<String> {
    let text = query.trim();
    if text.is_empty() || text.len() > MAX_QUERY || PLAIN_NUMBER.is_match(text) || DATE.is_match(text) {
        return None;
    }
    let mut reader = Reader(text);
    let value = reader.sum()?;
    reader.spaces();
    reader.0.is_empty().then(|| format(&value))?
}

#[cfg(test)]
mod tests {
    use super::calculate;

    #[test]
    fn arithmetic_has_a_result() {
        for (query, result) in [
            ("2+2", "4"),
            ("  2 + 2 * 2 ", "6"),
            ("(2 + 2) * 2", "8"),
            ("7 - 2 - 1", "4"),
            ("8 / 4 / 2", "1"),
            ("2 / 3", "0.666666667"),
            ("2 ^ 3 ^ 2", "512"),
            ("-2 ^ 2", "-4"),
            ("2 ^ -1", "0.5"),
            ("2 * -3", "-6"),
            (".5 + 1.", "1.5"),
            ("0x1F", "31"),
            ("0XdbE + 0b10", "3520"),
            ("010 + 1", "11"),
            ("sqrt 9 * 4", "12"),
            ("sqrt(9 * 4)", "6"),
            ("sin 90 + cos 90", "1"),
            ("sin(30) ^ 2 + cos(30) ^ 2", "1"),
            ("sin (30) ^ 2", "0.25"),
            ("sin -90", "-1"),
            ("sqrt 2 * sqrt 2", "2"),
            ("1 / -4", "-0.25"),
            ("2 ^ -2 ^ 2", "0.0625"),
            ("0 ^ 0", "1"),
            ("cos 180", "-1"),
            ("tan 45", "1"),
            ("tan 180", "0"),
            ("1024/16", "64"),
            ("0.1 + 0.2 - 0.3", "0"),
            ("1766448000.25 - 1766447999.1", "1.15"),
            ("99999999.99 * 2", "199999999.98"),
            ("1 / 1000000", "0.000001"),
            ("2 ^ -32", "2.328306437e-10"),
            ("0 * -1", "0"),
            ("9007199254740991 / 2", "4503599627370495.5"),
            ("0xffffffff81000010 - 0xffffffff81000000", "16"),
            ("2 ^ 64", "18446744073709551616"),
            ("2 ^ 1000", "1.071508607e+301"),
            ("1.0001 ^ 10000", "2.718145927"),
            ("10 ^ 30", "1e+30"),
        ] {
            assert_eq!(calculate(query).as_deref(), Some(result), "{query}");
        }
    }

    #[test]
    fn other_text_has_none() {
        let (long, deep) = (format!("1 + {}", "1".repeat(200)), "(".repeat(100_000));
        for query in [
            "",
            " ",
            "42",
            "-4.2",
            "1.2.3",
            "192.168.0.1",
            "10.0.0.1/24",
            "main",
            "sin",
            "log 2",
            "2 +",
            "2 2",
            "(2 + 3",
            "2 + 3)",
            "0x",
            "0b12",
            "2 + x",
            "src/main.ts",
            "a-b",
            "localhost:8080",
            "1 / 0",
            "0 / 0",
            "tan 90",
            "tan -270",
            "sin(1 / 0)",
            "2026-12-23",
            "2026/1/5",
            "23-12-2026",
            "2026-12",
            "sqrt2",
            "tan2",
            "1 / (0.3 - 0.1 - 0.2)",
            "0 ^ -1",
            "9 ^ 9 ^ 9",
            "-8 ^ 0.5 - (0 - 8) ^ 0.5",
            "sqrt -1",
            "Main.kt",
            "*",
            &long,
            &deep,
        ] {
            assert_eq!(calculate(query), None, "{query:.20}");
        }
    }
}
