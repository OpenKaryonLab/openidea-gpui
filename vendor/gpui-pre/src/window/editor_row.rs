//! OpenIDEA: replay already rasterized glyphs of unchanged, fully visible editor rows.
use super::Window;
use crate::{
    App, Bounds, GlyphRow, Pixels, Point, Result, ShapedLine, TextAlign, TextRenderingMode, WindowId, px,
    util::round_half_toward_zero,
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

struct Recording {
    key: Key,
    baseline: f32,
    row: std::rc::Rc<GlyphRow>,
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
        static TRACE: LazyLock<bool> = LazyLock::new(|| std::env::var_os("KARYOFORGE_TRACE_ROWS").is_some());
        if let Some(recording) = self.paint.borrow().as_ref()
            && recording.key == key
            && window.next_frame.scene.replay_row(&recording.row, baseline - recording.baseline)
        {
            if *TRACE {
                eprintln!("editor-row replay");
            }
            return Ok(());
        }
        if self.line.runs.iter().flat_map(|r| &r.glyphs).any(|g| g.is_emoji || g.position.y != px(0.)) {
            return ordinary(window, cx);
        }
        let start = window.next_frame.scene.len();
        ordinary(window, cx)?;
        let row = GlyphRow::capture(&window.next_frame.scene.paint_operations[start..]);
        if *TRACE {
            eprintln!("editor-row capture {}", row.is_some());
        }
        *self.paint.borrow_mut() = row.map(|row| Recording { key, baseline, row });
        Ok(())
    }
}
