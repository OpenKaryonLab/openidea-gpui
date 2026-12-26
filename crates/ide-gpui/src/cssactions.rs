//! Context actions of style sheets: a colour to another format (`color-preview/convert.ts` of the web) and the
//! properties of a shorthand to that shorthand (`css-shorthand`). They read the text as `colors.rs` does, since the
//! Sass and Less files have no grammar.

use crate::colors::{self, code_of, sheets};
use ide_language::Intention;
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

const MAX: usize = 1_000_000;

pub fn supported(language: &str) -> bool {
    colors::supported(language)
}

pub fn find(language: &str, text: &str, selection: Range<usize>) -> Vec<Intention> {
    if text.len() > MAX || !selection.is_empty() {
        return Vec::new();
    }
    let Some((sheet, kind)) = sheet_at(language, text, selection.start) else { return Vec::new() };
    let (css, at) = (&text[sheet.clone()], selection.start - sheet.start);
    let mut found = convert(css, kind, at);
    found.extend(shorthand(css, kind, at));
    for f in &mut found {
        for (range, insert) in &mut f.edits {
            *range = range.start + sheet.start..range.end + sheet.start;
            let caret = selection.start.min(range.start + insert.len());
            f.select = caret..caret;
        }
    }
    found
}

/// The language of the `<style>` element whose start tag ends `before`.
fn element_kind(before: &str) -> &'static str {
    static LANG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\blang\s*=\s*["']?(scss|less)\b"#).unwrap());
    let tag = &before[before.rfind('<').unwrap_or(0)..];
    match LANG.captures(tag).and_then(|c| c.get(1)).map(|m| m.as_str()) {
        Some("scss") => "scss",
        Some(_) => "less",
        None => "css",
    }
}

/// The style sheet code around `at` and how it reads: the file, a `<style>` element or a `style="…"` attribute.
fn sheet_at<'l>(language: &'l str, text: &str, at: usize) -> Option<(Range<usize>, &'l str)> {
    if let Some(sheet) = sheets(text, language).into_iter().find(|s| s.start <= at && at <= s.end) {
        let kind = match language {
            "css" | "scss" | "less" => language,
            _ => element_kind(&text[..sheet.start]),
        };
        return Some((sheet, kind));
    }
    static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\sstyle\s*=\s*["']"#).unwrap());
    let tag = text[..at].rfind('<')?;
    let open = ATTRIBUTE.find_iter(&text[tag..at]).last()?.end() + tag;
    let quote = text[..open].chars().next_back()?;
    let end = text[open..].find(quote).map(|i| open + i)?;
    (at <= end).then_some((open..end, "css"))
}

/// Properties whose words are names of other things (`font-family: Snow`, `grid-area: tan`).
static NOT_COLOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:-\w+-)?(?:animation|appearance|container|counter|font|grid|page|transition|view-transition|will-change)",
    )
    .unwrap()
});
static PROPERTY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([\w$@-]+)\s*:[^:]*$").unwrap());

#[derive(Clone, Copy, PartialEq)]
enum Format {
    Hex,
    Rgb,
    Hsl,
}

fn convert(css: &str, kind: &str, at: usize) -> Vec<Intention> {
    let colors = colors::find(css, kind, &|_| None);
    let Some(color) = colors.into_iter().find(|c| c.range.start <= at && at <= c.range.end) else { return Vec::new() };
    let source = &css[color.range.clone()];
    let lower = source.to_ascii_lowercase();
    let format = match lower.split('(').next().unwrap_or("") {
        _ if source.starts_with('#') => Some(Format::Hex),
        "rgb" | "rgba" if source.contains('(') => Some(Format::Rgb),
        "hsl" | "hsla" if source.contains('(') => Some(Format::Hsl),
        _ if source.contains('(') => return Vec::new(),
        _ => {
            let line = css[..color.range.start].rfind('\n').map_or(0, |i| i + 1);
            let property = PROPERTY.captures(&css[line..color.range.start]).map_or("", |c| c.get(1).unwrap().as_str());
            // A Sass map's key can be a colour name too: `(red: #f00, blue: #00f)`.
            if NOT_COLOR.is_match(property) || css[color.range.end..].trim_start().starts_with(':') {
                return Vec::new();
            }
            None
        }
    };
    let rgba = gpui_kit::Rgba::from(color.color);
    let targets = [
        (Format::Hex, "Convert color to hex"),
        (Format::Rgb, "Convert color to rgb()"),
        (Format::Hsl, "Convert color to hsl()"),
    ];
    let offered = targets.into_iter().filter(|(to, _)| Some(*to) != format);
    let edit = |to| vec![(color.range.clone(), write(rgba, to, source))];
    offered
        .map(|(to, title)| Intention {
            title: title.into(),
            values: Vec::new(),
            edits: edit(to),
            select: 0..0,
            also: None,
            copy: None,
        })
        .collect()
}

/// `color` as `to`. A function keeps the separators of `source`; from a hex value or a name it gets commas, which every
/// preprocessor reads.
fn write(color: gpui_kit::Rgba, to: Format, source: &str) -> String {
    let rgb = [color.r, color.g, color.b].map(|c| (c * 255.).round().clamp(0., 255.));
    let alpha = (color.a * 1000.).round() / 1000.;
    let [r, g, b] = rgb.map(|c| c as u8);
    if to == Format::Hex {
        let a = if alpha < 1. { format!("{:02x}", (color.a * 255.).round() as u8) } else { String::new() };
        return format!("#{r:02x}{g:02x}{b:02x}{a}");
    }
    let (name, parts) = match to {
        Format::Hsl => {
            let [h, s, l] = short_hsl(rgb);
            ("hsl", [format!("{h}"), format!("{s}%"), format!("{l}%")])
        }
        _ => ("rgb", [r, g, b].map(|c| c.to_string())),
    };
    match (source.contains('(') && !source.contains(','), alpha < 1.) {
        (true, false) => format!("{name}({})", parts.join(" ")),
        (true, true) => format!("{name}({} / {alpha})", parts.join(" ")),
        (false, false) => format!("{name}({})", parts.join(", ")),
        (false, true) => format!("{name}a({}, {alpha})", parts.join(", ")),
    }
}

fn to_hsl(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb.map(|c| c / 255.);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((max + min) / 2., max - min);
    if d == 0. {
        return [0., 0., l * 100.];
    }
    let h = match max {
        m if m == r => ((g - b) / d) % 6.,
        m if m == g => (b - r) / d + 2.,
        _ => (r - g) / d + 4.,
    };
    [(h * 60. + 360.) % 360., d / (1. - (2. * l - 1.).abs()) * 100., l * 100.]
}

/// Hue, saturation and lightness with the fewest decimals that still read back as the same colour.
fn short_hsl(rgb: [f32; 3]) -> [f32; 3] {
    let exact = to_hsl(rgb);
    let rounded = |digits: i32| exact.map(|v| (v * 10f32.powi(digits)).round() / 10f32.powi(digits));
    let same = |[h, s, l]: &[f32; 3]| {
        let (r, g, b) = colors::hsl(*h, s / 100., l / 100.);
        // Clear of .5, which readers round either way.
        [r, g, b].iter().zip(rgb).all(|(c, want)| (c * 255. - want).abs() < 0.49)
    };
    let [h, s, l] = (0..3).map(rounded).find(same).unwrap_or_else(|| rounded(3));
    [h % 360., s, l]
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
const CORNERS: [&str; 4] = ["top-left", "top-right", "bottom-right", "bottom-left"];

/// Shorthands that take one value for each of their properties, in this order.
static LONGHANDS: LazyLock<Vec<(String, Vec<String>)>> = LazyLock::new(|| {
    let each = |parts: &[&str], pattern: &str| parts.iter().map(|p| pattern.replace('*', p)).collect::<Vec<_>>();
    let mut out: Vec<(String, Vec<String>)> = [
        ("margin", &SIDES, "margin-*"),
        ("padding", &SIDES, "padding-*"),
        ("inset", &SIDES, "*"),
        ("scroll-margin", &SIDES, "scroll-margin-*"),
        ("scroll-padding", &SIDES, "scroll-padding-*"),
        ("border-width", &SIDES, "border-*-width"),
        ("border-style", &SIDES, "border-*-style"),
        ("border-color", &SIDES, "border-*-color"),
        ("border-radius", &CORNERS, "border-*-radius"),
    ]
    .map(|(name, parts, pattern)| (name.to_owned(), each(parts, pattern)))
    .into();
    out.push(("gap".into(), each(&["row", "column"], "*-gap")));
    out.push(("overflow".into(), each(&["x", "y"], "overflow-*")));
    for name in ["margin", "padding", "inset"] {
        for axis in ["block", "inline"] {
            out.push((format!("{name}-{axis}"), each(&["start", "end"], &format!("{name}-{axis}-*"))));
        }
    }
    out
});

fn shorthand_of(property: &str) -> Option<&'static (String, Vec<String>)> {
    LONGHANDS.iter().find(|(_, longhands)| longhands.iter().any(|l| l == property))
}

struct Declaration<'t> {
    range: Range<usize>,
    name: String,
    colon: &'t str,
    value: &'t str,
    important: &'t str,
}

fn declaration(css: &str, range: Range<usize>) -> Option<Declaration<'_>> {
    static DECLARATION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)^([\w-]+)(\s*:\s*)(.+?)(\s*!\s*important)?$").unwrap());
    let c = DECLARATION.captures(&css[range.clone()])?;
    let part = |i: usize| c.get(i).map_or("", |m| m.as_str());
    let (colon, value, important) = (part(2), part(3), part(4));
    Some(Declaration { range, name: part(1).to_lowercase(), colon, value, important })
}

/// What the innermost block around `at` holds, each without the blanks and comments around it, and whether it is a
/// plain declaration rather than a block of its own.
fn block_items(css: &str, code: &[u8], at: usize) -> Option<Vec<(Range<usize>, bool)>> {
    let mut depth = 0usize;
    let mut open = None;
    for i in (0..at).rev() {
        match code[i] {
            b'}' => depth += 1,
            b'{' if depth > 0 => depth -= 1,
            // An interpolation (`#{$x}`) is part of a value.
            b'{' if i > 0 && matches!(code[i - 1], b'#' | b'@' | b'$') => return None,
            b'{' => {
                open = Some(i);
                break;
            }
            _ => {}
        }
    }
    if let Some(open) = open {
        // Not properties: Sass's `margin: { top: … }`, a Less map or detached rules, CSS Modules' `:export`.
        let from = code[..open].iter().rposition(|c| matches!(c, b';' | b'{' | b'}')).map_or(0, |i| i + 1);
        let owner = css[from..open].trim();
        static MAP: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^(?:@[\w-]+\s*:|:(?:export|import)\b)|:$").unwrap());
        if MAP.is_match(owner) {
            return None;
        }
    }
    let mut items = Vec::new();
    let start = open.map_or(0, |i| i + 1);
    let mut from = start;
    let (mut parens, mut braces, mut nested) = (0usize, 0usize, false);
    let mut push = |from: usize, to: usize, plain: bool| {
        let part = &code[from..to];
        let first = part.iter().position(|c| !c.is_ascii_whitespace());
        let last = part.iter().rposition(|c| !c.is_ascii_whitespace());
        if let (Some(first), Some(last)) = (first, last) {
            items.push((from + first..from + last + 1, plain));
        }
    };
    for i in start..code.len() {
        match code[i] {
            b'{' => (braces, nested) = (braces + 1, true),
            b'}' if braces == 0 => {
                push(from, i, !nested);
                return Some(items);
            }
            b'}' => {
                braces -= 1;
                if braces == 0 && !code[i + 1..].trim_ascii_start().starts_with(b";") {
                    push(from, i + 1, false);
                    (from, nested) = (i + 1, false);
                }
            }
            b'(' if braces == 0 => parens += 1,
            b')' if braces == 0 => parens = parens.saturating_sub(1),
            b';' if braces == 0 && parens == 0 => {
                push(from, i, !nested);
                (from, nested) = (i + 1, false);
            }
            _ => {}
        }
    }
    push(from, code.len(), !nested);
    Some(items)
}

/// The declarations around the one at `at` that set every property of a shorthand become that shorthand.
fn shorthand(css: &str, kind: &str, at: usize) -> Option<Intention> {
    let code = code_of(css, kind != "css");
    let items = block_items(css, &code, at)?;
    let all: Vec<Option<Declaration>> =
        items.into_iter().map(|(range, plain)| plain.then(|| declaration(css, range)).flatten()).collect();
    let here = all.iter().position(|d| d.as_ref().is_some_and(|d| d.range.start <= at && at <= d.range.end))?;
    let (name, longhands) = shorthand_of(&all[here].as_ref()?.name)?;
    let member = |i: usize| all.get(i)?.as_ref().filter(|d| longhands.contains(&d.name));
    // Anything else in between (another property, a mixin, a comment) ends the run, so that nothing changes order.
    let adjoin = |a: usize, b: usize| {
        let (Some(a), Some(b)) = (member(a), member(b)) else { return false };
        css[a.range.end..b.range.start].trim() == ";"
    };
    let (mut first, mut last) = (here, here);
    while first > 0 && adjoin(first - 1, first) {
        first -= 1;
    }
    while adjoin(last, last + 1) {
        last += 1;
    }
    let run: Vec<&Declaration> = (first..=last).filter_map(member).collect();
    let important = run[0].important;
    // A property set twice may be a fallback for older browsers.
    if run.len() != longhands.len() || run.iter().any(|d| d.important.is_empty() != important.is_empty()) {
        return None;
    }
    let values: Option<Vec<&str>> =
        longhands.iter().map(|l| run.iter().find(|d| d.name == *l).map(|d| d.value)).collect();
    let value = shorthand_value(name, values?)?;
    let range = run[0].range.start..run[run.len() - 1].range.end;
    Some(Intention {
        title: "Replace with shorthand '{shorthand}'".into(),
        also: None,
        values: vec![("shorthand", name.clone())],
        edits: vec![(range, format!("{name}{}{value}{important}", run[0].colon))],
        select: 0..0,
        copy: None,
    })
}

/// One number, hex colour, word or function call. Not a Sass or Less variable: next to other values a `null` one drops
/// out of the list, and the minus of `-$x` subtracts.
fn is_single(value: &str) -> bool {
    static VALUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?is)^(?:[-+]?(?:\d+\.?\d*|\.\d+)(?:e[-+]?\d+)?(?:%|[a-z]+)?|#[\da-f]{3,8}|[a-z][\w-]*|(?:[a-z][\w-]*\.)?[a-z][\w-]*\(.*\))$",
        )
        .unwrap()
    });
    let mut depth = 0isize;
    let flat = value.chars().all(|c| {
        depth += isize::from(c == '(') - isize::from(c == ')');
        depth > 0 || (depth == 0 && !c.is_whitespace())
    });
    VALUE.is_match(value) && flat && depth == 0
}

fn shorthand_value(shorthand: &str, mut parts: Vec<&str>) -> Option<String> {
    /// Calls that may give no value, or another one each time.
    static UNSURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bnull\b|random\(").unwrap());
    static LENGTH_CALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^(?:calc|min|max|clamp|env)\(").unwrap());
    /// Values that cannot stand next to others.
    const ALONE: [&str; 7] = ["inherit", "initial", "unset", "revert", "revert-layer", "revert-rule", "null"];
    if !parts.iter().all(|p| is_single(p)) || parts.iter().any(|p| p.contains('(') && UNSURE.is_match(p)) {
        return None;
    }
    // A corner takes two radii, so a `var()` there may stand for both.
    if shorthand == "border-radius" && parts.iter().any(|p| p.contains('(') && !LENGTH_CALL.is_match(p)) {
        return None;
    }
    // A side that repeats its opposite, or the first, is left out.
    if parts.len() == 4 && parts[3] == parts[1] {
        parts.pop();
    }
    if parts.len() == 3 && parts[2] == parts[0] {
        parts.pop();
    }
    if parts.len() == 2 && parts[1] == parts[0] {
        parts.pop();
    }
    let alone = |p: &&str| ALONE.iter().any(|a| a.eq_ignore_ascii_case(p));
    (parts.len() == 1 || !parts.iter().any(alone)).then(|| parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The text after the action whose title contains `title`, with the caret at `|`.
    fn run(language: &str, marked: &str, title: &str) -> Option<String> {
        let at = marked.find('|').unwrap();
        let mut text = marked.replacen('|', "", 1);
        let action = find(language, &text, at..at).into_iter().find(|a| a.title.contains(title))?;
        let [(range, insert)] = action.edits.as_slice() else { panic!("one edit") };
        text.replace_range(range.clone(), insert);
        Some(text)
    }

    fn color(value: &str, to: &str) -> Option<String> {
        let out = run("css", &format!("a {{ color: |{value}; }}"), to)?;
        Some(out.strip_prefix("a { color: ")?.strip_suffix("; }")?.to_owned())
    }

    #[test]
    fn a_colour_is_written_in_the_other_formats() {
        for (from, hex, rgb, hsl) in [
            ("#1b766c", None, Some("rgb(27, 118, 108)"), Some("hsl(173.4, 62.8%, 28.4%)")),
            ("#fff", None, Some("rgb(255, 255, 255)"), Some("hsl(0, 0%, 100%)")),
            ("#ff000080", None, Some("rgba(255, 0, 0, 0.502)"), Some("hsla(0, 100%, 50%, 0.502)")),
            ("rgb(255 0 0 / 50%)", Some("#ff000080"), None, Some("hsl(0 100% 50% / 0.5)")),
            ("rgba(255, 0, 0, .5)", Some("#ff000080"), None, Some("hsla(0, 100%, 50%, 0.5)")),
            ("hsl(120, 100%, 25%)", Some("#008000"), Some("rgb(0, 128, 0)"), None),
            ("rebeccapurple", Some("#663399"), Some("rgb(102, 51, 153)"), Some("hsl(270, 50%, 40%)")),
        ] {
            assert_eq!(color(from, "to hex").as_deref(), hex, "{from}");
            assert_eq!(color(from, "to rgb()").as_deref(), rgb, "{from}");
            assert_eq!(color(from, "to hsl()").as_deref(), hsl, "{from}");
        }
    }

    #[test]
    fn what_is_no_fixed_colour_is_left_alone() {
        for text in [
            "a { color: |oklch(70% 0.1 200); }",
            "a { color: |var(--x); }",
            "a { font-family: s|now; }",
            "a { grid-area: t|an; }",
            "#a|dd { color: red; }",
            "a { background: url(#|fff); }",
            "/* #f|ff */",
        ] {
            assert!(run("css", text, "Convert").is_none(), "{text}");
        }
        assert!(run("scss", "$map: (r|ed: 1);", "Convert").is_none());
        assert_eq!(run("scss", "$a: #f|00;", "to rgb()").as_deref(), Some("$a: rgb(255, 0, 0);"));
    }

    #[test]
    fn markup_has_style_elements_and_attributes() {
        assert_eq!(
            run("html", "<p style=\"color: #f|00\">#f00</p>", "to rgb()").as_deref(),
            Some("<p style=\"color: rgb(255, 0, 0)\">#f00</p>")
        );
        assert_eq!(
            run("vue", "<style>\na { color: |red }\n</style>", "to hex").as_deref(),
            Some("<style>\na { color: #ff0000 }\n</style>")
        );
        let nested = "<style lang=\"scss\">\n// it's\na { b { color: |red } }\n</style>";
        assert_eq!(run("vue", nested, "to hex"), Some(nested.replace("|red", "#ff0000")));
        assert!(run("html", "<p style=\"color: #f00\">#f|00</p>", "Convert").is_none());
    }

    #[test]
    fn four_sides_become_their_shorthand() {
        let sides = |t: &str, r: &str, b: &str, l: &str| {
            let css = format!(
                "a {{\n  margin-t|op: {t};\n  margin-right: {r};\n  margin-bottom: {b};\n  margin-left: {l};\n}}"
            );
            run("css", &css, "shorthand").map(|s| s[6..s.len() - 3].to_owned())
        };
        assert_eq!(sides("1px", "2px", "3px", "4px").as_deref(), Some("margin: 1px 2px 3px 4px"));
        assert_eq!(sides("1px", "2px", "1px", "2px").as_deref(), Some("margin: 1px 2px"));
        assert_eq!(sides("1px", "2px", "3px", "2px").as_deref(), Some("margin: 1px 2px 3px"));
        assert_eq!(sides("0", "0", "0", "0").as_deref(), Some("margin: 0"));
        assert_eq!(sides("inherit", "inherit", "inherit", "inherit").as_deref(), Some("margin: inherit"));
        assert_eq!(sides("calc(1px + 2px)", "0", "0", "0").as_deref(), Some("margin: calc(1px + 2px) 0 0"));
        for odd in ["inherit", "$x", "1px 2px", "1px !important", "random(3)"] {
            assert_eq!(sides(odd, "0", "0", "0"), None, "{odd}");
        }
    }

    #[test]
    fn a_shorthand_needs_all_of_its_properties_side_by_side() {
        let two = |css: &str| run("scss", css, "shorthand");
        assert_eq!(two("a { row-gap: 1px; column-g|ap: 2px }").as_deref(), Some("a { gap: 1px 2px }"));
        assert_eq!(
            two("a { b { c: d } overflow-|x: auto !important; overflow-y: auto !important; }").as_deref(),
            Some("a { b { c: d } overflow: auto !important; }")
        );
        for css in [
            "a { row-g|ap: 1px; }",
            "a { row-g|ap: 1px; color: red; column-gap: 2px; }",
            "a { row-g|ap: 1px; /* why */ column-gap: 2px; }",
            "a { row-g|ap: 1px; column-gap: 2px; column-gap: 3px; }",
            "a { row-g|ap: 1px; @include b; column-gap: 2px; }",
            ":export { row-g|ap: 1px; column-gap: 2px; }",
            "a { border-top-left-r|adius: var(--r); border-top-right-radius: 0; border-bottom-right-radius: 0; border-bottom-left-radius: 0 }",
        ] {
            assert_eq!(two(css), None, "{css}");
        }
        assert_eq!(
            run("html", "<p style=\"row-gap: 0; column-g|ap: 0\">", "shorthand").as_deref(),
            Some("<p style=\"gap: 0\">")
        );
    }
}
