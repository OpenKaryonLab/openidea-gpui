//! The image diff (`ImageDiff.tsx`): a changed PNG, JPEG, GIF, WebP, BMP or SVG shows as the two pictures, side by
//! side, as a swipe between them, as an onion skin of the new one over the old, or as the pixels that changed. The
//! chosen view is remembered. An added or deleted image has
//! one side only.

use crate::theme::{self, metrics};
use base64::Engine as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::slider::{Slider, SliderEvent, SliderState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MODE_KEY: &str = "image-diff-mode";
/// Larger pictures are not compared pixel by pixel.
const MAX_SIDE: u32 = 16_384;
const MAX_PIXELS: u64 = 8_388_608;

/// The largest box the pictures are shown in; smaller pictures keep their size.
const MAX_W: f32 = 640.;
const MAX_H: f32 = 420.;
/// A picture whose size cannot be read from its header (SVG) is shown in a box of this size.
const FALLBACK: (u32, u32) = (256, 256);

pub fn is_image(path: &Path) -> bool {
    ide_vfs::image_mime(path).is_some()
}

/// The bytes of a `data:` URL and the format its type names.
pub fn decode_data_url(url: &str) -> Option<(ImageFormat, Vec<u8>)> {
    let (head, body) = url.strip_prefix("data:")?.split_once(',')?;
    let mime = head.strip_suffix(";base64")?;
    let format = ImageFormat::from_mime_type(mime)?;
    Some((format, base64::engine::general_purpose::STANDARD.decode(body).ok()?))
}

/// One side of the diff: the picture, its size in pixels and in bytes.
#[derive(Clone)]
pub struct Picture {
    pub image: Arc<Image>,
    pub size: (u32, u32),
    pub bytes: usize,
}

impl Picture {
    pub fn new(format: ImageFormat, bytes: Vec<u8>) -> Self {
        let size = imagesize::blob_size(&bytes)
            .ok()
            .map(|s| (s.width as u32, s.height as u32))
            .filter(|(w, h)| *w > 0 && *h > 0)
            .unwrap_or(FALLBACK);
        let len = bytes.len();
        Self { image: Arc::new(Image::from_bytes(format, bytes)), size, bytes: len }
    }

    fn label(&self) -> String {
        let kb = self.bytes as f64 / 1024.;
        let amount = if kb < 1. { format!("{} B", self.bytes) } else { format!("{kb:.1} KB") };
        format!("{} \u{d7} {} px \u{b7} {amount}", self.size.0, self.size.1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ImageMode {
    SideBySide,
    Swipe,
    Onion,
    Difference,
}

/// A decoded picture: BGRA bytes, `width` × `height`.
struct Pixels4<'a> {
    width: u32,
    height: u32,
    data: &'a [u8],
}

impl Pixels4<'_> {
    fn at(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        let i = 4 * (y as usize * self.width as usize + x as usize);
        (x < self.width && y < self.height).then(|| self.data.get(i..i + 4)?.try_into().ok()).flatten()
    }
}

/// The mask of the pixels that differ, over the new picture in grey, and how many there are. Both pictures start at
/// the top left; where only one of them has a pixel it counts as changed.
fn difference(old: &Pixels4, new: &Pixels4) -> (u32, u32, Vec<u8>, usize) {
    let (width, height) = (old.width.max(new.width), old.height.max(new.height));
    let mut mask = Vec::with_capacity(4 * width as usize * height as usize);
    let mut changed = 0;
    for y in 0..height {
        for x in 0..width {
            match (old.at(x, y), new.at(x, y)) {
                (None, None) => mask.extend([0; 4]),
                (a, Some(b)) if a == Some(b) => {
                    let light = (u32::from(b[0]) + 2 * u32::from(b[1]) + u32::from(b[2])) / 4;
                    let grey = (90 + light * 2 / 5) as u8;
                    mask.extend([grey, grey, grey, b[3]]);
                }
                _ => {
                    changed += 1;
                    mask.extend([141, 48, 240, 255]);
                }
            }
        }
    }
    (width, height, mask, changed)
}

/// What the Difference view shows.
enum Mask {
    Reading,
    Ready(Arc<RenderImage>, usize),
    Failed(&'static str),
}

fn mask_of(old: &Image, new: &Image, renderer: SvgRenderer) -> Mask {
    const FAILED: Mask = Mask::Failed("Pixel differences unavailable");
    let (Ok(old), Ok(new)) = (old.to_image_data(renderer.clone()), new.to_image_data(renderer)) else { return FAILED };
    let (a, b) = (old.size(0), new.size(0));
    let side = |v: DevicePixels| v.0.max(0) as u32;
    let (w, h) = (side(a.width).max(side(b.width)), side(a.height).max(side(b.height)));
    if w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Mask::Failed("Image dimensions exceed the pixel comparison limit");
    }
    let (Some(x), Some(y)) = (old.as_bytes(0), new.as_bytes(0)) else { return FAILED };
    let (w, h, mask, changed) = difference(
        &Pixels4 { width: side(a.width), height: side(a.height), data: x },
        &Pixels4 { width: side(b.width), height: side(b.height), data: y },
    );
    match image::RgbaImage::from_raw(w, h, mask) {
        Some(mask) => Mask::Ready(Arc::new(RenderImage::new([image::Frame::new(mask)])), changed),
        None => FAILED,
    }
}

pub struct ImageDiff {
    pub old: Option<Picture>,
    pub new: Option<Picture>,
    labels: (String, String),
    mode: ImageMode,
    /// The data folder of the app, where the chosen view is remembered.
    data: PathBuf,
    mask: Option<Mask>,
    comparing: Option<Task<()>>,
    /// The swipe line, or the opacity of the new picture, from 0 to 1.
    split: f32,
    slider: Entity<SliderState>,
    _slider: Subscription,
}

impl ImageDiff {
    pub fn new(
        old: Option<Picture>,
        new: Option<Picture>,
        labels: (String, String),
        data: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let mode = crate::session::ui_load(&data, MODE_KEY).unwrap_or(ImageMode::SideBySide);
        let slider = cx.new(|_| SliderState::new().min(0.).max(100.).step(1.).default_value(50.));
        let sub = cx.subscribe(&slider, |this, _, e: &SliderEvent, cx| {
            let (SliderEvent::Change(v) | SliderEvent::Release(v)) = e;
            this.split = v.start() / 100.;
            cx.notify();
        });
        let mut this =
            Self { old, new, labels, mode, data, mask: None, comparing: None, split: 0.5, slider, _slider: sub };
        this.compare(cx);
        this
    }

    /// The file was read again.
    pub fn set_pictures(&mut self, old: Option<Picture>, new: Option<Picture>, cx: &mut Context<Self>) {
        (self.old, self.new) = (old, new);
        (self.mask, self.comparing) = (None, None);
        self.compare(cx);
        cx.notify();
    }

    /// Finds the changed pixels once Difference is shown.
    fn compare(&mut self, cx: &mut Context<Self>) {
        let (Some(old), Some(new)) = (&self.old, &self.new) else { return };
        if self.mode != ImageMode::Difference || self.mask.is_some() {
            return;
        }
        let (old, new, renderer) = (old.image.clone(), new.image.clone(), cx.svg_renderer());
        let work = cx.background_spawn(async move { mask_of(&old, &new, renderer) });
        self.mask = Some(Mask::Reading);
        self.comparing = Some(cx.spawn(async move |this, cx| {
            let mask = work.await;
            this.update(cx, |this, cx| {
                this.mask = Some(mask);
                cx.notify();
            })
            .ok();
        }));
    }

    /// How many pixels differ, once Difference has compared the pictures.
    pub fn changed_pixels(&self) -> Option<usize> {
        match &self.mask {
            Some(Mask::Ready(_, changed)) => Some(*changed),
            _ => None,
        }
    }

    pub fn mode(&self) -> ImageMode {
        self.mode
    }

    pub fn split(&self) -> f32 {
        self.split
    }

    /// Whether both sides have a picture: swipe and onion skin need two.
    pub fn both(&self) -> bool {
        self.old.is_some() && self.new.is_some()
    }

    pub fn set_mode(&mut self, mode: ImageMode, cx: &mut Context<Self>) {
        if mode == ImageMode::SideBySide || self.both() {
            self.mode = mode;
            crate::session::ui_store(&self.data, MODE_KEY, &mode);
            self.compare(cx);
            cx.notify();
        }
    }

    pub fn set_split(&mut self, split: f32, window: &mut Window, cx: &mut Context<Self>) {
        self.split = split.clamp(0., 1.);
        let value = self.split * 100.;
        self.slider.update(cx, |s, cx| s.set_value(value, window, cx));
        cx.notify();
    }

    /// The size both pictures are shown at: the larger one fitted into the box, never enlarged.
    pub fn frame(&self) -> (f32, f32) {
        let sizes = [&self.old, &self.new].into_iter().flatten().map(|p| p.size);
        let (w, h) = sizes.fold((1u32, 1u32), |(w, h), (pw, ph)| (w.max(pw), h.max(ph)));
        let scale = (MAX_W / w as f32).min(MAX_H / h as f32).min(1.);
        (w as f32 * scale, h as f32 * scale)
    }

    fn picture(pic: &Picture, id: &'static str) -> Stateful<Img> {
        img(pic.image.clone()).id(id).size_full().object_fit(ObjectFit::Contain)
    }

    fn framed(&self, p: theme::Palette) -> Div {
        let (w, h) = self.frame();
        div().relative().flex_none().w(px(w)).h(px(h)).bg(p.island).border_1().border_color(p.border)
    }

    fn side(&self, pic: Option<&Picture>, label: &str, missing: &str, id: &'static str, p: theme::Palette) -> Div {
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .child(div().text_color(p.fg_secondary).child(label.to_owned()))
            .child(match pic {
                Some(pic) => self
                    .framed(p)
                    .debug_selector(move || id.to_owned())
                    .child(Self::picture(pic, id))
                    .into_any_element(),
                None => div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(self.frame().0))
                    .h(px(self.frame().1))
                    .border_1()
                    .border_dashed()
                    .border_color(p.border)
                    .text_color(p.fg_muted)
                    .debug_selector(move || format!("{id}-missing"))
                    .child(missing.to_owned())
                    .into_any_element(),
            })
            .children(pic.map(|pic| div().text_color(p.fg_muted).child(pic.label())))
    }

    fn mode_button(&self, id: &'static str, label: &'static str, mode: ImageMode, cx: &mut Context<Self>) -> Div {
        let disabled = mode != ImageMode::SideBySide && !self.both();
        div().debug_selector(move || id.to_owned()).child(
            Button::new(id)
                .ghost()
                .small()
                .label(label)
                .selected(self.mode == mode)
                .disabled(disabled)
                .on_click(cx.listener(move |this, _, _, cx| this.set_mode(mode, cx))),
        )
    }
}

impl Render for ImageDiff {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (w, h) = self.frame();
        let mode = if self.both() { self.mode } else { ImageMode::SideBySide };
        let body = match (mode, &self.old, &self.new) {
            (ImageMode::Swipe, Some(old), Some(new)) => {
                let cut = w * self.split;
                self.framed(p)
                    .debug_selector(|| "image-swipe".to_owned())
                    .child(Self::picture(old, "image-swipe-old"))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(cut))
                            .w(px(w - cut))
                            .h_full()
                            .overflow_hidden()
                            .debug_selector(|| "image-swipe-new".to_owned())
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .left(px(-cut))
                                    .w(px(w))
                                    .h(px(h))
                                    .child(Self::picture(new, "image-swipe-new-picture")),
                            ),
                    )
                    .child(div().absolute().top_0().left(px(cut)).w(px(1.)).h_full().bg(p.accent))
                    .into_any_element()
            }
            (ImageMode::Onion, Some(old), Some(new)) => self
                .framed(p)
                .debug_selector(|| "image-onion".to_owned())
                .child(Self::picture(old, "image-onion-old"))
                .child(div().absolute().inset_0().opacity(self.split).child(Self::picture(new, "image-onion-new")))
                .into_any_element(),
            (ImageMode::Difference, ..) => match &self.mask {
                Some(Mask::Ready(mask, _)) => self
                    .framed(p)
                    .debug_selector(|| "image-difference".to_owned())
                    .child(img(mask.clone()).size_full().object_fit(ObjectFit::Contain))
                    .into_any_element(),
                Some(Mask::Failed(why)) => {
                    div().text_color(p.fg_muted).child(crate::locale::text(why)).into_any_element()
                }
                _ => div().text_color(p.fg_muted).child(crate::locale::text("Loading\u{2026}")).into_any_element(),
            },
            _ => div()
                .w_full()
                .flex()
                .flex_row()
                .gap_4()
                .child(self.side(self.old.as_ref(), &self.labels.0, "No image (added)", "image-old", p))
                .child(self.side(self.new.as_ref(), &self.labels.1, "No image (deleted)", "image-new", p))
                .into_any_element(),
        };
        let overlaid = matches!(mode, ImageMode::Swipe | ImageMode::Onion);
        let legend = overlaid.then(|| {
            let (left, right) = (&self.labels.0, &self.labels.1);
            let text = if mode == ImageMode::Swipe {
                format!("{left} on the left of the line, {right} on the right")
            } else {
                format!("{right} over {left}")
            };
            div().text_color(p.fg_muted).child(text)
        });
        let changed = self.changed_pixels().filter(|_| mode == ImageMode::Difference).map(|n| {
            let text = crate::locale::message("Changed pixels: {count}", "count", &n.to_string());
            div().debug_selector(|| "image-changed-pixels".to_owned()).text_color(p.fg_muted).child(text)
        });
        div()
            .id("image-diff")
            .size_full()
            .overflow_y_scroll()
            .p_3()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(self.mode_button("image-mode-side", "Side by Side", ImageMode::SideBySide, cx))
                    .child(self.mode_button("image-mode-swipe", "Swipe", ImageMode::Swipe, cx))
                    .child(self.mode_button("image-mode-onion", "Onion Skin", ImageMode::Onion, cx))
                    .child(self.mode_button("image-mode-difference", "Difference", ImageMode::Difference, cx))
                    .when(overlaid, |d| {
                        d.child(div().w(px(160.)).ml_2().debug_selector(|| "image-slider".to_owned()).child(
                            Slider::new(&self.slider).accessibility_label(if mode == ImageMode::Swipe {
                                "Swipe position"
                            } else {
                                "Opacity of the new image"
                            }),
                        ))
                    }),
            )
            .child(body)
            .children(legend)
            .children(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::{Pixels4, decode_data_url, difference};
    use gpui_kit::ImageFormat;

    #[test]
    fn pixels_that_differ_or_that_one_picture_lacks_are_marked() {
        let (grey, red, blue) = ([100, 100, 100, 255], [0, 0, 255, 255], [255, 0, 0, 255]);
        let old = [grey, red].concat();
        let new = [grey, blue, grey, grey].concat();
        let (w, h, mask, changed) =
            difference(&Pixels4 { width: 2, height: 1, data: &old }, &Pixels4 { width: 2, height: 2, data: &new });
        assert_eq!((w, h, changed), (2, 2, 3));
        assert_eq!(mask[..8], [130, 130, 130, 255, 141, 48, 240, 255]);
    }

    #[test]
    fn a_data_url_gives_its_format_and_bytes() {
        let (format, bytes) = decode_data_url("data:image/png;base64,AAEC").unwrap();
        assert_eq!(format, ImageFormat::Png);
        assert_eq!(bytes, [0, 1, 2]);
        assert!(decode_data_url("data:text/plain;base64,AAEC").is_none());
        assert!(decode_data_url("image/png;base64,AAEC").is_none());
    }
}
