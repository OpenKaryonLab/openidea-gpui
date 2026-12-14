//! Streaming terminal graphics. Only direct data is accepted, never file paths or shared memory.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits, RgbaImage};
use std::io::Cursor;

const MAX_DATA: usize = 4 * 1024 * 1024;
const MAX_SIDE: usize = 2048;
const MAX_PIXELS: usize = 1024 * 1024;

#[derive(Default)]
pub(super) struct Decoder {
    pending: Vec<u8>,
    dropping: bool,
    kitty: Option<(String, Vec<u8>)>,
}

pub(super) enum Part {
    Text(Vec<u8>),
    Picture(Picture),
    Clear,
    /// The answer to a Kitty query, written back to the program.
    Reply(String),
}

pub(super) struct Picture {
    pub width: usize,
    pub height: usize,
    pub cols: Option<usize>,
    pub rows: Option<usize>,
    pub advance: bool,
    data: Data,
}

enum Data {
    Encoded(Vec<u8>, ImageFormat),
    Raw(Vec<u8>, usize),
    Sixel(Vec<u8>),
}

fn size_ok(w: usize, h: usize) -> bool {
    w > 0 && h > 0 && w <= MAX_SIDE && h <= MAX_SIDE && w * h <= MAX_PIXELS
}

impl Picture {
    fn new(data: Data, w: usize, h: usize) -> Option<Self> {
        size_ok(w, h).then_some(Self { width: w, height: h, cols: None, rows: None, advance: true, data })
    }

    fn encoded(bytes: Vec<u8>) -> Option<Self> {
        let format = image::guess_format(&bytes).ok()?;
        if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
            return None;
        }
        let mut reader = ImageReader::with_format(Cursor::new(&bytes), format);
        let mut limits = Limits::default();
        limits.max_alloc = Some(16 * 1024 * 1024);
        reader.limits(limits);
        let (w, h) = reader.into_dimensions().ok()?;
        Self::new(Data::Encoded(bytes, format), w as usize, h as usize)
    }

    pub fn decode(self) -> Option<RgbaImage> {
        let (w, h) = (self.width as u32, self.height as u32);
        match self.data {
            Data::Encoded(bytes, format) => {
                let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
                let mut limits = Limits::default();
                limits.max_image_width = Some(w);
                limits.max_image_height = Some(h);
                limits.max_alloc = Some(16 * 1024 * 1024);
                reader.limits(limits);
                Some(reader.decode().ok()?.into_rgba8())
            }
            Data::Raw(bytes, 3) => {
                Some(image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(w, h, bytes)?).into_rgba8())
            }
            Data::Raw(bytes, _) => RgbaImage::from_raw(w, h, bytes),
            Data::Sixel(bytes) => {
                let mut pixels = RgbaImage::new(w, h);
                sixel(&bytes, Some(&mut pixels))?;
                Some(pixels)
            }
        }
    }
}

const KITTY: &[u8] = b"\x1b_G";
const ITERM: &[u8] = b"\x1b]1337;File=";
const DCS: &[u8] = b"\x1bP";
const RESET: [&[u8]; 5] = [b"\x1bc", b"\x1b[2J", b"\x1b[3J", b"\x1b[?1049h", b"\x1b[?1049l"];

impl Decoder {
    pub fn active(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Inside a Kitty, iTerm2 or Sixel frame, where line breaks (wrapped base64, Sixel bands) are not data.
    fn in_graphics(&self) -> bool {
        let p = &self.pending[..];
        p.starts_with(KITTY)
            || p.starts_with(ITERM)
            || p.strip_prefix(DCS).is_some_and(|d| d.iter().find(|b| !b.is_ascii_digit() && **b != b';') == Some(&b'q'))
    }

    pub fn feed(&mut self, input: &[u8]) -> Vec<Part> {
        let mut out = Vec::new();
        let mut ordinary = Vec::new();
        let mut frames = 0;
        for &b in input {
            if !self.active() && b != 27 {
                ordinary.push(b);
                continue;
            }
            // ESC not followed by `\` ends a string (ECMA-48): a frame cut short by `head` or Ctrl+C gives way to
            // the output after it instead of swallowing it until the next terminator.
            if b != b'\\' && self.pending.len() > 2 && self.pending.last() == Some(&27) {
                let frame = &self.pending[..self.pending.len() - 1];
                if [KITTY, ITERM, DCS].iter().any(|r| frame.starts_with(r)) {
                    let graphics = self.in_graphics();
                    let mut frame = std::mem::replace(&mut self.pending, vec![27]);
                    frame.pop();
                    if !graphics {
                        ordinary.extend(frame);
                    }
                    (self.dropping, self.kitty) = (false, None);
                }
            }
            if matches!(b, b'\n' | b'\r') && self.in_graphics() {
                continue;
            }
            self.pending.push(b);
            let p = &self.pending[..];
            if RESET.contains(&p) {
                out.push(Part::Text(std::mem::take(&mut ordinary)));
                out.push(Part::Clear);
                self.kitty = None;
                ordinary.append(&mut self.pending);
                continue;
            }
            if p.len() <= ITERM.len()
                && (RESET.iter().any(|r| r.starts_with(p)) || [KITTY, ITERM, DCS].iter().any(|r| r.starts_with(p)))
            {
                continue;
            }
            if ![KITTY, ITERM, DCS].iter().any(|r| p.starts_with(r)) {
                ordinary.append(&mut self.pending);
                continue;
            }
            if p.ends_with(b"\x1b\\") || b == 7 || matches!(b, 0x18 | 0x1a) {
                let mut control = std::mem::take(&mut self.pending);
                let discard = std::mem::take(&mut self.dropping);
                if discard || !matches!(b, 7 | b'\\') || frames >= 32 {
                    self.kitty = None;
                    continue;
                }
                // Pass non-graphics device control strings through to the VT engine unchanged.
                if let Some(dcs) = control.strip_prefix(DCS)
                    && dcs.iter().copied().find(|b| !b.is_ascii_digit() && *b != b';') != Some(b'q')
                {
                    ordinary.extend(control);
                    continue;
                }
                control.truncate(control.len() - if b == 7 { 1 } else { 2 });
                if let Some(part) = self.picture(&control) {
                    out.push(Part::Text(std::mem::take(&mut ordinary)));
                    out.push(part);
                    frames += 1;
                }
                continue;
            }
            if self.dropping || p.len() > MAX_DATA {
                self.dropping = true;
                self.pending.truncate(ITERM.len());
                if b == 27 {
                    self.pending.push(27);
                }
            }
        }
        if !ordinary.is_empty() {
            out.push(Part::Text(ordinary));
        }
        out
    }

    fn picture(&mut self, frame: &[u8]) -> Option<Part> {
        if let Some(dcs) = frame.strip_prefix(DCS) {
            let n = dcs.iter().position(|b| *b == b'q')?;
            if !dcs[..n].iter().all(|b| b.is_ascii_digit() || *b == b';') {
                return None;
            }
            let data = &dcs[n + 1..];
            let (w, h) = sixel(data, None)?;
            return Picture::new(Data::Sixel(data.to_vec()), w, h).map(Part::Picture);
        }
        if let Some(rest) = frame.strip_prefix(ITERM) {
            let (header, payload) = std::str::from_utf8(rest).ok()?.split_once(':')?;
            let option = |name: &str| {
                header.split(';').filter_map(|s| s.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v)
            };
            if option("inline") != Some("1") {
                return None;
            }
            let mut p = Picture::encoded(STANDARD.decode(payload).ok()?)?;
            p.cols = option("width").and_then(|v| v.parse().ok());
            p.rows = option("height").and_then(|v| v.parse().ok());
            return Some(Part::Picture(p));
        }
        let (header, payload) = std::str::from_utf8(frame.strip_prefix(KITTY)?).ok()?.split_once(';')?;
        let (key, mut encoded) = self.kitty.take().unwrap_or_else(|| (header.to_owned(), vec![]));
        if header.len() > 1024 || encoded.len() + payload.len() > MAX_DATA {
            return None;
        }
        encoded.extend_from_slice(payload.as_bytes());
        if header.split(',').any(|v| v == "m=1") {
            self.kitty = Some((key, encoded));
            return None;
        }
        let value =
            |name: &str| key.split(',').filter_map(|s| s.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v);
        let picture = || {
            if !matches!(value("t"), None | Some("d")) || value("o").is_some() {
                return None;
            }
            let bytes = STANDARD.decode(&encoded).ok()?;
            let mut p = match value("f").unwrap_or("32") {
                "100" => Picture::encoded(bytes)?,
                f @ ("24" | "32") => {
                    let w = value("s")?.parse().ok()?;
                    let h = value("v")?.parse().ok()?;
                    let channels = if f == "24" { 3 } else { 4 };
                    if !size_ok(w, h) || w * h * channels != bytes.len() {
                        return None;
                    }
                    Picture::new(Data::Raw(bytes, channels), w, h)?
                }
                _ => return None,
            };
            p.cols = value("c").and_then(|v| v.parse().ok());
            p.rows = value("r").and_then(|v| v.parse().ok());
            p.advance = value("C") != Some("1");
            Some(p)
        };
        match value("a") {
            None | Some("T") => picture().map(Part::Picture),
            Some("q") => kitty_reply(&value, picture().is_some()),
            _ => None,
        }
    }
}

/// Kitty answers only a query that names its image, and `q=1` / `q=2` silence OK / every answer.
fn kitty_reply<'a>(value: &impl Fn(&str) -> Option<&'a str>, ok: bool) -> Option<Part> {
    let number = |v: &&str| !v.is_empty() && v.len() <= 10 && v.bytes().all(|b| b.is_ascii_digit());
    let ids = [("i", value("i").filter(number)), ("I", value("I").filter(number))];
    let ids: Vec<String> = ids.iter().filter_map(|(k, v)| v.map(|v| format!("{k}={v}"))).collect();
    let quiet = value("q").unwrap_or("0");
    if ids.is_empty() || quiet == "2" || ok && quiet == "1" {
        return None;
    }
    let message = if ok { "OK" } else { "ENOTSUPPORTED:only direct PNG and RGB(A) data" };
    Some(Part::Reply(format!("\x1b_G{};{message}\x1b\\", ids.join(","))))
}

fn number(bytes: &[u8], at: &mut usize) -> Option<usize> {
    let start = *at;
    while bytes.get(*at).is_some_and(u8::is_ascii_digit) {
        *at += 1;
    }
    std::str::from_utf8(&bytes[start..*at]).ok()?.parse().ok()
}

// First pass measures the raster, second pass paints it. Count expanded columns, including repeats.
fn sixel(bytes: &[u8], mut dst: Option<&mut RgbaImage>) -> Option<(usize, usize)> {
    let (mut x, mut y, mut width, mut height, mut at, mut work) = (0usize, 0usize, 0usize, 0usize, 0usize, 0usize);
    let mut palette = [[255, 255, 255, 255]; 256];
    palette[0] = [0, 0, 0, 255];
    let mut index = 0;
    while let Some(&b) = bytes.get(at) {
        at += 1;
        match b {
            b'$' => x = 0,
            b'-' => {
                x = 0;
                y += 6;
                if y > MAX_SIDE {
                    return None;
                }
            }
            b'#' | b'"' => {
                let mut a = [0usize; 5];
                let mut count = 0;
                loop {
                    *a.get_mut(count)? = number(bytes, &mut at)?;
                    count += 1;
                    if bytes.get(at) != Some(&b';') {
                        break;
                    }
                    at += 1;
                }
                if b == b'#' {
                    index = a[0];
                    let slot = palette.get_mut(index)?;
                    if count > 1 {
                        if count != 5 || a[1] != 2 || a[2..].iter().any(|n| *n > 100) {
                            return None;
                        }
                        let rgb = |v: usize| ((v * 255 + 50) / 100) as u8;
                        *slot = [rgb(a[2]), rgb(a[3]), rgb(a[4]), 255];
                    }
                } else if count == 4 {
                    width = width.max(a[2]);
                    height = height.max(a[3]);
                    if !size_ok(width, height) {
                        return None;
                    }
                }
            }
            b'!' | b'?'..=b'~' => {
                let (repeats, code) = if b == b'!' {
                    let n = number(bytes, &mut at)?;
                    let code = *bytes.get(at)?;
                    at += 1;
                    (n, code)
                } else {
                    (1, b)
                };
                if !(b'?'..=b'~').contains(&code) || repeats > MAX_SIDE || repeats == 0 {
                    return None;
                }
                work += repeats;
                if work > MAX_PIXELS || x + repeats > MAX_SIDE {
                    return None;
                }
                let bits = code - b'?';
                width = width.max(x + repeats);
                height = height.max(y + (8 - bits.leading_zeros()) as usize);
                if height > MAX_SIDE || width * height > MAX_PIXELS {
                    return None;
                }
                if let Some(image) = dst.as_mut() {
                    for offset in 0..6 {
                        if bits & (1 << offset) != 0 {
                            for col in x..x + repeats {
                                image.put_pixel(col as u32, (y + offset) as u32, image::Rgba(palette[index]));
                            }
                        }
                    }
                }
                x += repeats;
            }
            _ => return None,
        }
    }
    Some((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunks(bytes: &[u8]) -> (Vec<RgbaImage>, Vec<u8>) {
        let mut decoder = Decoder::default();
        let mut images = vec![];
        let mut plain = vec![];
        for chunk in bytes.chunks(3) {
            for part in decoder.feed(chunk) {
                match part {
                    Part::Picture(picture) => images.push(picture.decode().unwrap()),
                    Part::Text(bytes) => plain.extend(bytes),
                    Part::Clear | Part::Reply(_) => (),
                }
            }
        }
        (images, plain)
    }

    #[test]
    fn fragmented_protocols_paint_the_same_red_pixel_and_preserve_following_ansi() {
        let mut png = Cursor::new(vec![]);
        let red = RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
        red.write_to(&mut png, ImageFormat::Png).unwrap();
        let encoded = STANDARD.encode(png.into_inner());
        for frame in [
            "\x1bPq#1;2;100;0;0@\x1b\\".to_string(),
            "\x1b_Ga=T,f=24,s=1,v=1;/wAA\x1b\\".to_string(),
            "\x1b_Ga=T,f=32,s=1,v=1,m=1;/wAA\x1b\\\x1b_Gm=0;/w==\x1b\\".to_string(),
            format!("\x1b_Ga=T,f=100;{encoded}\x1b\\"),
            format!("\x1b]1337;File=inline=1:{encoded}\x07"),
        ] {
            let (images, plain) = chunks(format!("before{frame}\x1b[33mafter").as_bytes());
            assert_eq!(images, std::slice::from_ref(&red));
            assert_eq!(plain, b"before\x1b[33mafter");
        }
    }

    #[test]
    fn line_breaks_inside_frames_are_skipped() {
        let mut png = Cursor::new(vec![]);
        let red = RgbaImage::from_pixel(1, 1, image::Rgba([255, 0, 0, 255]));
        red.write_to(&mut png, ImageFormat::Png).unwrap();
        let encoded = STANDARD.encode(png.into_inner());
        let (head, tail) = encoded.split_at(encoded.len() / 2);
        for frame in [
            "\x1bPq\r\n#1;2;100;0;0\n@\r\n\x1b\\".to_string(),
            "\x1b_Ga=T,f=24,s=1,v=1;/w\r\nAA\x1b\\".to_string(),
            format!("\x1b]1337;File=inline=1:{head}\n{tail}\x07"),
        ] {
            let (images, plain) = chunks(format!("before{frame}after\r\n").as_bytes());
            assert_eq!(images, std::slice::from_ref(&red));
            assert_eq!(plain, b"beforeafter\r\n");
        }
    }

    #[test]
    fn a_cut_off_frame_gives_way_to_the_output_after_it() {
        let red = "\x1bPq#1;2;100;0;0@\x1b\\";
        for cut in ["\x1bPq#1;2;100;0;0@@", "\x1b_Ga=T,f=24,s=1,v=1;/wAA/w", "\x1b]1337;File=inline=1:iVBORw0KGgo"] {
            let (images, plain) = chunks(format!("{cut}\r\n^C\r\n\x1b[32muser$ \x1b[0mls\r\n{red}done").as_bytes());
            assert_eq!(images.len(), 1, "{cut:?}");
            assert_eq!(String::from_utf8(plain).unwrap(), "\x1b[32muser$ \x1b[0mls\r\ndone", "{cut:?}");
        }
        // A device control string that is not an image reaches the VT engine as it came.
        assert_eq!(chunks(b"\x1bP$qm\x1b[0mok"), (vec![], b"\x1bP$qm\x1b[0mok".to_vec()));
    }

    #[test]
    fn kitty_queries_are_answered_and_never_drawn() {
        let mut d = Decoder::default();
        let replies = |parts: Vec<Part>| {
            parts.into_iter().filter_map(|p| if let Part::Reply(r) = p { Some(r) } else { None }).collect::<Vec<_>>()
        };
        let parts = d.feed(b"\x1b_Gi=31,s=1,v=1,a=q,t=d,f=24;AAAA\x1b\\\x1b[c");
        assert!(!parts.iter().any(|p| matches!(p, Part::Picture(_))));
        assert_eq!(replies(parts), ["\x1b_Gi=31;OK\x1b\\"]);
        assert_eq!(
            replies(d.feed(b"\x1b_Gi=7,a=q,t=f,f=100;L3RtcA==\x1b\\"))[0],
            "\x1b_Gi=7;ENOTSUPPORTED:only direct PNG and RGB(A) data\x1b\\"
        );
        assert!(replies(d.feed(b"\x1b_Ga=q,s=1,v=1,t=d,f=24;AAAA\x1b\\")).is_empty());
        assert!(replies(d.feed(b"\x1b_Gi=1,q=1,a=q,s=1,v=1,f=24;AAAA\x1b\\")).is_empty());
        assert!(replies(d.feed(b"\x1b_Gi=1x,a=q,s=1,v=1,f=24;AAAA\x1b\\")).is_empty());
    }

    #[test]
    fn other_device_controls_and_surrounding_text_are_unchanged() {
        let text = b"start\x1bP$qm\x1b\\end";
        assert_eq!(chunks(text), (vec![], text.to_vec()));
    }

    #[test]
    fn bad_data_and_file_transfers_are_ignored() {
        for frame in [
            "\x1bPq!99999999999999999999999999@\x1b\\",
            "\x1bPq#999@\x1b\\",
            "\x1bPq!2000~-!2000~-!2000~-!2049~\x1b\\",
            "\x1b_Gs=65535,v=4096;////\x1b\\",
            "\x1b_Gt=f,s=1,v=1;/wAA/w==\x1b\\",
            "\x1b]1337;File=inline=1:not-base64\x07",
        ] {
            assert_eq!(chunks(format!("{frame}ok").as_bytes()), (vec![], b"ok".to_vec()));
        }
    }

    #[test]
    fn oversized_frame_is_discarded_until_the_terminator() {
        let mut d = Decoder::default();
        d.feed(b"\x1b_Ga=T;");
        let block = [b'A'; 4096];
        for _ in 0..=MAX_DATA / block.len() {
            assert!(d.feed(&block).is_empty());
        }
        assert!(d.pending.len() <= ITERM.len());
        assert!(matches!(&d.feed(b"\x1b\\prompt")[..], [Part::Text(s)] if s == b"prompt"));
    }
}
