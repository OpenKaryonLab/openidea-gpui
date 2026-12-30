//! Static, bounded notebook previews. Only text and presentation tags reach TextView.
use super::{Image, ImageFormat, Output, Value, mime_text};
use base64::Engine as _;
use html5ever::tokenizer::{BufferQueue, StartTag, Token, TokenSink, TokenSinkResult, Tokenizer};
use std::sync::Arc;

const MAX_PIXELS: u64 = 4_194_304;
const MAX_MARKUP: usize = 512 * 1024;
const MAX_ENCODED: usize = 6 * 1024 * 1024;

fn limited(value: &Value, limit: usize) -> Option<String> {
    let len = match value {
        Value::String(s) => s.len(),
        Value::Array(lines) => lines.iter().try_fold(0usize, |n, s| n.checked_add(s.as_str()?.len()))?,
        _ => return None,
    };
    (len > 0 && len <= limit).then(|| mime_text(value))
}

fn raster(value: &Value, format: ImageFormat) -> Option<Output> {
    let mut encoded = limited(value, MAX_ENCODED)?;
    encoded.retain(|c| !c.is_ascii_whitespace());
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).ok()?;
    let codec = if format == ImageFormat::Jpeg { image::ImageFormat::Jpeg } else { image::ImageFormat::Png };
    let reader = image::ImageReader::with_format(std::io::Cursor::new(&bytes), codec);
    let (w, h) = reader.into_dimensions().ok()?;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    Some(Output::Picture(Arc::new(Image::from_bytes(format, bytes))))
}

pub(super) fn preview(data: &Value) -> Option<Output> {
    raster(&data["image/png"], ImageFormat::Png)
        .or_else(|| raster(&data["image/jpeg"], ImageFormat::Jpeg))
        .or_else(|| svg(limited(&data["image/svg+xml"], MAX_MARKUP)?))
        .or_else(|| html(&limited(&data["text/html"], MAX_MARKUP)?).map(Output::Html))
}

#[derive(Default)]
struct StaticHtml {
    out: String,
    hidden: Option<String>,
    tags: usize,
    depth: usize,
    text: bool,
    invalid: bool,
}

impl TokenSink for StaticHtml {
    type Handle = ();

    fn process_token(&mut self, token: Token, _: u64) -> TokenSinkResult<()> {
        if self.invalid {
            return TokenSinkResult::Continue;
        }
        match token {
            Token::TagToken(t) => {
                let name: &str = t.name.as_ref();
                let open = t.kind == StartTag;
                if let Some(hidden) = &self.hidden {
                    if !open && hidden == name {
                        self.hidden = None;
                    }
                } else if open && matches!(name, "script" | "style" | "iframe" | "template" | "object" | "svg" | "head")
                {
                    self.hidden = Some(name.to_string());
                } else if matches!(
                    name,
                    "table"
                        | "thead"
                        | "tbody"
                        | "tr"
                        | "th"
                        | "td"
                        | "p"
                        | "br"
                        | "b"
                        | "strong"
                        | "em"
                        | "i"
                        | "pre"
                        | "code"
                        | "ul"
                        | "li"
                        | "ol"
                        | "div"
                        | "h1"
                        | "h2"
                        | "h3"
                ) {
                    self.tags += 1;
                    if name != "br" {
                        self.depth = if open { self.depth + 1 } else { self.depth.saturating_sub(1) };
                    }
                    self.invalid = self.depth > 48 || self.tags > 4096;
                    self.out.push('<');
                    if !open {
                        self.out.push('/');
                    }
                    self.out.push_str(name);
                    self.out.push('>');
                }
            }
            Token::CharacterTokens(s) if self.hidden.is_none() => {
                self.text |= !s.trim().is_empty();
                for c in s.chars() {
                    match c {
                        '&' => self.out.push_str("&amp;"),
                        '<' => self.out.push_str("&lt;"),
                        '>' => self.out.push_str("&gt;"),
                        _ => self.out.push(c),
                    }
                }
                self.invalid = self.out.len() > MAX_MARKUP;
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn html(text: &str) -> Option<String> {
    let mut input = BufferQueue::default();
    input.push_back(text.into());
    let mut tokenizer = Tokenizer::new(StaticHtml::default(), Default::default());
    let _ = tokenizer.feed(&mut input);
    tokenizer.end();
    let result = tokenizer.sink;
    (result.text && !result.invalid).then_some(result.out)
}

// Rasterize locally with no image resolvers. Keep the font set only while rendering
// the batch, and skip font discovery for plots with labels converted to paths.
fn svg(source: String) -> Option<Output> {
    use resvg::{tiny_skia, usvg};
    let mut options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    if source.contains("<text") {
        options.fontdb_mut().load_system_fonts();
    }
    let tree = usvg::Tree::from_str(&source, &options).ok()?;
    if tree.root().children().is_empty() {
        return None;
    }
    let size = tree.size();
    let scale = (1280.0 / size.width()).min(1280.0 / size.height()).min(2.0);
    let mut pixels =
        tiny_skia::Pixmap::new((size.width() * scale).ceil() as u32, (size.height() * scale).ceil() as u32)?;
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixels.as_mut());
    Some(Output::Picture(Arc::new(Image::from_bytes(ImageFormat::Png, pixels.encode_png().ok()?))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tables_keep_structure_without_active_content_or_attributes() {
        let data = json!({"text/html": [
            "<style>td{color:red}</style><table class='dataframe'><tr><th>Label</th>",
            "<td onclick='example()'><a href='file:foo'>A &amp; B</a></td></tr></table>",
            "<script>ignored</script><img src='file:photo.jpg'>"
        ]});
        assert_eq!(
            preview(&data),
            Some(Output::Html("<table><tr><th>Label</th><td>A &amp; B</td></tr></table>".into()))
        );
        assert!(html("<script>ignored</script>").is_none());
        assert_eq!(html("&lt;img src=x&gt;").unwrap(), "&lt;img src=x&gt;");
        assert!(html(&"<div>".repeat(60)).is_none());
        assert!(limited(&json!(["abc", "def"]), 5).is_none());
    }

    #[test]
    fn vector_output_is_a_bounded_bitmap_and_external_images_are_ignored() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10000" height="2000"><rect width="100" height="100"/></svg>"#;
        let Some(Output::Picture(image)) = preview(&json!({"image/svg+xml":svg})) else { panic!() };
        assert_eq!(image.format, ImageFormat::Png);
        assert_eq!(image::load_from_memory(&image.bytes).unwrap().width(), 1280);
        let external =
            r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="file:photo.jpg" width="1" height="1"/></svg>"#;
        assert!(preview(&json!({"image/svg+xml":external})).is_none());
        assert!(preview(&json!({"image/svg+xml":"invalid"})).is_none());
    }

    #[test]
    fn accepts_png_and_jpeg_and_falls_back_to_plain_text() {
        for (mime, codec) in [("image/png", image::ImageFormat::Png), ("image/jpeg", image::ImageFormat::Jpeg)] {
            let mut file = std::io::Cursor::new(Vec::new());
            image::RgbImage::new(1, 1).write_to(&mut file, codec).unwrap();
            let encoded = base64::engine::general_purpose::STANDARD.encode(file.get_ref());
            let Some(Output::Picture(image)) = preview(&json!({(mime): [encoded, "\n"]})) else { panic!() };
            assert_eq!(image.bytes, *file.get_ref());
        }
        let raw = json!({"output_type":"display_data","data":{"image/jpeg":"bad","text/plain":"result"}});
        assert_eq!(super::super::outputs(&[raw]), [Output::Text { text: "result".into(), error: false }]);
    }
}
