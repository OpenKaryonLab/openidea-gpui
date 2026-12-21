//! OpenIDEA: replay already rasterized glyphs of unchanged, fully visible editor rows.
use super::Window;
use crate::{
    App, Bounds, ContentMask, MonochromeSprite, PaintOperation, Pixels, Point, Primitive, Result, ScaledPixels,
    ShapedLine, SubpixelSprite, TextAlign, TextRenderingMode, WindowId, px, util::round_half_toward_zero,
};
use std::{cell::RefCell, ops::Deref, sync::LazyLock};

/// A shaped editor row and its most recent glyph draw commands.
/// Layout and decorations are immutable for the lifetime of this object.
pub struct EditorRow {
    line: ShapedLine,
    paint: RefCell<Option<Recording>>,
}

impl Deref for EditorRow {
    type Target = ShapedLine;
    fn deref(&self) -> &ShapedLine {
        &self.line
    }
}

#[derive(PartialEq)]
struct Key {
    window: WindowId,
    epoch: u64,
    generation: usize,
    scale: f32,
    x: Pixels,
    height: Pixels,
    mask: Bounds<Pixels>,
    opacity: f32,
    mode: TextRenderingMode,
    subpixel: bool,
}

enum Glyph {
    Mono(MonochromeSprite),
    Subpixel(SubpixelSprite),
}

struct Recording {
    key: Key,
    baseline: f32,
    glyphs: Vec<Glyph>,
}

impl Recording {
    fn capture(key: Key, baseline: f32, ops: &[PaintOperation]) -> Option<Self> {
        let [PaintOperation::StartLayer, body @ .., PaintOperation::EndLayer] = ops else { return None };
        if body.is_empty() || body.len() > 256 {
            return None;
        }
        let mut glyphs = Vec::with_capacity(body.len());
        for op in body {
            let (glyph, bounds, mask) = match op {
                PaintOperation::Primitive(Primitive::MonochromeSprite(s)) => {
                    (Glyph::Mono(*s), s.bounds, s.content_mask)
                }
                PaintOperation::Primitive(Primitive::SubpixelSprite(s)) => {
                    (Glyph::Subpixel(*s), s.bounds, s.content_mask)
                }
                _ => return None,
            };
            if !inside(bounds, mask, 0.) {
                return None;
            }
            glyphs.push(glyph);
        }
        Some(Self { key, baseline, glyphs })
    }

    fn replay(&self, key: &Key, baseline: f32, window: &mut Window) -> bool {
        if self.key != *key {
            return false;
        }
        let dy = baseline - self.baseline;
        // A clipped edge row always goes through normal painting.
        if self.glyphs.iter().any(|g| match g {
            Glyph::Mono(s) => !inside(s.bounds, s.content_mask, dy),
            Glyph::Subpixel(s) => !inside(s.bounds, s.content_mask, dy),
        }) {
            return false;
        }
        window.paint_layer(|window| {
            let scene = &mut window.next_frame.scene;
            for g in &self.glyphs {
                match *g {
                    Glyph::Mono(mut s) => {
                        s.bounds.origin.y.0 += dy;
                        scene.insert_primitive(s);
                    }
                    Glyph::Subpixel(mut s) => {
                        s.bounds.origin.y.0 += dy;
                        scene.insert_primitive(s);
                    }
                }
            }
        });
        true
    }
}

fn inside(bounds: Bounds<ScaledPixels>, mask: ContentMask<ScaledPixels>, dy: f32) -> bool {
    bounds.top().0 + dy >= mask.bounds.top().0 && bounds.bottom().0 + dy <= mask.bounds.bottom().0
}

impl EditorRow {
    /// Wrap one immutable shaped line.
    pub fn new(line: ShapedLine) -> Self {
        Self { line, paint: RefCell::default() }
    }

    /// Paint the row or replay its glyphs at a new vertical origin.
    pub fn paint_row(
        &self,
        origin: Point<Pixels>,
        height: Pixels,
        align: TextAlign,
        width: Option<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<()> {
        static ENABLED: LazyLock<bool> = LazyLock::new(|| std::env::var_os("KARYOFORGE_NO_ROW_REPLAY").is_none());
        let ordinary = |w: &mut Window, cx: &mut App| self.line.paint(origin, height, align, width, w, cx);
        let mask = window.content_mask().bounds;
        if !*ENABLED
            || align != TextAlign::Left
            || self.line.text.len() > 512
            || height <= px(0.)
            || origin.y < mask.top() + height
            || origin.y + height * 2. > mask.bottom()
            || self.line.decoration_runs.iter().any(|r| r.underline.is_some() || r.strikethrough.is_some())
        {
            return ordinary(window, cx);
        }
        let Some(epoch) = window.sprite_atlas.glyph_epoch() else { return ordinary(window, cx) };
        let scale = window.scale_factor();
        let key = Key {
            window: window.window_handle().window_id(),
            epoch,
            generation: window.text_system().font_generation(),
            scale,
            x: origin.x,
            height,
            mask,
            opacity: window.element_opacity(),
            mode: window.text_rendering_mode.get(),
            subpixel: window.platform_window.is_subpixel_rendering_supported()
                && window.platform_window.background_appearance() == crate::WindowBackgroundAppearance::Opaque,
        };
        // Same rounding as paint_glyph. All accepted glyphs share this baseline.
        let offset = (height - self.line.ascent - self.line.descent) / 2. + self.line.ascent;
        let baseline = round_half_toward_zero(f32::from(origin.y + offset) * scale);
        if self.paint.borrow().as_ref().is_some_and(|p| p.replay(&key, baseline, window)) {
            return Ok(());
        }
        if self.line.runs.iter().flat_map(|r| &r.glyphs).any(|g| g.is_emoji || g.position.y != px(0.)) {
            return ordinary(window, cx);
        }
        let start = window.next_frame.scene.len();
        ordinary(window, cx)?;
        *self.paint.borrow_mut() =
            Recording::capture(key, baseline, &window.next_frame.scene.paint_operations[start..]);
        Ok(())
    }
}
