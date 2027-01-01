//! Retained colour for CPU adapters. Never rely on swapchain preservation.
use gpui::{Bounds, ScaledPixels, Scene};

type Area = Bounds<ScaledPixels>;

#[path = "scroll.rs"]
mod scroll;
use scroll::Shift;

/// Keep ordering significant. A deletion exposes whatever was behind the old
/// primitive, so both sides of each change contribute to the dirty area.
fn compare<T: PartialEq>(old: &[T], new: &[T], bounds: impl Fn(&T) -> Area, dirty: &mut Damage) -> usize {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if prefix == old.len() && prefix == new.len() {
        return prefix;
    }
    let before = &old[prefix..];
    let after = &new[prefix..];
    let mut add = |item: &T| dirty.add(bounds(item));
    if before.len() == after.len() {
        for (a, b) in before.iter().zip(after) {
            if a != b {
                add(a);
                add(b);
            }
        }
    } else {
        let suffix = before.iter().rev().zip(after.iter().rev()).take_while(|(a, b)| a == b).count();
        before[..before.len() - suffix].iter().for_each(&mut add);
        after[..after.len() - suffix].iter().for_each(&mut add);
    }
    prefix
}

// Group a distant moving scrollbar separately from the editor text.
// Never replay two overlapping scissors (blending would happen twice).
#[derive(Default, Debug)]
struct Damage {
    left: Area,
    right: Area,
    split: f32,
}

impl Damage {
    fn add(&mut self, area: Area) {
        let side = if area.left().0 >= self.split { &mut self.right } else { &mut self.left };
        *side = side.join(&area);
    }

    fn plan(&self, scene: &Scene, width: u32, height: u32) -> [Redraw; 2] {
        let gap = self.right.left().0 - self.left.right().0;
        if !self.left.is_empty() && !self.right.is_empty() && gap > 0.18 * width as f32 && gap > 4. {
            let pair = [self.left, self.right].map(|a| redraw(scene, a, width, height));
            if let [Redraw::Clip(..), Redraw::Clip(..)] = pair {
                return pair;
            }
        }
        [redraw(scene, self.left.join(&self.right), width, height), Redraw::Reuse]
    }
}

fn changes(
    prev: &mut Scene, scene: &Scene, width: u32, height: u32, allow_shift: bool, hint: Option<i32>,
) -> (Damage, [Redraw; 2], Option<Shift>) {
    let mut dirty = Damage { split: width as f32 * 0.9, ..Default::default() };
    // Finish all comparisons before overwriting the old scene. Keep the
    // unchanged prefixes in place to avoid re-copying static window chrome.
    macro_rules! diff {
        ($($items:ident => $bounds:expr),+ $(,)?) => {{
            $(let $items = compare(&prev.$items, &scene.$items, $bounds, &mut dirty);)+
            let plan = dirty.plan(scene, width, height);
            let shift = if allow_shift {
                Shift::detect(prev, scene, plan[0], hint)
            } else {
                None
            };
            $(
                prev.$items.truncate($items);
                prev.$items.extend_from_slice(&scene.$items[$items..]);
            )+
            (dirty, plan, shift)
        }};
    }
    diff! {
        quads => |q| q.bounds.intersect(&q.content_mask.bounds),
        shadows => |s| s.bounds.intersect(&s.content_mask.bounds),
        paths => |p| p.painted_bounds(),
        underlines => |u| u.bounds.intersect(&u.content_mask.bounds),
        monochrome_sprites => |s| s.transformation.transform_bounds(s.bounds).intersect(&s.content_mask.bounds),
        subpixel_sprites => |s| s.transformation.transform_bounds(s.bounds).intersect(&s.content_mask.bounds),
        polychrome_sprites => |s| s.bounds.intersect(&s.content_mask.bounds),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Redraw {
    Full,
    Reuse,
    Clip(u32, u32, u32, u32),
}

fn redraw(scene: &Scene, dirty: Area, width: u32, height: u32) -> Redraw {
    if dirty.is_empty() {
        return Redraw::Reuse;
    }
    let [l, t, r, b] = [dirty.left().0, dirty.top().0, dirty.right().0, dirty.bottom().0];
    if ![l, t, r, b].iter().all(|n| n.is_finite()) {
        return Redraw::Full;
    }
    let x = (l.floor() - 1.) as u32;
    let y = (t.floor() - 1.) as u32;
    let right = ((r.ceil() + 1.) as u32).min(width);
    let bottom = ((b.ceil() + 1.) as u32).min(height);
    if x >= right || y >= bottom {
        return Redraw::Reuse;
    }
    // Load instead of clear only where the opaque depth prepass replaces
    // every retained pixel. Match is_opaque_rectangle in shaders.wgsl.
    if cover(scene, x, y, right, bottom).is_some() {
        Redraw::Clip(x, y, right - x, bottom - y)
    } else {
        Redraw::Full
    }
}

// Opaque quads are drawn back to front in scene order, with the depth
// prepass visiting the frontmost one first. No earlier quad can contribute
// inside the scissor once a single such rectangle covers the entire region.
fn cover(scene: &Scene, x: u32, y: u32, right: u32, bottom: u32) -> Option<usize> {
    scene.quads.iter().rposition(|q| {
        let a = q.bounds.intersect(&q.content_mask.bounds);
        a.left().0 <= x as f32
            && a.top().0 <= y as f32
            && a.right().0 >= right as f32
            && a.bottom().0 >= bottom as f32
            && q.corner_radii == Default::default()
            && q.border_widths == Default::default()
            && q.background.as_solid().is_some_and(|c| c.is_opaque())
    })
}

impl Redraw {
    /// Discard off-scissor primitives before upload. The original order of all
    /// survivors is preserved, including relative depth of the opaque quads.
    pub fn filter(self, src: &Scene, dst: &mut Scene, shift: Option<Shift>) {
        let Self::Clip(x, y, w, h) = self else { return };
        use gpui::{point, size};
        let area = Area::new(
            point(ScaledPixels(x as f32 - 1.), ScaledPixels(y as f32 - 1.)),
            size(ScaledPixels(w as f32 + 2.), ScaledPixels(h as f32 + 2.)),
        );
        dst.clear();
        let copied = shift.map(Shift::target);
        let visible = |b: Area| area.intersects(&b) && !copied.is_some_and(|r| {
            b.left() >= r.left() && b.right() <= r.right() && b.top() >= r.top() && b.bottom() <= r.bottom()
        });
        macro_rules! keep {
            ($kind:ident, $bounds:expr) => {
                dst.$kind.extend(src.$kind.iter().filter(|s| visible(($bounds)(s))).cloned())
            };
        }
        let first = cover(src, x, y, x + w, y + h).unwrap_or(0);
        dst.quads.extend(src.quads[first..].iter().filter(|q| area.intersects(&q.bounds)).cloned());
        keep!(shadows, |s: &gpui::Shadow| s.bounds);
        keep!(paths, |p: &gpui::PaintedPath| p.painted_bounds());
        keep!(underlines, |u: &gpui::Underline| u.bounds);
        keep!(monochrome_sprites, |s: &gpui::MonochromeSprite| s.transformation.transform_bounds(s.bounds));
        keep!(subpixel_sprites, |s: &gpui::SubpixelSprite| s.transformation.transform_bounds(s.bounds));
        keep!(polychrome_sprites, |s: &gpui::PolychromeSprite| s.bounds);
    }
}

pub(super) struct History {
    pub(super) shift: Option<Shift>,
    previous_delta: Option<i32>,
    // The tight staging buffer belongs to this particular retained texture.
    pub(super) packed_clip: Option<Redraw>,
    pub(super) packed_dirty: bool,
    pub(super) scratch: Option<wgpu::Texture>,
    pub(super) scroll: bool,
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    previous: Scene,
    atlas_revision: u64,
    trace: bool,
}

impl History {
    pub fn prepare(
        slot: &mut Option<Self>,
        device: &wgpu::Device,
        frame: &wgpu::Texture,
        scene: &Scene,
        revision: u64,
    ) -> [Redraw; 2] {
        // The swapchain path needs all the pixels in the texture, even when
        // the direct presenter last sent a band assembled in host memory.
        if let Some(history) = slot {
            history.packed_clip = None;
            if history.packed_dirty {
                *slot = None;
            }
        }
        if !frame.usage().contains(wgpu::TextureUsages::COPY_DST) {
            *slot = None;
            return [Redraw::Full, Redraw::Reuse];
        }
        Self::plan(slot, device, frame.size(), frame.format(), scene, revision)
    }

    pub fn plan(
        slot: &mut Option<Self>,
        device: &wgpu::Device,
        size: wgpu::Extent3d,
        format: wgpu::TextureFormat,
        scene: &Scene,
        revision: u64,
    ) -> [Redraw; 2] {
        if !scene.surfaces.is_empty()
            || !scene.native_views.is_empty()
            || u64::from(size.width) * u64::from(size.height) > 4096 * 2160
        {
            *slot = None;
            return [Redraw::Full, Redraw::Reuse];
        }
        let reset = slot.as_ref().is_none_or(|h| h.texture.size() != size || h.texture.format() != format);
        if reset {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("retained_frame"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            });
            *slot = Some(Self {
                view: texture.create_view(&Default::default()),
                texture,
                previous: Scene::default(),
                shift: None,
                previous_delta: None,
                packed_clip: None,
                packed_dirty: false,
                scratch: None,
                scroll: gpui::software_rendering::scroll_copy(),
                atlas_revision: revision,
                trace: std::env::var_os("KARYOFORGE_DAMAGE_TRACE").is_some(),
            });
        }
        let h = slot.as_mut().unwrap();
        let (dirty, plan, shift) = changes(&mut h.previous, scene, size.width, size.height,
            h.scroll && !reset && revision == h.atlas_revision, h.previous_delta);
        h.previous_delta = shift.map(Shift::delta);
        h.shift = shift;
        let mode = if reset || revision != h.atlas_revision {
            [Redraw::Full, Redraw::Reuse]
        } else {
            plan
        };
        if h.trace {
            eprintln!("damage {mode:?} revision={revision} dirty={dirty:?} shift={shift:?}");
        }
        h.atlas_revision = revision;
        mode
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ContentMask, Quad, point, rgb, size};

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Area {
        Area::new(point(ScaledPixels(x), ScaledPixels(y)), size(ScaledPixels(w), ScaledPixels(h)))
    }

    fn quad(bounds: Area) -> Quad {
        Quad { bounds, content_mask: ContentMask { bounds }, background: rgb(0x243546).into(), ..Default::default() }
    }

    #[test]
    fn disjoint_damage_only_splits_across_a_wide_gap() {
        let mut scene = Scene::default();
        scene.quads.push(quad(rect(0., 0., 1000., 700.)));
        let mut d = Damage { split: 900., ..Default::default() };
        d.add(rect(300., 30., 150., 200.));
        d.add(rect(950., 50., 5., 12.));
        assert_eq!(d.plan(&scene, 1000, 700), [Redraw::Clip(299, 29, 152, 202), Redraw::Clip(949, 49, 7, 14)]);
        d.add(rect(440., 20., 530., 220.));
        assert_eq!(d.plan(&scene, 1000, 700), [Redraw::Clip(299, 19, 672, 222), Redraw::Reuse]);
    }

    #[test]
    fn insertion_deletion_and_reordering() {
        let a = rect(2., 2., 6., 6.);
        let b = rect(10., 10., 2., 2.);
        let c = rect(55., 60., 9., 8.);
        let mut old = vec![a, c];
        let mut step = |new: &[Area]| {
            let mut dirty = Damage::default();
            let prefix = compare(&old, new, |q| *q, &mut dirty);
            old.truncate(prefix);
            old.extend_from_slice(&new[prefix..]);
            dirty.left.join(&dirty.right)
        };
        assert_eq!(step(&[a, b, c]), b);
        assert!(step(&[a, b, c]).is_empty());
        assert_eq!(step(&[b, a, c]), a.join(&b));
        assert_eq!(step(&[a, c]), b);
        assert_eq!(step(&[]), a.join(&c));
    }

    #[test]
    fn same_location_new_paint_and_motion() {
        let mut scene = Scene::default();
        let mut previous = Scene::default();
        let a = rect(5., 30., 18., 4.);
        let b = rect(6., 22., 18., 4.);
        scene.quads.push(quad(a));
        assert_eq!(changes(&mut previous, &scene, 100, 100, false, None).0.left, a);
        assert!(changes(&mut previous, &scene, 100, 100, false, None).0.left.is_empty());
        scene.quads[0].background = rgb(0xffffff).into();
        assert_eq!(changes(&mut previous, &scene, 100, 100, false, None).0.left, a);
        scene.quads[0] = quad(b);
        assert_eq!(changes(&mut previous, &scene, 100, 100, false, None).0.left, a.join(&b));
    }

    #[test]
    fn filter_keeps_the_front_cover_and_all_overlays() {
        let mut scene = Scene::default();
        let mut clipped = Scene::default();
        let bg = quad(rect(0., 0., 100., 80.));
        let panel = quad(rect(5., 5., 80., 60.));
        let overlay = Quad { background: Default::default(), ..panel };
        let icon = quad(rect(30., 15., 4., 4.));
        scene.quads.extend([bg, panel, overlay, icon]);
        let clip = Redraw::Clip(10, 10, 30, 20);
        clip.filter(&scene, &mut clipped, None);
        assert_eq!(clipped.quads, [panel, overlay, icon]);
        scene.quads[1].content_mask.bounds = rect(11., 10., 29., 20.);
        clip.filter(&scene, &mut clipped, None);
        assert_eq!(clipped.quads, scene.quads);
    }

    #[test]
    fn requires_opaque_coverage_including_fringe() {
        let mut scene = Scene::default();
        let area = rect(3.2, 4.7, 11., 5.);
        assert_eq!(redraw(&scene, area, 100, 80), Redraw::Full);
        scene.quads.push(quad(rect(0., 0., 100., 80.)));
        assert_eq!(redraw(&scene, area, 100, 80), Redraw::Clip(2, 3, 14, 8));
        assert_eq!(redraw(&scene, rect(-2., 76., 7., 6.), 100, 80), Redraw::Clip(0, 75, 6, 5));
        assert_eq!(redraw(&scene, rect(120., 6., 7., 6.), 100, 80), Redraw::Reuse);
        scene.quads[0].content_mask.bounds = area;
        assert_eq!(redraw(&scene, area, 100, 80), Redraw::Full);
        scene.quads[0] = Quad { background: Default::default(), ..quad(rect(0., 0., 100., 80.)) };
        assert_eq!(redraw(&scene, area, 100, 80), Redraw::Full);
    }
}
