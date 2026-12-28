//! Appearance extras of the window: the background image (Appearance › Background Image), the project colour
//! in the title bar (`appearance.projectColorsInToolbar`) and the splash screen shown while the app starts.

use crate::theme::{self, Palette, Setting};
use crate::workspace::Workspace;
use gpui_kit::*;
use ide_core::settings::BackgroundImageSettings;
use std::path::PathBuf;

/// The layer over the workbench that shows the background image, or `None` when none is set. It takes no
/// mouse events, and popups and dialogs paint above it (`--z-background-image` of the web). `viewport` is the
/// window's size, which the copies of the image are laid out in.
pub fn background(bg: &BackgroundImageSettings, viewport: Size<Pixels>) -> Option<Div> {
    if bg.path.is_empty() || bg.opacity == 0 {
        return None;
    }
    let path = PathBuf::from(&bg.path);
    let opacity = f32::from(bg.opacity.min(100)) / 100.;
    let layer =
        div().absolute().top_0().left_0().size_full().overflow_hidden().debug_selector(|| "background-image".into());
    let Some(size) = image_size(&path) else {
        // A size that cannot be read (an image format the header reader does not know): one copy covering the window.
        return Some(layer.child(img(path).object_fit(ObjectFit::Cover).opacity(opacity).size_full()));
    };
    let copies = placements(&bg.fill, &bg.anchor, size, (f32::from(viewport.width), f32::from(viewport.height)));
    Some(layer.children(copies.into_iter().map(|r| {
        img(path.clone())
            .object_fit(ObjectFit::Fill)
            .opacity(opacity)
            .absolute()
            .left(px(r.x))
            .top(px(r.y))
            .w(px(r.w))
            .h(px(r.h))
    })))
}

/// The pixel size of the image at `path`, read from its header once per path and modification time.
fn image_size(path: &std::path::Path) -> Option<(f32, f32)> {
    type Sizes = std::collections::HashMap<(PathBuf, Option<std::time::SystemTime>), Option<(f32, f32)>>;
    thread_local!(static SIZES: std::cell::RefCell<Sizes> = Default::default());
    let key = (path.to_path_buf(), std::fs::metadata(path).and_then(|m| m.modified()).ok());
    SIZES.with_borrow_mut(|sizes| {
        *sizes.entry(key).or_insert_with(|| {
            let size = imagesize::size(path).ok()?;
            (size.width > 0 && size.height > 0).then_some((size.width as f32, size.height as f32))
        })
    })
}

/// Where one copy of the image goes in the layer, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The most copies a tiled image is drawn with; a smaller image is drawn larger to stay within it.
const MAX_TILES: f32 = 64.;

/// The copies of an image of `image` size in a layer of `layer` size: `scale` covers the layer and crops on the
/// side away from the anchor, `plain` is one copy of the original size at the anchor, `tile` repeats it from the
/// anchor over the whole layer.
pub fn placements(fill: &str, anchor_name: &str, image: (f32, f32), layer: (f32, f32)) -> Vec<Placement> {
    let (h, v) = anchor(anchor_name);
    let at = |free: f32, side: i8| match side {
        -1 => 0.,
        1 => free,
        _ => free / 2.,
    };
    let (iw, ih) = image;
    let (lw, lh) = layer;
    match fill {
        "plain" => vec![Placement { x: at(lw - iw, h), y: at(lh - ih, v), w: iw, h: ih }],
        "tile" => {
            let (w, h_) = (iw.max(lw / MAX_TILES), ih.max(lh / MAX_TILES));
            // The tile at the anchor sits where `plain` puts the image; the others repeat from it in every direction.
            let (x0, y0) = (at(lw - w, h).rem_euclid(w), at(lh - h_, v).rem_euclid(h_));
            let (x0, y0) = (if x0 > 0. { x0 - w } else { x0 }, if y0 > 0. { y0 - h_ } else { y0 });
            let mut out = Vec::new();
            let mut y = y0;
            while y < lh {
                let mut x = x0;
                while x < lw {
                    out.push(Placement { x, y, w, h: h_ });
                    x += w;
                }
                y += h_;
            }
            out
        }
        _ => {
            let scale = (lw / iw).max(lh / ih);
            let (w, h_) = (iw * scale, ih * scale);
            vec![Placement { x: at(lw - w, h), y: at(lh - h_, v), w, h: h_ }]
        }
    }
}

/// Horizontal and vertical place of an anchor (`top-left` → (-1, -1), `center` → (0, 0)).
pub fn anchor(name: &str) -> (i8, i8) {
    let h = if name.ends_with("left") {
        -1
    } else if name.ends_with("right") {
        1
    } else {
        0
    };
    let v = if name.starts_with("top") {
        -1
    } else if name.starts_with("bottom") {
        1
    } else {
        0
    };
    (h, v)
}

/// The colour of a project (its avatar's first colour).
pub fn project_color(name: &str) -> Hsla {
    crate::titlebar::project_colors(name).0
}

/// The editor paints to a rectangular clip. Cover only the two bottom corners,
/// leaving the scrollable surface, hit targets and theme outline intact.
pub(crate) fn editor_corners(p: &Palette) -> impl IntoElement {
    let radius = theme::metrics::island_radius();
    let frame = p.frame;
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let outer = bounds.dilate(radius);
            for x in [bounds.left(), bounds.right() - radius] {
                let corner = Bounds::new(point(x, bounds.bottom() - radius), size(radius, radius));
                window.with_content_mask(Some(ContentMask { bounds: corner }), |window| {
                    window.paint_quad(quad(
                        outer,
                        radius * 2.,
                        transparent_black(),
                        radius,
                        frame,
                        BorderStyle::default(),
                    ));
                });
            }
        },
    )
    .absolute()
    .inset_0()
}

/// The outline a theme gives the editor and tool window islands, over their content so that it takes no space. `None` for
/// a theme without one; the island it goes on is `relative`.
pub fn island_outline(p: &Palette) -> Option<Div> {
    (p.border_island.a > 0.).then(|| {
        div()
            .absolute()
            .inset_0()
            .debug_selector(|| "island-outline".into())
            .border_1()
            .border_color(p.border_island)
            .rounded(theme::metrics::island_radius())
    })
}

/// The title bar's background: the frame grey with the project colour washing in from the left, as the web's
/// project gradient (`Workbench.module.css` `.framed`), or over its whole width; plain grey when the option is off or there is no project.
pub fn title_background(setting: &Setting, project: Option<&str>, p: &Palette) -> Background {
    match project.filter(|_| setting.project_colors) {
        Some(name) => {
            let strength = f32::from(setting.project_color_strength) / 100.;
            let tint = mix(p.frame, project_color(name), strength);
            if setting.project_color_full_width {
                // Even from left to right; the fade goes down and would end below the bar.
                let end = mix(p.frame, tint, 0.85);
                return linear_gradient(180., linear_color_stop(tint, 0.), linear_color_stop(end, 1.));
            }
            linear_gradient(90., linear_color_stop(tint, 0.), linear_color_stop(p.frame, 0.5))
        }
        None => p.frame.into(),
    }
}

fn mix(base: Hsla, with: Hsla, by: f32) -> Hsla {
    let (a, b) = (Rgba::from(base), Rgba::from(with));
    Rgba { r: a.r + (b.r - a.r) * by, g: a.g + (b.g - a.g) * by, b: a.b + (b.b - a.b) * by, a: 1. }.into()
}

impl Workspace {
    /// Gear › Background Image › Set: asks for an image and stores `appearance.backgroundImage.path`.
    pub fn choose_background_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Set Background Image".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |w, window, cx| w.set_background_image(Some(path), window, cx)).ok();
        })
        .detach();
    }

    /// Sets (`Some`) or removes the background image and stores it: the one of the project when it has its own, else the
    /// one every window shows.
    pub fn set_background_image(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(own) = self.own_background.as_mut() {
            own.path = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            let json = serde_json::Value::String(own.path.clone()).to_string();
            let task = self.backend().call(cx, move |host, w| async move {
                use ide_workspace::SettingsScope::Project;
                ide_host::ops::project::settings_set(&host, &w, Project, "appearance.backgroundImage.path".into(), json)
                    .map(drop)
            });
            cx.spawn(async move |this, cx| {
                if let Err(e) = task.await {
                    this.update(cx, |w, cx| w.notify(crate::prompt::Level::Error, e.message, cx)).ok();
                }
            })
            .detach();
            return cx.notify();
        }
        let mut setting = cx.global::<Setting>().clone();
        setting.background = BackgroundImageSettings {
            path: path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(),
            ..setting.background
        };
        // Only the path: other keys of the table (some from a newer build) stay as they are.
        let json = serde_json::Value::String(setting.background.path.clone()).to_string();
        theme::set_setting(setting, window.appearance() == WindowAppearance::Dark, cx);
        theme::store(self.backend(), cx, move |host, w| async move {
            use ide_workspace::SettingsScope::Global;
            ide_host::ops::project::settings_set(&host, &w, Global, "appearance.backgroundImage.path".into(), json)
                .map(drop)
        });
        cx.refresh_windows();
    }
}

/// Cache one decoded asset across the welcome screen, splash and About dialog.
pub fn product_icon(size: Pixels) -> impl IntoElement {
    use std::sync::{Arc, OnceLock};
    static ICON: OnceLock<Arc<Image>> = OnceLock::new();
    let icon = ICON.get_or_init(|| {
        Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../branding/karyoforge.png").to_vec()))
    });
    img(icon.clone()).size(size)
}

/// The splash screen: shown while the app starts, closed once the first project window has painted.
pub struct Splash;

impl Render for Splash {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .bg(p.island)
            .border_1()
            .border_color(p.border_strong)
            .rounded(metrics_radius())
            .text_color(p.fg_strong)
            .child(product_icon(px(64.)))
            .child(div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child(crate::commands::PRODUCT))
            .child(div().text_size(theme::metrics::fs_small()).text_color(p.fg_muted).child(format!(
                "{} {}",
                crate::locale::text("Version"),
                crate::whatsnew::VERSION
            )))
    }
}

fn metrics_radius() -> Pixels {
    theme::metrics::DIALOG_RADIUS
}

struct SplashWindow(Option<AnyWindowHandle>);

impl Global for SplashWindow {}

/// Opens the splash screen in the middle of the main display.
pub fn show_splash(cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(420.), px(240.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        focus: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let handle = open_window(options, cx, |_, cx| cx.new(|_| Splash)).ok().map(|(h, _)| h);
    cx.set_global(SplashWindow(handle));
}

/// Whether the splash screen is open.
pub fn splash_open(cx: &App) -> bool {
    cx.try_global::<SplashWindow>().is_some_and(|s| s.0.is_some())
}

/// A project window painted: the splash screen closes.
pub fn close_splash(window: &mut Window, cx: &mut App) {
    if !splash_open(cx) {
        return;
    }
    let Some(handle) = cx.global_mut::<SplashWindow>().0.take() else { return };
    window.defer(cx, move |_, cx| {
        handle.update(cx, |_, window, _| window.remove_window()).ok();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_covers_the_window_and_crops_away_from_the_anchor() {
        // A wide image in a square window: the height fits, the sides are cropped.
        let at = |anchor| placements("scale", anchor, (400., 100.), (200., 200.))[0];
        assert_eq!(at("left"), Placement { x: 0., y: 0., w: 800., h: 200. });
        assert_eq!(at("right"), Placement { x: -600., y: 0., w: 800., h: 200. });
        assert_eq!(at("center"), Placement { x: -300., y: 0., w: 800., h: 200. });
    }

    #[test]
    fn tile_repeats_the_image_over_the_window() {
        let tiles = placements("tile", "top-left", (32., 32.), (100., 70.));
        assert_eq!(tiles.len(), 4 * 3, "{tiles:?}");
        assert_eq!(tiles[0], Placement { x: 0., y: 0., w: 32., h: 32. });
        assert!(
            tiles.iter().any(|t| t.x <= 99. && t.x + t.w >= 100. && t.y <= 69. && t.y + t.h >= 70.),
            "the far corner"
        );
        // From the centre: a tile is centred and the others reach the edges.
        let centred = placements("tile", "center", (32., 32.), (100., 70.));
        assert!(centred.contains(&Placement { x: 34., y: 19., w: 32., h: 32. }), "{centred:?}");
        assert!(centred.iter().any(|t| t.x <= 0.) && centred.iter().any(|t| t.y <= 0.));
        // A tiny image is drawn larger rather than as thousands of copies.
        assert!(placements("tile", "center", (1., 1.), (6400., 6400.)).len() <= 65 * 65);
    }

    #[test]
    fn plain_is_one_copy_of_the_original_size_at_the_anchor() {
        assert_eq!(
            placements("plain", "bottom-right", (10., 20.), (100., 100.)),
            [Placement { x: 90., y: 80., w: 10., h: 20. }]
        );
    }
    use core::prelude::v1::test;

    #[test]
    fn anchors_place_the_image() {
        assert_eq!(anchor("center"), (0, 0));
        assert_eq!(anchor("top-left"), (-1, -1));
        assert_eq!(anchor("bottom-right"), (1, 1));
        assert_eq!(anchor("top"), (0, -1));
        assert_eq!(anchor("left"), (-1, 0));
    }

    #[test]
    fn the_project_colour_tints_the_title_bar_only_when_on() {
        let p = Palette::of(false);
        let mut s = Setting::default();
        assert!(s.project_colors, "on by default, as the web");
        let plain: Background = p.frame.into();
        assert_ne!(title_background(&s, Some("demo"), &p), plain);
        assert_eq!(title_background(&s, None, &p), plain);
        let from_the_left = title_background(&s, Some("demo"), &p);
        s.project_color_full_width = true;
        assert_ne!(title_background(&s, Some("demo"), &p), from_the_left);
        s.project_colors = false;
        assert_eq!(title_background(&s, Some("demo"), &p), plain);
    }

    #[test]
    fn no_image_or_no_opacity_shows_no_layer() {
        let mut s = Setting::default();
        let window = size(px(800.), px(600.));
        assert!(background(&s.background, window).is_none());
        s.background.path = "/tmp/a.png".into();
        assert!(background(&s.background, window).is_some());
        s.background.opacity = 0;
        assert!(background(&s.background, window).is_none());
    }

    #[test]
    fn only_a_theme_that_sets_it_outlines_the_islands() {
        for dark in [false, true] {
            assert!(island_outline(&Palette::of(dark)).is_none());
            let tokens = |value: &str| [("--border-island".to_owned(), value.to_owned())];
            let p = Palette::of(dark).with_tokens(tokens("#ff0000").iter().map(|(k, v)| (k, v)));
            assert!(island_outline(&p).is_some());
            assert!(island_outline(&p.with_tokens(tokens("transparent").iter().map(|(k, v)| (k, v)))).is_none());
        }
    }
}
