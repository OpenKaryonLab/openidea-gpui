//! Colours in style sheets: a swatch in the gutter for each colour of a line (a literal, a colour function, or a
//! `var(--name)` that resolves to one), and `editor.appearance.colorPreviewBackground` paints them behind their text.
//! In Java and Kotlin the colours Android reads from a string: `Color.parseColor("#80FF0000")`, `"#FF0000".toColorInt()`.

use gpui_kit::{Hsla, Rgba};
use std::ops::Range;
use std::sync::LazyLock;

/// The most colours looked for in one file.
const MAX_COLORS: usize = 5000;
const MAX_DEPTH: usize = 10;

#[derive(Clone, Debug, PartialEq)]
pub struct Color {
    pub range: Range<usize>,
    pub color: Hsla,
    /// The custom property a `var()` usage names.
    pub variable: Option<String>,
}

pub fn supported(language: &str) -> bool {
    matches!(language, "css" | "scss" | "less" | "html" | "gohtml" | "vue" | "svelte" | "astro")
}

/// The languages Android apps are written in.
pub fn android(language: &str) -> bool {
    matches!(language, "java" | "kotlin")
}

/// The strings Android's `Color.parseColor("…")` and androidx.core's `"…".toColorInt()` read, with the alpha first. Any
/// name ending in `Color` counts: next to Compose's `Color`, Android's is imported under an alias (`AndroidColor`).
fn android_colors(text: &str) -> Vec<Color> {
    static CALL: LazyLock<regex::Regex> = LazyLock::new(|| {
        let hex = "#(?:[0-9A-Fa-f]{2})?[0-9A-Fa-f]{6}";
        let call = format!(r#"\b\w*Color\s*\.\s*parseColor\s*\(\s*"({hex})"|"({hex})"\s*\.\s*toColorInt\s*\("#);
        regex::Regex::new(&call).unwrap()
    });
    let found = CALL.captures_iter(text).filter_map(|m| m.get(1).or_else(|| m.get(2))).take(MAX_COLORS);
    let color = |m: regex::Match| {
        let digits = &m.as_str()[1..];
        let (alpha, rgb) = digits.split_at(digits.len() - 6);
        Some(Color { range: m.range(), color: hex_color(&format!("{rgb}{alpha}"))?.into(), variable: None })
    };
    found.filter_map(color).collect()
}

/// The style sheets inside `text`: all of it, or its `<style>` blocks.
pub(crate) fn sheets(text: &str, language: &str) -> Vec<Range<usize>> {
    if matches!(language, "css" | "scss" | "less") {
        return std::iter::once(0..text.len()).collect();
    }
    let lower = text.to_ascii_lowercase();
    let (mut out, mut at) = (Vec::new(), 0);
    while let Some(open) = lower[at..].find("<style").map(|i| at + i) {
        let Some(start) = lower[open..].find('>').map(|i| open + i + 1) else { break };
        let end = lower[start..].find("</style").map_or(text.len(), |i| start + i);
        out.push(start..end);
        at = end;
    }
    out
}

/// `text` with comments, strings and `url(…)` blanked, byte for byte.
pub(crate) fn code_of(text: &str, line_comments: bool) -> Vec<u8> {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    while i < b.len() {
        let end = if b[i..].starts_with(b"/*") {
            text[i + 2..].find("*/").map_or(b.len(), |e| i + 2 + e + 2)
        } else if line_comments && b[i..].starts_with(b"//") {
            text[i..].find('\n').map_or(b.len(), |e| i + e)
        } else if b[i] == b'"' || b[i] == b'\'' {
            let mut j = i + 1;
            while j < b.len() && b[j] != b[i] && b[j] != b'\n' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            (j + 1).min(b.len())
        } else if b[i..].len() > 4 && b[i..i + 4].eq_ignore_ascii_case(b"url(") {
            text[i..].find(')').map_or(b.len(), |e| i + e + 1)
        } else {
            i += 1;
            continue;
        };
        out[i..end].fill(b' ');
        i = end;
    }
    out
}

/// The value parts of the declarations of a sheet: after the `:` of what a `;` or `}` ends, and the arguments of
/// at-rules and mixins; never a selector.
fn values(code: &[u8]) -> Vec<Range<usize>> {
    let (mut out, mut start, mut parens) = (Vec::new(), 0, 0usize);
    let mut push = |start: usize, end: usize| {
        let part = &code[start..end];
        let first = part.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(0);
        let value = match part.iter().position(|c| *c == b':') {
            Some(colon) if part.get(first) != Some(&b'@') || !part[..colon].contains(&b' ') => colon + 1,
            _ => first,
        };
        out.push(start + value..end);
    };
    for (i, c) in code.iter().enumerate() {
        match c {
            b'(' => parens += 1,
            b')' => parens = parens.saturating_sub(1),
            b';' if parens == 0 => {
                push(start, i);
                start = i + 1;
            }
            b'{' => (start, parens) = (i + 1, 0),
            b'}' => {
                push(start, i);
                (start, parens) = (i + 1, 0);
            }
            _ => {}
        }
    }
    push(start, code.len());
    out
}

/// The colours of `text`, in order. `variable` gives the value of a custom property (`--name`).
pub fn find(text: &str, language: &str, variable: &dyn Fn(&str) -> Option<String>) -> Vec<Color> {
    if android(language) {
        return android_colors(text);
    }
    let mut out = Vec::new();
    for sheet in sheets(text, language) {
        let code = code_of(&text[sheet.clone()], language != "css");
        for value in values(&code) {
            let mut i = value.start;
            while i < value.end && out.len() < MAX_COLORS {
                let name = |c: u8| c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80;
                let c = code[i];
                if !(c == b'#' || c == b'$' || c == b'@' || c == b'.' || name(c)) {
                    i += 1;
                    continue;
                }
                let mut end = i + 1;
                while end < value.end && name(code[end]) {
                    end += 1;
                }
                let word = &code[i..end];
                let call = code.get(end) == Some(&b'(') && end < value.end;
                if call && is_function(word) {
                    let Some(close) = closing(&code[..value.end], end) else { break };
                    end = close + 1;
                }
                // `url(red.png)` names a file.
                if call && word.eq_ignore_ascii_case(b"url") {
                    i = closing(&code[..value.end], end).map_or(value.end, |close| close + 1);
                    continue;
                }
                let span = sheet.start + i..sheet.start + end;
                let source = &text[span.clone()];
                if (!call || is_function(word))
                    && !matches!(c, b'$' | b'@' | b'.')
                    && let Some(color) = parse(source, variable, 0)
                {
                    let variable = word.eq_ignore_ascii_case(b"var").then(|| arguments(source).0.to_owned());
                    out.push(Color { range: span, color, variable });
                }
                i = end;
            }
        }
    }
    out
}

fn is_function(word: &[u8]) -> bool {
    const NAMES: [&str; 10] = ["rgb", "rgba", "hsl", "hsla", "hwb", "lab", "lch", "oklab", "oklch", "var"];
    NAMES.iter().any(|n| word.eq_ignore_ascii_case(n.as_bytes()))
}

fn closing(code: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in code.iter().enumerate().skip(open) {
        match c {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// `var(--name, fallback)`: the name and the fallback.
fn arguments(call: &str) -> (&str, Option<&str>) {
    let inner = call.split_once('(').map_or("", |(_, r)| r.strip_suffix(')').unwrap_or(r));
    match inner.split_once(',') {
        Some((name, fallback)) => (name.trim(), Some(fallback.trim())),
        None => (inner.trim(), None),
    }
}

/// `text` with each `var()` replaced by its value; `None` when one has none.
fn resolve(text: &str, variable: &dyn Fn(&str) -> Option<String>, depth: usize) -> Option<String> {
    let Some(at) = text.to_ascii_lowercase().find("var(") else { return Some(text.to_owned()) };
    if depth >= MAX_DEPTH || text.len() > 1000 {
        return None;
    }
    let end = closing(text.as_bytes(), at + 3)? + 1;
    let (name, fallback) = arguments(&text[at..end]);
    let value = variable(name)
        .and_then(|v| resolve(&v, variable, depth + 1))
        .or_else(|| fallback.and_then(|f| resolve(f, variable, depth + 1)))?;
    resolve(&format!("{}{value}{}", &text[..at], &text[end..]), variable, depth + 1)
}

fn parse(text: &str, variable: &dyn Fn(&str) -> Option<String>, depth: usize) -> Option<Hsla> {
    let text = resolve(text, variable, depth)?;
    let text = text.trim().to_ascii_lowercase();
    if let Some(hex) = text.strip_prefix('#') {
        return hex_color(hex).map(Into::into);
    }
    if let Some((name, _)) = text.split_once('(') {
        return function(name, arguments_of(&text)?).map(Into::into);
    }
    if text == "transparent" {
        return None;
    }
    NAMED
        .binary_search_by_key(&text.as_str(), |(n, _)| n)
        .ok()
        .map(|i| {
            opaque(
                ((NAMED[i].1 >> 16) as f32) / 255.,
                (NAMED[i].1 >> 8 & 0xff) as f32 / 255.,
                (NAMED[i].1 & 0xff) as f32 / 255.,
            )
        })
        .map(Into::into)
}

fn opaque(r: f32, g: f32, b: f32) -> Rgba {
    Rgba { r, g, b, a: 1. }
}

fn hex_color(hex: &str) -> Option<Rgba> {
    let digits: Vec<u32> = hex.chars().map(|c| c.to_digit(16)).collect::<Option<_>>()?;
    let part = |i: usize| -> f32 {
        let v = if digits.len() <= 4 { digits[i] * 17 } else { digits[i * 2] * 16 + digits[i * 2 + 1] };
        v as f32 / 255.
    };
    let a = match digits.len() {
        3 | 6 => 1.,
        4 | 8 => part(3),
        _ => return None,
    };
    Some(Rgba { r: part(0), g: part(1), b: part(2), a })
}

/// The arguments of a colour function; separated by spaces or commas, the alpha also by `/`.
fn arguments_of(text: &str) -> Option<Vec<&str>> {
    let inner = text.split_once('(')?.1.strip_suffix(')')?;
    let parts: Vec<&str> = inner.split([',', '/', ' ', '\n', '\t', '\r']).filter(|p| !p.is_empty()).collect();
    (3..=4).contains(&parts.len()).then_some(parts)
}

/// A number or a percentage of `whole`; `none` is zero.
fn number(text: &str, whole: f32) -> Option<f32> {
    let v = match text.strip_suffix('%') {
        Some(p) => p.parse::<f32>().ok()? / 100. * whole,
        None if text == "none" => 0.,
        None => text.parse().ok()?,
    };
    v.is_finite().then_some(v)
}

/// A hue in degrees.
fn hue(text: &str) -> Option<f32> {
    let units = [("grad", 0.9), ("turn", 360.), ("rad", 180. / std::f32::consts::PI), ("deg", 1.)];
    let (n, scale) = units.iter().find_map(|(u, s)| Some((text.strip_suffix(u)?, *s))).unwrap_or((text, 1.));
    Some((number(n, 0.)? * scale).rem_euclid(360.))
}

fn function(name: &str, args: Vec<&str>) -> Option<Rgba> {
    let a = args.get(3).map_or(Some(1.), |a| number(a, 1.))?.clamp(0., 1.);
    let three = |x: f32, y: f32, z: f32| Some((number(args[0], x)?, number(args[1], y)?, number(args[2], z)?));
    let percent = |i: usize| Some(number(args[i].trim_end_matches('%'), 1.)?.clamp(0., 100.) / 100.);
    let (r, g, b) = match name {
        "rgb" | "rgba" => {
            let (r, g, b) = three(255., 255., 255.)?;
            (r / 255., g / 255., b / 255.)
        }
        "hsl" | "hsla" => {
            let (h, s, l) = (hue(args[0])?, percent(1)?, percent(2)?);
            hsl(h, s, l)
        }
        "hwb" => {
            let (h, w, k) = (hue(args[0])?, percent(1)?, percent(2)?);
            if w + k >= 1. {
                let grey = w / (w + k);
                (grey, grey, grey)
            } else {
                let (r, g, b) = hsl(h, 1., 0.5);
                let mix = |c: f32| c * (1. - w - k) + w;
                (mix(r), mix(g), mix(b))
            }
        }
        "oklab" => {
            let (l, x, y) = three(1., 0.4, 0.4)?;
            oklab(l, x, y)
        }
        "oklch" => {
            let (l, c, h) = (number(args[0], 1.)?, number(args[1], 0.4)?, hue(args[2])?.to_radians());
            oklab(l, c * h.cos(), c * h.sin())
        }
        "lab" => {
            let (l, x, y) = three(100., 125., 125.)?;
            lab(l, x, y)
        }
        "lch" => {
            let (l, c, h) = (number(args[0], 100.)?, number(args[1], 150.)?, hue(args[2])?.to_radians());
            lab(l, c * h.cos(), c * h.sin())
        }
        _ => return None,
    };
    Some(Rgba { r: r.clamp(0., 1.), g: g.clamp(0., 1.), b: b.clamp(0., 1.), a })
}

pub(crate) fn hsl(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let f = |n: f32| {
        let k = (n + h / 30.) % 12.;
        l - s * l.min(1. - l) * (k - 3.).min(9. - k).clamp(-1., 1.)
    };
    (f(0.), f(8.), f(4.))
}

fn gamma(c: f32) -> f32 {
    if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1. / 2.4) - 0.055 }
}

fn oklab(l: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let x = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let y = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let z = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    (
        gamma(4.076_741_7 * x - 3.307_711_6 * y + 0.230_969_94 * z),
        gamma(-1.268_438 * x + 2.609_757_4 * y - 0.341_319_4 * z),
        gamma(-0.004_196_086_3 * x - 0.703_418_6 * y + 1.707_614_7 * z),
    )
}

/// CIE Lab (D50) to sRGB.
fn lab(l: f32, a: f32, b: f32) -> (f32, f32, f32) {
    let y = (l + 16.) / 116.;
    let f = |t: f32| if t.powi(3) > 216. / 24389. { t.powi(3) } else { (116. * t - 16.) * 27. / 24389. };
    let (x, y, z) = (0.964_22 * f(y + a / 500.), f(y), 0.825_21 * f(y - b / 200.));
    (
        gamma(3.134_136 * x - 1.617_386 * y - 0.490_662_2 * z),
        gamma(-0.978_795_5 * x + 1.916_254_4 * y + 0.033_442_87 * z),
        gamma(0.071_955_39 * x - 0.228_976_8 * y + 1.405_386_1 * z),
    )
}

/// Black or white, whichever reads on `color`; `None` where the page mostly shows through.
pub fn text_on(color: Hsla) -> Option<Hsla> {
    let c: Rgba = color.into();
    let light = 0.299 * c.r + 0.587 * c.g + 0.114 * c.b > 0.55;
    (c.a >= 0.5).then(|| if light { gpui_kit::black() } else { gpui_kit::white() })
}

#[rustfmt::skip]
const NAMED: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff), ("antiquewhite", 0xfaebd7), ("aqua", 0x00ffff), ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff), ("beige", 0xf5f5dc), ("bisque", 0xffe4c4), ("black", 0x000000), ("blanchedalmond", 0xffebcd),
    ("blue", 0x0000ff), ("blueviolet", 0x8a2be2), ("brown", 0xa52a2a), ("burlywood", 0xdeb887),
    ("cadetblue", 0x5f9ea0), ("chartreuse", 0x7fff00), ("chocolate", 0xd2691e), ("coral", 0xff7f50),
    ("cornflowerblue", 0x6495ed), ("cornsilk", 0xfff8dc), ("crimson", 0xdc143c), ("cyan", 0x00ffff),
    ("darkblue", 0x00008b), ("darkcyan", 0x008b8b), ("darkgoldenrod", 0xb8860b), ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400), ("darkgrey", 0xa9a9a9), ("darkkhaki", 0xbdb76b), ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f), ("darkorange", 0xff8c00), ("darkorchid", 0x9932cc), ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a), ("darkseagreen", 0x8fbc8f), ("darkslateblue", 0x483d8b), ("darkslategray", 0x2f4f4f),
    ("darkslategrey", 0x2f4f4f), ("darkturquoise", 0x00ced1), ("darkviolet", 0x9400d3), ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff), ("dimgray", 0x696969), ("dimgrey", 0x696969), ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222), ("floralwhite", 0xfffaf0), ("forestgreen", 0x228b22), ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc), ("ghostwhite", 0xf8f8ff), ("gold", 0xffd700), ("goldenrod", 0xdaa520),
    ("gray", 0x808080), ("green", 0x008000), ("greenyellow", 0xadff2f), ("grey", 0x808080), ("honeydew", 0xf0fff0),
    ("hotpink", 0xff69b4), ("indianred", 0xcd5c5c), ("indigo", 0x4b0082), ("ivory", 0xfffff0), ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa), ("lavenderblush", 0xfff0f5), ("lawngreen", 0x7cfc00), ("lemonchiffon", 0xfffacd),
    ("lightblue", 0xadd8e6), ("lightcoral", 0xf08080), ("lightcyan", 0xe0ffff), ("lightgoldenrodyellow", 0xfafad2),
    ("lightgray", 0xd3d3d3), ("lightgreen", 0x90ee90), ("lightgrey", 0xd3d3d3), ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a), ("lightseagreen", 0x20b2aa), ("lightskyblue", 0x87cefa), ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899), ("lightsteelblue", 0xb0c4de), ("lightyellow", 0xffffe0), ("lime", 0x00ff00),
    ("limegreen", 0x32cd32), ("linen", 0xfaf0e6), ("magenta", 0xff00ff), ("maroon", 0x800000),
    ("mediumaquamarine", 0x66cdaa), ("mediumblue", 0x0000cd), ("mediumorchid", 0xba55d3), ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371), ("mediumslateblue", 0x7b68ee), ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc), ("mediumvioletred", 0xc71585), ("midnightblue", 0x191970), ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1), ("moccasin", 0xffe4b5), ("navajowhite", 0xffdead), ("navy", 0x000080),
    ("oldlace", 0xfdf5e6), ("olive", 0x808000), ("olivedrab", 0x6b8e23), ("orange", 0xffa500),
    ("orangered", 0xff4500), ("orchid", 0xda70d6), ("palegoldenrod", 0xeee8aa), ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee), ("palevioletred", 0xdb7093), ("papayawhip", 0xffefd5), ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f), ("pink", 0xffc0cb), ("plum", 0xdda0dd), ("powderblue", 0xb0e0e6), ("purple", 0x800080),
    ("rebeccapurple", 0x663399), ("red", 0xff0000), ("rosybrown", 0xbc8f8f), ("royalblue", 0x4169e1),
    ("saddlebrown", 0x8b4513), ("salmon", 0xfa8072), ("sandybrown", 0xf4a460), ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee), ("sienna", 0xa0522d), ("silver", 0xc0c0c0), ("skyblue", 0x87ceeb),
    ("slateblue", 0x6a5acd), ("slategray", 0x708090), ("slategrey", 0x708090), ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f), ("steelblue", 0x4682b4), ("tan", 0xd2b48c), ("teal", 0x008080), ("thistle", 0xd8bfd8),
    ("tomato", 0xff6347), ("turquoise", 0x40e0d0), ("violet", 0xee82ee), ("wheat", 0xf5deb3), ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5), ("yellow", 0xffff00), ("yellowgreen", 0x9acd32),
];

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn hex(c: Hsla) -> String {
        let c: Rgba = c.into();
        let byte = |v: f32| (v * 255.).round() as u8;
        format!("{:02x}{:02x}{:02x}", byte(c.r), byte(c.g), byte(c.b))
    }

    fn colors(text: &str, language: &str) -> Vec<(String, String)> {
        let vars = |name: &str| match name {
            "--brand" => Some("#336699".to_owned()),
            "--link" => Some("var(--brand)".to_owned()),
            "--channels" => Some("255 0 0".to_owned()),
            "--loop" => Some("var(--loop)".to_owned()),
            "--gap" => Some("4px".to_owned()),
            _ => None,
        };
        find(text, language, &vars).into_iter().map(|c| (text[c.range].to_owned(), hex(c.color))).collect()
    }

    fn one(value: &str) -> Option<String> {
        colors(&format!("a {{ color: {value}; }}"), "css").into_iter().next().map(|(_, c)| c)
    }

    #[test]
    fn android_reads_the_alpha_first() {
        let read = |language: &str, text: &str| -> Vec<(String, String, u8)> {
            let found = find(text, language, &|_| None);
            let alpha = |c: Hsla| (c.a * 255.).round() as u8;
            found.into_iter().map(|c| (text[c.range].to_owned(), hex(c.color), alpha(c.color))).collect()
        };
        let red = |source: &str, alpha: u8| vec![(source.to_owned(), "ff0000".to_owned(), alpha)];
        for (language, line) in [
            ("kotlin", "val c = Color.parseColor(\"#80FF0000\")"),
            ("java", "int c = android.graphics.Color.parseColor( \"#80FF0000\" );"),
            ("kotlin", "val c = Color(AndroidColor.parseColor(\"#80FF0000\"))"),
            ("kotlin", "val c = \"#80FF0000\".toColorInt()"),
            ("kotlin", "mix(\"#80FF0000\", Color.parseColor(\"#80FF0000\"))"),
        ] {
            assert_eq!(read(language, line), red("#80FF0000", 128), "{line}");
        }
        assert_eq!(read("kotlin", "Color.parseColor(\"#ff0000\")"), red("#ff0000", 255));
        for (language, line) in [
            ("kotlin", "val c = \"#80FF0000\""),
            ("java", "Color c = Color.web(\"#80FF0000\");"),
            ("kotlin", "val c = theme.parseColor(\"#80FF0000\")"),
            ("kotlin", "pick(Color.parseColor(name), \"#80FF0000\")"),
            ("kotlin", "pick(\"#80FF0000\", name.toColorInt())"),
            ("kotlin", "Color.parseColor(\"#fff\")"),
            ("typescript", "Color.parseColor(\"#80FF0000\")"),
        ] {
            assert_eq!(read(language, line), [], "{line}");
        }
    }

    #[test]
    fn literals_are_found_in_values_only() {
        let css = "/* red */ #add .red a:hover { color: #ADD; background: url(#fff) no-repeat, Tomato }\n\
                   b { content: \"blue\"; border: 1px solid rgb(0 128 0 / 50%); --red-ish: 1; font: tan-sans }";
        let found = colors(css, "css");
        let found: Vec<(&str, &str)> = found.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        assert_eq!(found, [("#ADD", "aadddd"), ("Tomato", "ff6347"), ("rgb(0 128 0 / 50%)", "008000")]);
        let scss = "$a: #fff; // red: blue;\n@include tint(#000, $red); .x { &:hover { color: $blue; } }";
        assert_eq!(colors(scss, "scss").iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["#fff", "#000"]);
        let html = "<p title=\"color: red;\">red: blue;</p><style>p { color: red }</style>";
        assert_eq!(colors(html, "html"), [("red".to_owned(), "ff0000".to_owned())]);
    }

    #[test]
    fn functions_give_the_colours_browsers_show() {
        for (value, want) in [
            ("hsl(120, 100%, 25%)", "008000"),
            ("hsl(0.5turn 100% 50%)", "00ffff"),
            ("hwb(0 20% 40%)", "993333"),
            ("oklch(62.8% 0.2577 29.23)", "ff0000"),
            ("oklab(0.8664 -0.2339 0.1795)", "00ff00"),
            ("lab(54.29 80.8 69.89)", "ff0000"),
            ("rgb(100%, 0%, 0%)", "ff0000"),
        ] {
            assert_eq!(one(value).as_deref(), Some(want), "{value}");
        }
        assert_eq!(one("rgb(1, 2)"), None);
        assert_eq!(one("#12345"), None);
    }

    #[test]
    fn variables_resolve_through_others_and_fallbacks() {
        assert_eq!(one("var(--link)").as_deref(), Some("336699"));
        assert_eq!(one("var(--nope, var(--brand))").as_deref(), Some("336699"));
        assert_eq!(one("rgb(var(--channels) / 40%)").as_deref(), Some("ff0000"));
        assert_eq!(one("var(--gap)"), None);
        assert_eq!(one("var(--loop)"), None);
        let found = find("a { color: var( --brand ) }", "css", &|_| Some("red".into()));
        assert_eq!(found[0].variable.as_deref(), Some("--brand"));
    }

    #[test]
    fn text_reads_on_its_colour() {
        assert_eq!(text_on(gpui_kit::white()), Some(gpui_kit::black()));
        assert_eq!(text_on(gpui_kit::black()), Some(gpui_kit::white()));
        assert_eq!(text_on(gpui_kit::white().opacity(0.2)), None);
    }
}
