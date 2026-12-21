//! Retained colour for CPU adapters. Never rely on swapchain preservation.
use gpui::{Bounds, ScaledPixels, Scene};

type Area = Bounds<ScaledPixels>;

/// Keep ordering significant. A deletion exposes whatever was behind the old
/// primitive, so both sides of each change contribute to the dirty area.
fn compare<T: Clone + PartialEq>(old: &mut Vec<T>, new: &[T], bounds: impl Fn(&T) -> Area, dirty: &mut Area) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if prefix == old.len() && prefix == new.len() {
        return;
    }
    let before = &old[prefix..];
    let after = &new[prefix..];
    let mut add = |item: &T| *dirty = dirty.join(&bounds(item));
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
    old.truncate(prefix);
    old.extend_from_slice(after);
}

fn changes(prev: &mut Scene, scene: &Scene) -> Area {
    let mut dirty = Area::default();
    macro_rules! diff {
        ($items:ident, $bounds:expr) => {
            compare(&mut prev.$items, &scene.$items, $bounds, &mut dirty)
        };
    }
    diff!(quads, |q| q.bounds);
    diff!(shadows, |s| s.bounds);
    diff!(paths, |p| p.painted_bounds());
    diff!(underlines, |u| u.bounds);
    diff!(monochrome_sprites, |s| s.transformation.transform_bounds(s.bounds));
    diff!(subpixel_sprites, |s| s.transformation.transform_bounds(s.bounds));
    diff!(polychrome_sprites, |s| s.bounds);
    dirty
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
    let covered = scene.quads.iter().any(|q| {
        let a = q.bounds.intersect(&q.content_mask.bounds);
        a.left().0 <= x as f32
            && a.top().0 <= y as f32
            && a.right().0 >= right as f32
            && a.bottom().0 >= bottom as f32
            && q.corner_radii == Default::default()
            && q.border_widths == Default::default()
            && q.background.as_solid().is_some_and(|c| c.is_opaque())
    });
    if covered { Redraw::Clip(x, y, right - x, bottom - y) } else { Redraw::Full }
}

pub(super) struct History {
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
    ) -> Redraw {
        let size = frame.size();
        if !frame.usage().contains(wgpu::TextureUsages::COPY_DST)
            || !scene.surfaces.is_empty()
            || !scene.native_views.is_empty()
            || u64::from(size.width) * u64::from(size.height) > 4096 * 2160
        {
            *slot = None;
            return Redraw::Full;
        }
        let reset = slot.as_ref().is_none_or(|h| h.texture.size() != size || h.texture.format() != frame.format());
        if reset {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("retained_frame"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: frame.format(),
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            *slot = Some(Self {
                view: texture.create_view(&Default::default()),
                texture,
                previous: Scene::default(),
                atlas_revision: revision,
                trace: std::env::var_os("KARYOFORGE_DAMAGE_TRACE").is_some(),
            });
        }
        let h = slot.as_mut().unwrap();
        let dirty = changes(&mut h.previous, scene);
        let mode = if reset || revision != h.atlas_revision {
            Redraw::Full
        } else {
            redraw(scene, dirty, size.width, size.height)
        };
        if h.trace {
            eprintln!("damage {mode:?} revision={revision} dirty={dirty:?}");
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
    fn insertion_deletion_and_reordering() {
        let a = rect(2., 2., 6., 6.);
        let b = rect(10., 10., 2., 2.);
        let c = rect(55., 60., 9., 8.);
        let mut old = vec![a, c];
        let mut step = |new: &[Area]| {
            let mut dirty = Area::default();
            compare(&mut old, new, |q| *q, &mut dirty);
            dirty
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
        assert_eq!(changes(&mut previous, &scene), a);
        assert!(changes(&mut previous, &scene).is_empty());
        scene.quads[0].background = rgb(0xffffff).into();
        assert_eq!(changes(&mut previous, &scene), a);
        scene.quads[0] = quad(b);
        assert_eq!(changes(&mut previous, &scene), a.join(&b));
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
