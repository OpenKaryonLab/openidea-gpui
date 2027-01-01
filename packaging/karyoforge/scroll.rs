//! Validate an integer scroll against both finished scenes. An offset is
//! only a hint. Every primitive in both rectangles must agree before reuse.
use super::{Area, Redraw};
use gpui::{ScaledPixels, Scene, point, size};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shift {
    x: u32,
    src: u32,
    dst: u32,
    w: u32,
    h: u32,
}

fn area(x: u32, y: u32, w: u32, h: u32) -> Area {
    Area::new(
        point(ScaledPixels(x as f32), ScaledPixels(y as f32)),
        size(ScaledPixels(w as f32), ScaledPixels(h as f32)),
    )
}

fn plain(scene: &Scene, rect: Area) -> bool {
    let hits = |r: Area| !r.is_empty() && r.intersects(&rect);
    !scene
        .shadows
        .iter()
        .any(|s| hits(s.bounds.intersect(&s.content_mask.bounds)))
        && !scene
            .polychrome_sprites
            .iter()
            .any(|s| hits(s.bounds.intersect(&s.content_mask.bounds)))
        && !scene
            .underlines
            .iter()
            .any(|u| hits(u.bounds.intersect(&u.content_mask.bounds)))
        && !scene.paths.iter().any(|p| hits(p.painted_bounds()))
}

// Compare ordered paint operations over the source and destination, including
// their masks and depth. Only a fill spanning the whole band may stand still.
// A partial vertical mask can clip different rows after the translation.
fn same_background(
    old: &Scene,
    new: &Scene,
    band: Area,
    source: Area,
    target: Area,
    dy: i32,
) -> bool {
    if !plain(old, band) || !plain(new, band) {
        return false;
    }
    let hits = |rect: Area| {
        move |q: &&gpui::Quad| {
            let b = q.bounds.intersect(&q.content_mask.bounds);
            !b.is_empty() && b.intersects(&rect)
        }
    };
    let mut before = old.quads.iter().filter(hits(source));
    for b in new.quads.iter().filter(hits(target)) {
        let Some(mut a) = before.next().copied() else {
            return false;
        };
        if a.border_widths != Default::default()
            || a.corner_radii != Default::default()
            || a.background.as_solid().is_none()
            || a.content_mask.bounds.top() > band.top()
            || a.content_mask.bounds.bottom() < band.bottom()
        {
            return false;
        }
        if a.bounds.top() <= band.top() && a.bounds.bottom() >= band.bottom() && a == *b {
            continue;
        }
        if a.bounds.top().0.fract() != 0. || a.bounds.size.height.0.fract() != 0. {
            return false;
        }
        a.bounds.origin.y.0 += dy as f32;
        if a != *b {
            return false;
        }
    }
    before.next().is_none()
}

// Compare whole runs to distinguish a real displacement from individual
// repeated letters. Avoid a quadratic search in large or unrelated scenes.
fn hint(old: &Scene, new: &Scene) -> Option<i32> {
    macro_rules! search {
        ($items:ident) => {{
            let a = &old.$items;
            let b = &new.$items;
            if a.len() >= 32 && b.len() >= 32 {
                let mut votes = [0i32; 40];
                let mut count = 0;
                let stride = (a.len() / 41).max(1);
                for run in a.windows(10).step_by(stride).take(41) {
                    if count == votes.len() {
                        break;
                    }
                    let anchor = &run[0];
                    let Some(other) = b.windows(10).find(|candidate| {
                        candidate[0].tile == anchor.tile
                            && candidate[0].bounds.origin.x == anchor.bounds.origin.x
                            && candidate.iter().zip(run).all(|(i, j)| {
                                i.tile == j.tile
                                    && i.bounds.origin.x == j.bounds.origin.x
                                    && i.color == j.color
                            })
                    }) else {
                        continue;
                    };
                    let delta = other[0].bounds.top().0 - anchor.bounds.top().0;
                    if delta != 0. && delta.fract() == 0. && delta.abs() < 4096. {
                        votes[count] = delta as i32;
                        count += 1;
                    }
                }
                let votes = &votes[..count];
                if let Some(&v) = votes
                    .iter()
                    .max_by_key(|v| votes.iter().filter(|x| *x == *v).count())
                {
                    if votes.iter().filter(|&&x| x == v).count() >= 2 {
                        return Some(v);
                    }
                }
            }
        }};
    }
    search!(monochrome_sprites);
    search!(subpixel_sprites);
    None
}

impl Shift {
    pub(crate) fn delta(self) -> i32 {
        self.dst as i32 - self.src as i32
    }

    pub(crate) fn detect(
        old: &Scene,
        new: &Scene,
        clip: Redraw,
        previous: Option<i32>,
    ) -> Option<Self> {
        let Redraw::Clip(x, y, w, h) = clip else {
            return None;
        };
        // Limit the scratch image to two megapixels. The history owns it
        // and drops it on resize, format change or presentation failure.
        if w < 32 || h < 96 || u64::from(w) * u64::from(h) > 2_097_152 {
            return None;
        }
        // A reused hint never bypasses validation. Avoid scanning runs on
        // repeated wheel steps, and retry discovery on direction changes.
        if let Some(dy) = previous {
            if let Some(shift) = Self::find_band(old, new, x, y, w, h, dy) {
                return Some(shift);
            }
        }
        let dy = hint(old, new)?;
        if previous == Some(dy) {
            return None;
        }
        Self::find_band(old, new, x, y, w, h, dy)
    }

    fn find_band(
        old: &Scene,
        new: &Scene,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        dy: i32,
    ) -> Option<Self> {
        // Try the entire clip first, then omit the top and bottom edges
        // (e.g. rounded panels) and finally the stationary left gutter.
        // These are search heuristics only. Each band is checked independently.
        let margin = h / 32;
        let inset = (w / 3).min(h / 6);
        Self::validate(old, new, x, y, w, h, dy)
            .or_else(|| Self::validate(old, new, x, y + margin, w, h - margin * 2, dy))
            .or_else(|| {
                if w < 160 || h < 200 {
                    return None;
                }
                Self::validate(
                    old,
                    new,
                    x + inset,
                    y + margin,
                    w - inset,
                    h - margin * 2,
                    dy,
                )
            })
    }

    fn validate(old: &Scene, new: &Scene, x: u32, y: u32, w: u32, h: u32, dy: i32) -> Option<Self> {
        let distance = dy.unsigned_abs();
        if distance == 0 || distance > h / 2 {
            return None;
        }
        // Stay inside the fringe of the damage tracker.
        let y = y + 2;
        let h = h.checked_sub(4)?;
        let src = if dy > 0 { y } else { y + distance };
        let dst = if dy > 0 { y + distance } else { y };
        let band = area(x, y, w, h);
        let h = h.checked_sub(distance)?;
        let source = area(x, src, w, h);
        let target = area(x, dst, w, h);
        if !same_background(old, new, band, source, target, dy) {
            return None;
        }
        let mut matched = 0;
        macro_rules! check {
            ($items:ident) => {{
                let mut before = old.$items.iter().filter(|s| {
                    s.transformation
                        .transform_bounds(s.bounds)
                        .intersect(&s.content_mask.bounds)
                        .intersects(&source)
                });
                for b in new.$items.iter().filter(|s| {
                    s.transformation
                        .transform_bounds(s.bounds)
                        .intersect(&s.content_mask.bounds)
                        .intersects(&target)
                }) {
                    let mut a = *before.next()?;
                    if a.transformation != Default::default()
                        || a.bounds.top().0.fract() != 0.
                        || a.content_mask.bounds.top() > band.top()
                        || a.content_mask.bounds.bottom() < band.bottom()
                    {
                        return None;
                    }
                    a.bounds.origin.y.0 += dy as f32;
                    if a != *b {
                        return None;
                    }
                    matched += 1;
                }
                if before.next().is_some() {
                    return None;
                }
            }};
        }
        check!(monochrome_sprites);
        check!(subpixel_sprites);
        (matched >= 32).then_some(Self { x, src, dst, w, h })
    }

    pub(crate) fn target(self) -> Area {
        area(self.x, self.dst, self.w, self.h)
    }

    /// The validated target is always contained in its original clip.
    pub(crate) fn uncovered(
        self,
        x: u32,
        y: u32,
        w: u32,
        h: u32,
    ) -> impl Iterator<Item = (u32, u32, u32, u32)> {
        let right = self.x + self.w;
        let bottom = self.dst + self.h;
        debug_assert!(x <= self.x && right <= x + w && y <= self.dst && bottom <= y + h);
        [
            (x, y, w, self.dst - y),
            (x, bottom, w, y + h - bottom),
            (x, self.dst, self.x - x, self.h),
            (right, self.dst, x + w - right, self.h),
        ]
        .into_iter()
        .filter(|&(_, _, width, height)| width > 0 && height > 0)
    }

    pub(crate) fn capture(
        self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        scratch: &mut Option<wgpu::Texture>,
    ) {
        if scratch
            .as_ref()
            .is_none_or(|t| t.width() < self.w || t.height() < self.h)
        {
            *scratch = Some(device.create_texture(&wgpu::TextureDescriptor {
                label: Some("scroll_copy"),
                size: self.extent(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: texture.format(),
                usage: wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            }));
        }
        encoder.copy_texture_to_texture(
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d {
                    x: self.x,
                    y: self.src,
                    z: 0,
                },
                ..texture.as_image_copy()
            },
            scratch.as_ref().unwrap().as_image_copy(),
            self.extent(),
        );
    }

    fn extent(self) -> wgpu::Extent3d {
        wgpu::Extent3d {
            width: self.w,
            height: self.h,
            depth_or_array_layers: 1,
        }
    }

    pub(crate) fn restore(
        self,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        scratch: &wgpu::Texture,
    ) {
        encoder.copy_texture_to_texture(
            scratch.as_image_copy(),
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d {
                    x: self.x,
                    y: self.dst,
                    z: 0,
                },
                ..texture.as_image_copy()
            },
            self.extent(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rows(first: u32) -> Scene {
        let mut scene = Scene::default();
        for row in 0..12 {
            for col in 0..8 {
                scene.monochrome_sprites.push(gpui::MonochromeSprite {
                    order: 1,
                    animation: Default::default(),
                    bounds: area(4 + col * 8, 4 + row * 16, 7, 11),
                    color: gpui::red(),
                    transformation: gpui::TransformationMatrix::unit(),
                    content_mask: gpui::ContentMask {
                        bounds: area(0, 0, 80, 192),
                    },
                    tile: gpui::AtlasTile {
                        texture_id: gpui::AtlasTextureId {
                            index: 0,
                            kind: gpui::AtlasTextureKind::Monochrome,
                        },
                        tile_id: gpui::TileId(first + row),
                        padding: 0,
                        bounds: Default::default(),
                    },
                });
            }
        }
        scene
    }

    const CLIP: Redraw = Redraw::Clip(0, 0, 80, 192);
    #[test]
    fn both_directions_leave_exposed_rows_for_paint() {
        let a = rows(0);
        let b = rows(2);
        let up = Shift::detect(&a, &b, CLIP, None).unwrap();
        assert_eq!((up.src, up.dst, up.h), (34, 2, 156));
        let down = Shift::detect(&b, &a, CLIP, Some(up.delta())).unwrap();
        assert_eq!((down.src, down.dst, down.h), (2, 34, 156));
        let mut out = Scene::default();
        CLIP.filter(&b, &mut out, Some(up));
        assert_eq!(out.monochrome_sprites, b.monochrome_sprites[72..]);
    }

    #[test]
    fn uncovered_strips_partition_the_clip_around_the_destination() {
        for (x, dst, w, h) in [(5, 9, 8, 6), (3, 7, 12, 8), (6, 8, 9, 7), (3, 7, 12, 6)] {
            let band = Shift {
                x,
                src: 8,
                dst,
                w,
                h,
            };
            let mut visits = [[0; 12]; 8];
            for (left, top, width, height) in band.uncovered(3, 7, 12, 8) {
                assert!(width > 0 && height > 0);
                for row in top..top + height {
                    for col in left..left + width {
                        visits[(row - 7) as usize][(col - 3) as usize] += 1;
                    }
                }
            }
            for (row, line) in visits.iter().enumerate() {
                for (col, &count) in line.iter().enumerate() {
                    let copied = (x..x + w).contains(&(col as u32 + 3))
                        && (dst..dst + h).contains(&(row as u32 + 7));
                    assert_eq!(count, i32::from(!copied));
                }
            }
        }
    }

    #[test]
    fn inline_fills_move_with_text_in_both_directions() {
        let with_hints = |first| {
            let mut s = rows(first);
            for row in 0..12 {
                s.quads.push(gpui::Quad {
                    bounds: area(8, row * 16, 23, 16),
                    content_mask: gpui::ContentMask {
                        bounds: area(0, 0, 80, 192),
                    },
                    background: gpui::rgba(0x45456720).into(),
                    ..Default::default()
                });
            }
            s
        };
        let a = with_hints(0);
        let b = with_hints(2);
        for (old, new, delta) in [(&a, &b, -32), (&b, &a, 32)] {
            assert_eq!(Shift::detect(old, new, CLIP, None).unwrap().delta(), delta);
        }
        for change in 0..7 {
            let mut changed = with_hints(2);
            let item = &mut changed.quads[4];
            match change {
                0 => item.order = 2,
                1 => item.bounds.origin.x.0 += 1.,
                2 => item.background = gpui::red().into(),
                3 => item.content_mask.bounds = area(0, 70, 80, 122),
                4 => item.bounds.origin.y.0 += 0.25,
                5 => item.border_widths.top = ScaledPixels(1.),
                _ => {
                    changed.quads.remove(4);
                }
            }
            assert!(Shift::detect(&a, &changed, CLIP, Some(-32)).is_none());
        }
    }

    #[test]
    fn matching_partial_masks_can_clip_different_parts_of_an_inline_fill() {
        let mut a = rows(0);
        let mut b = rows(2);
        for (scene, top) in [(&mut a, 96), (&mut b, 64)] {
            scene.quads.push(gpui::Quad {
                bounds: area(8, top, 23, 16),
                content_mask: gpui::ContentMask {
                    bounds: area(0, 70, 80, 122),
                },
                background: gpui::rgba(0x45456720).into(),
                ..Default::default()
            });
        }
        assert!(Shift::detect(&a, &b, CLIP, Some(-32)).is_none());
    }

    #[test]
    fn fixed_overlay_must_not_move_with_text() {
        let mut a = rows(0);
        let mut b = rows(2);
        let bounds = area(0, 40, 80, 40);
        let q = gpui::Quad {
            bounds,
            content_mask: gpui::ContentMask { bounds },
            background: gpui::rgb(0x454567).into(),
            ..Default::default()
        };
        a.quads.push(q);
        b.quads.push(q);
        assert!(Shift::detect(&a, &b, CLIP, Some(-32)).is_none());
    }

    #[test]
    fn reject_changed_content_and_non_integral_motion() {
        let a = rows(0);
        for change in 0..6 {
            let mut b = rows(2);
            let item = &mut b.monochrome_sprites[33];
            match change {
                0 => item.color = gpui::blue(),
                1 => item.bounds.origin.y.0 += 0.25,
                2 => item.content_mask.bounds = area(0, 0, 80, 60),
                3 => item.order = 2,
                4 => {
                    b.monochrome_sprites.remove(33);
                }
                _ => b.monochrome_sprites.reverse(),
            }
            assert!(Shift::detect(&a, &b, CLIP, Some(-32)).is_none());
        }
        assert!(Shift::detect(&a, &rows(2), Redraw::Full, None).is_none());
        assert!(Shift::detect(&a, &rows(7), CLIP, None).is_none());
    }
}
