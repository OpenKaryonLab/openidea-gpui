//! The preview of an Android layout or of a Kotlin file's Compose `@Preview` functions: a tab beside the file, with
//! the picture the host's layoutlib worker draws and the device, locale and theme it is drawn for.

use crate::backend::{Backend, BackendEvent};
use crate::editor::EditorArea;
use crate::locale::{message, messages, text};
use crate::prompt::Level;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_android_preview::compose::{ComposePreviewItem, detect_compose_preview_in_text};
use ide_core::error::ErrorKind;
use ide_core::{IdeEvent, IdeResult, RequestId};
use ide_host::ops;
use ide_host::ops::android_preview::{
    AndroidPreviewKind, AndroidPreviewListRequest, AndroidPreviewRenderRequest, AndroidPreviewRenderResult,
    AndroidPreviewStatus,
};
use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

actions!(android_preview, [ShowAndroidPreview, RefreshAndroidPreview, CancelAndroidPreview]);

/// Between a saved file and the picture drawn again.
const SAVE_DELAY: Duration = Duration::from_millis(400);
const API_LEVEL: u32 = 35;
const UI_TOOLING: &str = "debugImplementation(\"androidx.compose.ui:ui-tooling\")";

pub struct Device {
    pub id: &'static str,
    pub name: &'static str,
    /// Pixels, held upright.
    width: u32,
    height: u32,
    density: u32,
    landscape: bool,
}

const fn device(id: &'static str, name: &'static str, width: u32, height: u32, density: u32) -> Device {
    Device { id, name, width, height, density, landscape: false }
}

pub const DEVICES: &[Device] = &[
    device("pixel_8", "Pixel 8", 1080, 2400, 420),
    device("pixel_9_pro_xl", "Pixel 9 Pro XL", 1344, 2992, 480),
    device("compact_phone", "Compact Phone", 720, 1520, 320),
    device("pixel_fold", "Foldable", 1840, 2208, 420),
    Device { landscape: true, ..device("pixel_tablet", "Pixel Tablet", 1600, 2560, 320) },
];

const DENSITIES: &[(&str, u32)] = &[
    ("mdpi (160 dpi)", 160),
    ("hdpi (240 dpi)", 240),
    ("xhdpi (320 dpi)", 320),
    ("420 dpi", 420),
    ("xxhdpi (480 dpi)", 480),
    ("xxxhdpi (640 dpi)", 640),
];
const FONT_SCALES: &[f32] = &[0.85, 1., 1.15, 1.3, 1.5, 2.];
const LOCALES: &[&str] = &["en-US", "ru-RU", "zh-CN", "zh-TW", "ja-JP", "ko-KR", "de-DE", "fr-FR", "es-ES"];
/// Platform themes and their names.
pub const THEMES: &[(&str, &str)] = &[
    ("@android:style/Theme.Material.Light", "Theme.Material.Light"),
    ("@android:style/Theme.Material", "Theme.Material"),
    ("@android:style/Theme.Material.Light.NoActionBar", "Theme.Material.Light.NoActionBar"),
    ("@android:style/Theme.Material.NoActionBar", "Theme.Material.NoActionBar"),
    ("@android:style/Theme.DeviceDefault.Light", "Theme.DeviceDefault.Light"),
    ("@android:style/Theme.DeviceDefault", "Theme.DeviceDefault"),
];
const PLATFORM_STYLE: &str = "@android:style/";

pub fn tab_key(path: &Path) -> String {
    format!("android-preview:{}", path.display())
}

/// `res/layout/main.xml`, `res/layout-land/main.xml`.
fn is_layout(path: &Path) -> bool {
    static LAYOUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(^|/)res/layout(-[^/]+)?/[^/]+\.xml$").unwrap());
    LAYOUT.is_match(&path.to_string_lossy().replace('\\', "/"))
}

fn is_kotlin(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("kt"))
}

/// Whether a change of `path` changes the pictures of layouts and composables.
fn is_resource(path: &Path) -> bool {
    static RESOURCE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(^|/)(res/[^/]+/[^/]+|AndroidManifest\.xml)$").unwrap());
    RESOURCE.is_match(&path.to_string_lossy().replace('\\', "/"))
}

/// What the file at `path` with this `text` is previewed as.
pub fn kind_of(path: &Path, text: impl FnOnce() -> String) -> Option<AndroidPreviewKind> {
    if is_layout(path) {
        return Some(AndroidPreviewKind::Xml);
    }
    (is_kotlin(path) && detect_compose_preview_in_text(&text())).then_some(AndroidPreviewKind::Compose)
}

/// Opens the preview of the active file in a tab beside it.
pub fn show(ws: &mut Workspace, _: &mut Window, cx: &mut Context<Workspace>) {
    let found = ws.active_editor(cx).and_then(|view| {
        let view = view.read(cx);
        let path = view.path.clone();
        let kind = kind_of(&path, || view.state.read(cx).text().to_string())?;
        Some((path, kind))
    });
    let Some((path, kind)) = found else {
        let why = text("The Android preview shows layouts (res/layout) and Kotlin files with @Preview functions.");
        return ws.notify(Level::Warning, why, cx);
    };
    let backend = ws.backend().clone();
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    ws.editors().clone().update(cx, |area, cx| {
        let (key, title) = (tab_key(&path), message("Preview: {file}", "file", &name));
        let make = |cx: &mut Context<EditorArea>| cx.new(|cx| Preview::new(backend, path, kind, cx)).into();
        area.open_extra_beside(&key, title, "project-android", make, cx);
    });
}

/// The preview in front, else the one of the active file.
pub fn current(ws: &Workspace, cx: &App) -> Option<Entity<Preview>> {
    let area = ws.editors().read(cx);
    let preview = |key: &str| area.extra(key)?.downcast::<Preview>().ok();
    let front = area.front_extra().and_then(|key| preview(&key));
    front.or_else(|| preview(&tab_key(&ws.active_editor(cx)?.read(cx).path)))
}

/// How the picture is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    /// Into [`DEVICES`]; `None` wraps a composable's own size.
    device: Option<usize>,
    landscape: bool,
    density: u32,
    night: bool,
    locale: String,
    font_scale: f32,
    /// `None` is the application's own theme.
    theme: Option<String>,
}

impl Look {
    fn new(kind: AndroidPreviewKind, device: &str, theme: &str) -> Self {
        let i = DEVICES.iter().position(|d| d.id == device).unwrap_or(0);
        let xml = kind == AndroidPreviewKind::Xml;
        Self {
            device: xml.then_some(i),
            landscape: DEVICES[i].landscape,
            density: DEVICES[i].density,
            night: false,
            locale: LOCALES[0].to_owned(),
            font_scale: 1.,
            theme: Some(theme.to_owned()).filter(|t| xml && !t.is_empty() && t != "auto"),
        }
    }

    fn device(&mut self, device: Option<usize>) {
        self.device = device;
        if let Some(d) = device.map(|i| &DEVICES[i]) {
            (self.landscape, self.density) = (d.landscape, d.density);
        }
    }

    /// What the annotation of `item` asks for.
    fn of_preview(&mut self, item: &ComposePreviewItem) {
        self.device = None;
        self.night = item.night;
        let scale = if item.font_scale > 0. { item.font_scale } else { 1. };
        self.font_scale =
            FONT_SCALES.iter().copied().min_by(|a, b| (a - scale).abs().total_cmp(&(b - scale).abs())).unwrap_or(1.);
        if !item.locale.trim().is_empty() {
            self.locale = item.locale.trim().to_owned();
        }
    }

    fn request(&self, path: &Path, item: Option<&ComposePreviewItem>, force: bool) -> AndroidPreviewRenderRequest {
        let d = &DEVICES[self.device.unwrap_or(0)];
        let (width_px, height_px) = if self.landscape { (d.height, d.width) } else { (d.width, d.height) };
        let dp = |px: u32| ((px * 160) as f32 / self.density as f32).round().max(32.) as u32;
        let size = |px: u32, own: Option<u32>| if self.device.is_some() { Some(dp(px)) } else { own };
        let filled = |s: &str| Some(s.to_owned()).filter(|s| !s.is_empty());
        AndroidPreviewRenderRequest {
            file_path: path.to_owned(),
            kind: if item.is_some() { AndroidPreviewKind::Compose } else { AndroidPreviewKind::Xml },
            width_px,
            height_px,
            density: self.density,
            night: self.night,
            locale: self.locale.clone(),
            theme: self.theme.clone(),
            api_level: item.and_then(|i| u32::try_from(i.api_level).ok()).filter(|l| *l > 0).unwrap_or(API_LEVEL),
            force,
            fqcn: item.map(|i| i.fqcn.clone()),
            method: item.map(|i| i.method.clone()),
            width_dp: item.and_then(|i| size(width_px, i.width_dp)),
            height_dp: item.and_then(|i| size(height_px, i.height_dp)),
            font_scale: item.map(|_| self.font_scale),
            show_background: item.map(|i| i.show_background),
            background_color: item.and_then(|i| i.background_color.clone()),
            show_system_ui: item.map(|i| i.show_system_ui),
            wallpaper: item.map(|i| i.wallpaper),
            device: item.and_then(|i| filled(&i.device)),
            preview_wrapper_provider: item.and_then(|i| i.preview_wrapper_provider.clone()),
            parameter_provider: item.and_then(|i| i.parameter_provider.clone()),
            parameter_provider_index: item.map(|_| 0),
            compile: false,
        }
    }
}

/// A download of the engine or of the JDK it runs on.
struct Download {
    request: RequestId,
    message: String,
    fraction: Option<f64>,
}

/// What the tab shows below its toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Remote,
    Checking,
    Untrusted,
    NoJdk,
    NoEngine,
    NoTooling,
    NoPreviews,
    Picture,
}

pub struct Preview {
    backend: Backend,
    path: PathBuf,
    kind: AndroidPreviewKind,
    look: Look,
    status: Option<IdeResult<AndroidPreviewStatus>>,
    download: Option<Download>,
    previews: Option<Vec<ComposePreviewItem>>,
    selected: usize,
    ui_tooling: Option<bool>,
    compile_on_save: bool,
    /// Saved after the last compilation.
    stale: bool,
    /// The request being answered, and whether it lists the previews rather than draws one.
    work: Option<(RequestId, bool)>,
    error: Option<String>,
    picture: Option<(Arc<Image>, AndroidPreviewRenderResult)>,
    saved: usize,
    focus: FocusHandle,
    _subs: Vec<Subscription>,
}

impl Focusable for Preview {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Preview {
    pub fn new(backend: Backend, path: PathBuf, kind: AndroidPreviewKind, cx: &mut Context<Self>) -> Self {
        let settings = backend.effective().languages.android;
        let events = backend.events.clone();
        let subs = vec![
            cx.subscribe(&events, |this: &mut Self, _, event, cx| match event {
                BackendEvent::Ide(IdeEvent::ProjectTrustChanged { .. }) => this.check(cx),
                BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. })
                    if created.iter().chain(modified).chain(removed).any(|p| this.follows(p)) =>
                {
                    this.file_changed(cx)
                }
                _ => {}
            }),
            cx.on_release(|this, _| this.stop()),
        ];
        let mut this = Self {
            look: Look::new(kind, &settings.preview_device, &settings.preview_theme),
            backend,
            path,
            kind,
            status: None,
            download: None,
            previews: None,
            selected: 0,
            ui_tooling: None,
            compile_on_save: false,
            stale: false,
            work: None,
            error: None,
            picture: None,
            saved: 0,
            focus: cx.focus_handle(),
            _subs: subs,
        };
        this.check(cx);
        this
    }

    fn compose(&self) -> bool {
        self.kind == AndroidPreviewKind::Compose
    }

    pub fn stage(&self) -> Stage {
        if self.backend.is_remote() {
            return Stage::Remote;
        }
        let Some(Ok(status)) = &self.status else { return Stage::Checking };
        if !status.trusted {
            Stage::Untrusted
        } else if !status.jdk_ready {
            Stage::NoJdk
        } else if !status.engine_installed {
            Stage::NoEngine
        } else if self.compose() && self.ui_tooling == Some(false) {
            Stage::NoTooling
        } else if self.previews.as_ref().is_some_and(Vec::is_empty) && self.work.is_none() && self.error.is_none() {
            Stage::NoPreviews
        } else {
            Stage::Picture
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_busy(&self) -> bool {
        self.work.is_some()
    }

    fn follows(&self, path: &Path) -> bool {
        path == self.path || is_resource(path) || self.compose() && is_kotlin(path)
    }

    fn check(&mut self, cx: &mut Context<Self>) {
        if self.backend.is_remote() {
            return;
        }
        let path = self.path.clone();
        let task = self.backend.call(cx, |host, w| async move {
            ops::android_preview::android_preview_status(&host, &w, Some(path)).await
        });
        cx.spawn(async move |this, cx| {
            let status = task.await;
            this.update(cx, |this, cx| this.set_status(status, cx)).ok();
        })
        .detach();
    }

    fn set_status(&mut self, status: IdeResult<AndroidPreviewStatus>, cx: &mut Context<Self>) {
        self.ui_tooling = status.as_ref().ok().and_then(|s| s.has_ui_tooling).or(self.ui_tooling);
        self.status = Some(status);
        if self.stage() == Stage::Picture && self.picture.is_none() && self.work.is_none() {
            self.start(false, cx);
        }
        cx.notify();
    }

    /// Draws again; a composable's file is compiled first.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        match self.stage() {
            Stage::Checking => self.check(cx),
            Stage::NoTooling | Stage::NoPreviews | Stage::Picture => self.start(true, cx),
            _ => {}
        }
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some((request, _)) = self.work.take() {
            self.backend.host.cancel_request(request);
            cx.notify();
        }
    }

    /// The tab is gone: nothing waits for the worker, a compilation or a download.
    fn stop(&mut self) {
        let download = self.download.take().map(|d| d.request);
        for request in self.work.take().map(|w| w.0).into_iter().chain(download) {
            self.backend.host.cancel_request(request);
        }
    }

    fn start(&mut self, again: bool, cx: &mut Context<Self>) {
        if self.compose() { self.list(again, cx) } else { self.render_picture(again, cx) }
    }

    fn begin(&mut self, listing: bool, cx: &mut Context<Self>) -> RequestId {
        self.cancel(cx);
        self.error = None;
        let request = RequestId::next();
        self.work = Some((request, listing));
        cx.notify();
        request
    }

    /// Ends `request`; `None` when another one took its place or it was cancelled.
    fn end<T>(&mut self, request: RequestId, result: IdeResult<T>, cx: &mut Context<Self>) -> Option<T> {
        if self.work.is_none_or(|(id, _)| id != request) {
            return None;
        }
        self.work = None;
        cx.notify();
        match result {
            Ok(value) => Some(value),
            Err(e) => {
                if e.message.contains("MISSING_UI_TOOLING") {
                    self.ui_tooling = Some(false);
                } else if e.kind != ErrorKind::Cancelled {
                    self.error = Some(e.message);
                }
                None
            }
        }
    }

    fn list(&mut self, compile: bool, cx: &mut Context<Self>) {
        let request = self.begin(true, cx);
        self.stale = false;
        let req = AndroidPreviewListRequest { file_path: self.path.clone(), compile };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::android_preview::android_preview_list_previews(&host, &w, request, req).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let Some(found) = this.end(request, result, cx) else { return };
                this.ui_tooling = Some(found.has_ui_tooling);
                let id = this.item().map(|i| i.id.clone());
                let kept = found.previews.iter().position(|p| Some(&p.id) == id.as_ref());
                this.previews = Some(found.previews);
                this.selected = kept.unwrap_or(0);
                if let (None, Some(first)) = (kept, this.item().cloned()) {
                    this.look.of_preview(&first);
                }
                if this.stage() == Stage::Picture && this.item().is_some() {
                    this.render_picture(compile || found.compiled, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn item(&self) -> Option<&ComposePreviewItem> {
        self.previews.as_ref()?.get(self.selected)
    }

    fn render_picture(&mut self, force: bool, cx: &mut Context<Self>) {
        let item = self.item().cloned();
        if self.stage() != Stage::Picture || self.compose() && item.is_none() {
            return;
        }
        let request = self.begin(false, cx);
        let req = self.look.request(&self.path, item.as_ref(), force);
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let result = ops::android_preview::android_preview_render(&host, &w, request, req).await?;
            let path = PathBuf::from(result.png_path.clone());
            let bytes = tokio::fs::read(&path).await?;
            Ok((bytes, result))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some((bytes, result)) = this.end(request, result, cx) {
                    let image = Arc::new(Image::from_bytes(ImageFormat::Png, bytes));
                    this.picture = Some((image, result));
                }
            })
            .ok();
        })
        .detach();
    }

    fn change(&mut self, change: impl FnOnce(&mut Look), cx: &mut Context<Self>) {
        let before = self.look.clone();
        change(&mut self.look);
        if self.look != before {
            self.render_picture(false, cx);
            cx.notify();
        }
    }

    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected = index;
        if let Some(item) = self.item().cloned() {
            self.look.of_preview(&item);
            self.render_picture(false, cx);
            cx.notify();
        }
    }

    fn file_changed(&mut self, cx: &mut Context<Self>) {
        if self.compose() && !self.compile_on_save {
            self.stale = self.previews.is_some();
            return cx.notify();
        }
        self.saved += 1;
        let saved = self.saved;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            this.update(cx, |this, cx| {
                if this.saved == saved && this.stage() == Stage::Picture {
                    this.start(this.compose(), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn start_download(&mut self, jdk: bool, cx: &mut Context<Self>) {
        if self.download.is_some() {
            return;
        }
        let request = RequestId::next();
        self.error = None;
        self.download = Some(Download { request, message: text("Preparing the download").into(), fraction: None });
        cx.notify();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<ide_tools::InstallEvent>();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(event) = rx.next().await {
                let shown = this.update(cx, |this, cx| {
                    let Some(d) = this.download.as_mut().filter(|d| d.request == request) else { return };
                    match event {
                        ide_tools::InstallEvent::Line { text } => d.message = text,
                        ide_tools::InstallEvent::Progress { fraction, message } => {
                            d.message = message;
                            d.fraction = fraction.or(d.fraction);
                        }
                    }
                    cx.notify();
                });
                if shown.is_err() {
                    return;
                }
            }
        })
        .detach();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let channel = ops::Channel::new(move |e| {
                tx.unbounded_send(e).ok();
            });
            if jdk {
                ops::android_preview::android_preview_download_jdk(&host, &w, request, channel).await
            } else {
                ops::android_preview::android_preview_install_engine(&host, &w, false, request, channel).await
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.download = None;
                match result {
                    Ok(_) => this.check(cx),
                    Err(e) if e.kind == ErrorKind::Cancelled => {}
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A drop-down of the toolbar; its tooltip says what it chooses.
    fn choice<T: Clone + PartialEq + 'static>(
        &self,
        id: &'static str,
        what: &str,
        items: Vec<(SharedString, T)>,
        current: &T,
        apply: fn(&mut Self, T, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = items.iter().find(|(_, v)| v == current).map(|(l, _)| l.clone()).unwrap_or_else(|| text("Other"));
        let (view, current) = (cx.weak_entity(), current.clone());
        Button::new(id)
            .debug_selector(move || id.into())
            .label(label)
            .tooltip(text(what))
            .small()
            .ghost()
            .dropdown_caret(true)
            .disabled(self.stage() != Stage::Picture || items.is_empty())
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for (name, value) in items.clone() {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(name).checked(value == current).on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| apply(this, value.clone(), cx)).ok();
                    }));
                }
                menu
            })
            .into_any_element()
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let (compose, drawn) = (self.compose(), self.stage() == Stage::Picture);
        let sized = |d: &Device| -> SharedString { format!("{} ({}\u{d7}{})", text(d.name), d.width, d.height).into() };
        let mut devices: Vec<(SharedString, Option<usize>)> =
            DEVICES.iter().enumerate().map(|(i, d)| (sized(d), Some(i))).collect();
        if compose {
            devices.insert(0, (text("Size of the content"), None));
        }
        let own = if compose { text("Light or dark theme") } else { text("Theme of the application") };
        let mut themes = vec![(own, None)];
        themes.extend(THEMES.iter().map(|(theme, name)| (SharedString::from(*name), Some((*theme).to_owned()))));
        let mut locales: Vec<(SharedString, String)> = LOCALES.iter().map(|l| ((*l).into(), (*l).to_owned())).collect();
        if !LOCALES.contains(&self.look.locale.as_str()) {
            locales.push((self.look.locale.clone().into(), self.look.locale.clone()));
        }
        let toggle = |id: &'static str, label: &str, on: bool, enabled: bool| {
            Button::new(id)
                .debug_selector(move || id.into())
                .label(text(label))
                .small()
                .ghost()
                .selected(on)
                .disabled(!enabled)
        };
        let functions = self.previews.iter().flatten().enumerate();
        let functions: Vec<_> = functions.map(|(i, f)| (SharedString::from(f.display_name.clone()), i)).collect();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .when(compose && !functions.is_empty(), |d| {
                d.child(self.choice(
                    "android-preview-function",
                    "Preview function",
                    functions,
                    &self.selected,
                    Self::select,
                    cx,
                ))
            })
            .child(self.choice(
                "android-preview-device",
                "Device",
                devices,
                &self.look.device,
                |this, device, cx| this.change(|l| l.device(device), cx),
                cx,
            ))
            .child(
                toggle(
                    "android-preview-landscape",
                    "Landscape",
                    self.look.landscape,
                    drawn && self.look.device.is_some(),
                )
                .on_click(cx.listener(|this, _, _, cx| this.change(|l| l.landscape = !l.landscape, cx))),
            )
            .child(self.choice(
                "android-preview-density",
                "Screen density",
                DENSITIES.iter().map(|(l, d)| ((*l).into(), *d)).collect(),
                &self.look.density,
                |this, density, cx| this.change(|l| l.density = density, cx),
                cx,
            ))
            .child(
                toggle("android-preview-night", "Night mode", self.look.night, drawn)
                    .on_click(cx.listener(|this, _, _, cx| this.change(|l| l.night = !l.night, cx))),
            )
            .when(compose, |d| {
                d.child(self.choice(
                    "android-preview-font",
                    "Font scale",
                    FONT_SCALES.iter().map(|s| (format!("{s}\u{d7}").into(), *s)).collect(),
                    &self.look.font_scale,
                    |this, scale, cx| this.change(|l| l.font_scale = scale, cx),
                    cx,
                ))
            })
            .child(self.choice(
                "android-preview-locale",
                "Language of the resources",
                locales,
                &self.look.locale,
                |this, locale, cx| this.change(|l| l.locale = locale, cx),
                cx,
            ))
            .child(self.choice(
                "android-preview-theme",
                "Theme",
                themes,
                &self.look.theme,
                |this, theme, cx| this.change(|l| l.theme = theme, cx),
                cx,
            ))
            .child(div().flex_1())
            .when(compose, |d| {
                d.child(
                    Checkbox::new("android-preview-compile")
                        .label(text("Compile on save"))
                        .checked(self.compile_on_save)
                        .on_click(cx.listener(|this, on: &bool, _, cx| {
                            this.compile_on_save = *on;
                            cx.notify();
                        })),
                )
            })
            .child(if self.is_busy() {
                Button::new("android-preview-cancel")
                    .debug_selector(|| "android-preview-cancel".into())
                    .label(text("Cancel"))
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))
            } else {
                Button::new("android-preview-refresh")
                    .debug_selector(|| "android-preview-refresh".into())
                    .label(self.refresh_label())
                    .small()
                    .disabled(!matches!(self.stage(), Stage::Picture | Stage::NoPreviews | Stage::NoTooling))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))
            })
            .child(
                Button::new("android-preview-settings")
                    .debug_selector(|| "android-preview-settings".into())
                    .label(text("Settings"))
                    .small()
                    .ghost()
                    .on_click(cx.listener(|this, _, window, cx| {
                        crate::settings::open(this.backend.clone(), Some("languages.android"), window, cx)
                    })),
            )
    }

    fn refresh_label(&self) -> SharedString {
        text(if self.compose() { "Build and Refresh" } else { "Refresh" })
    }

    /// What stands in for the picture, with the button that helps.
    fn card(&self, stage: Stage, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let status = self.status.as_ref().and_then(|s| s.as_ref().ok());
        let x64 = status.is_some_and(|s| s.windows_arm64);
        let (title, body): (SharedString, SharedString) = match stage {
            Stage::Remote => (
                text("The Android preview is only available for local projects"),
                text("It is drawn by a Java program on this machine."),
            ),
            Stage::Untrusted => (
                text("Trust the project to see the preview"),
                text("The preview runs a Java program and, for Compose, the project's Gradle build and code."),
            ),
            Stage::NoJdk => (
                text(if x64 { "An x64 JDK 21 or newer is required" } else { "JDK 21 or newer is required" }),
                text("The engine that draws Android layouts runs on it."),
            ),
            Stage::NoEngine => {
                let size = status.map_or(0, |s| s.estimated_download_bytes) as f64 / (1024. * 1024.);
                (
                    text("The Android preview engine is not installed"),
                    messages(
                        "Android's layoutlib {version} draws the preview on this machine. The download is about {size} MB.",
                        &[
                            ("version", status.map_or("", |s| s.engine_version.as_str())),
                            ("size", &format!("{size:.0}")),
                        ],
                    )
                    .into(),
                )
            }
            Stage::NoTooling => (
                text("The module has no Compose ui-tooling dependency"),
                message("Add it to the module's build script and refresh: {dependency}", "dependency", UI_TOOLING)
                    .into(),
            ),
            _ => (
                text("No @Preview functions were found in the compiled classes"),
                text("Build the module to look for them again."),
            ),
        };
        let button = |id: &'static str, label: SharedString| {
            Button::new(id).debug_selector(move || id.into()).label(label).small()
        };
        let buttons = match (stage, &self.download) {
            (_, Some(d)) => {
                let request = d.request;
                vec![
                    button("android-preview-stop-download", text("Cancel"))
                        .on_click(cx.listener(move |this, _, _, _| this.backend.host.cancel_request(request))),
                ]
            }
            (Stage::Untrusted, _) => {
                vec![button("android-preview-trust", text("Trusted Locations…")).primary().on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(crate::trust::ManageTrustedLocations), cx)
                })]
            }
            (Stage::NoJdk, _) => vec![
                button("android-preview-jdk", text(if x64 { "Download x64 JDK 21" } else { "Download JDK 21" }))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.start_download(true, cx))),
                button("android-preview-check", text("Check Again"))
                    .on_click(cx.listener(|this, _, _, cx| this.check(cx))),
            ],
            (Stage::NoEngine, _) => vec![
                button("android-preview-engine", text("Download"))
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.start_download(false, cx))),
            ],
            (Stage::NoTooling | Stage::NoPreviews, _) if !self.is_busy() => vec![
                button("android-preview-build", self.refresh_label())
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            ],
            _ => Vec::new(),
        };
        let progress = self.download.as_ref().map(|d| match d.fraction {
            Some(f) => format!("{} ({:.0}%)", d.message, f * 100.),
            None => d.message.clone(),
        });
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .child(
                div()
                    .debug_selector(|| "android-preview-card".into())
                    .min_w_0()
                    .max_w(px(440.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_color(p.fg_muted).child(body))
                    .children(
                        status
                            .filter(|_| stage == Stage::NoJdk)
                            .and_then(|s| s.jdk_error.clone())
                            .map(|e| div().text_color(p.fg_muted).child(e)),
                    )
                    .children(progress.map(|m| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Spinner::new().small())
                            .child(div().debug_selector(|| "android-preview-progress".into()).min_w_0().child(m))
                    }))
                    .child(div().flex().gap_2().children(buttons)),
            )
            .into_any_element()
    }

    fn canvas(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let Some((image, result)) = &self.picture else {
            let busy = self.is_busy() || self.stage() == Stage::Checking && self.error.is_none();
            let label = match self.work {
                Some((_, true)) => "Compiling and looking for previews",
                Some(_) => "Drawing the preview",
                None => "Checking the preview engine",
            };
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(p.fg_muted)
                .when(busy, |d| d.child(Spinner::new().small()).child(text(label)))
                .into_any_element();
        };
        let meta = [
            Some(format!("{}\u{d7}{} px, {} dpi", result.width, result.height, self.look.density)),
            Some(result.resolved_theme.trim_start_matches(PLATFORM_STYLE).to_owned()),
            result.variant.clone(),
        ];
        let meta: Vec<String> = meta.into_iter().flatten().collect();
        let mut problems = div().id("android-preview-problems").flex_none().max_h(relative(0.35)).overflow_y_scroll();
        for d in &result.diagnostics {
            let color = if d.level.eq_ignore_ascii_case("error") { p.danger } else { p.warning };
            let text: SharedString = if d.code == "MISSING_CLASS" {
                message("Drawn as an empty box, its class is not loaded: {class}", "class", &d.message).into()
            } else {
                d.message.clone().into()
            };
            problems = problems.child(
                div().debug_selector(|| "android-preview-problem".into()).px_3().py_1().text_color(color).child(text),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().flex_1().min_h_0().p_3().when(self.is_busy(), |d| d.opacity(0.5)).child(
                    img(image.clone()).id("android-preview-picture").size_full().object_fit(ObjectFit::ScaleDown),
                ),
            )
            .child(
                div()
                    .debug_selector(|| "android-preview-meta".into())
                    .flex_none()
                    .px_3()
                    .py_1()
                    .truncate()
                    .text_color(p.fg_muted)
                    .child(meta.join(" \u{b7} ")),
            )
            .when(!result.diagnostics.is_empty(), |d| d.child(problems.border_t_1().border_color(p.border)))
            .into_any_element()
    }

    /// The picture shown (for tests).
    #[cfg(feature = "test-support")]
    pub fn drawn(&self) -> Option<&AndroidPreviewRenderResult> {
        self.picture.as_ref().map(|(_, result)| result)
    }

    #[cfg(feature = "test-support")]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let stage = self.stage();
        let failure = self.error.clone().or_else(|| Some(self.status.as_ref()?.as_ref().err()?.message.clone()));
        let body = match stage {
            Stage::Picture | Stage::Checking => self.canvas(cx),
            stage => self.card(stage, cx),
        };
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_color(p.fg)
            .text_size(metrics::fs_ui())
            .child(self.toolbar(cx))
            .when(self.stale && !self.is_busy() && stage == Stage::Picture, |d| {
                d.child(
                    div()
                        .debug_selector(|| "android-preview-stale".into())
                        .px_3()
                        .py_1()
                        .text_color(p.fg_muted)
                        .child(text("The code changed after the last build: refresh to see it.")),
                )
            })
            .when_some(failure, |d, e| {
                d.child(
                    div()
                        .id("android-preview-error")
                        .debug_selector(|| "android-preview-error".into())
                        .flex_none()
                        .max_h(relative(0.35))
                        .overflow_y_scroll()
                        .px_3()
                        .py_1()
                        .text_color(p.danger)
                        .child(e),
                )
            })
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn layouts_and_kotlin_files_with_previews_have_one() {
        let kind = |path: &str, text: &str| kind_of(Path::new(path), || text.to_owned());
        assert_eq!(kind("/p/app/src/main/res/layout-land/main.xml", ""), Some(AndroidPreviewKind::Xml));
        assert_eq!(kind("C:\\p\\res\\layout\\main.xml", ""), Some(AndroidPreviewKind::Xml));
        assert_eq!(kind("/p/res/values/strings.xml", ""), None);
        assert_eq!(kind("/p/A.kt", "@Preview\n@Composable fun A() {}"), Some(AndroidPreviewKind::Compose));
        assert_eq!(kind("/p/A.kt", "// @Preview\nfun a() {}"), None);
        assert_eq!(kind("/p/A.java", "@Preview class A {}"), None);
        assert!(is_resource(Path::new("/p/res/values/strings.xml")) && !is_resource(Path::new("/p/res/raw")));
    }

    #[test]
    fn a_device_and_its_orientation_set_the_size() {
        let mut look = Look::new(AndroidPreviewKind::Xml, "pixel_tablet", "auto");
        let size = |look: &Look| {
            let r = look.request(Path::new("/p/a.xml"), None, false);
            (r.width_px, r.height_px, r.density, r.theme)
        };
        assert_eq!(size(&look), (2560, 1600, 320, None), "a tablet lies on its side");
        look.device(Some(0));
        assert_eq!(size(&look), (1080, 2400, 420, None));
        let own = Look::new(AndroidPreviewKind::Xml, "gone", "@android:style/Theme.Material");
        assert_eq!(size(&own), (1080, 2400, 420, Some("@android:style/Theme.Material".into())));
    }

    #[test]
    fn a_preview_function_brings_its_own_look() {
        let item: ComposePreviewItem = serde_json::from_value(serde_json::json!({
            "id": "A#a#0", "fqcn": "AKt", "method": "a", "displayName": "a", "widthDp": 200, "locale": "fr",
            "fontScale": 1.28, "night": true, "apiLevel": -1,
        }))
        .unwrap();
        let mut look = Look::new(AndroidPreviewKind::Compose, "", "");
        look.of_preview(&item);
        let r = look.request(Path::new("/p/A.kt"), Some(&item), true);
        assert_eq!((r.width_dp, r.height_dp, r.api_level), (Some(200), None, API_LEVEL));
        assert_eq!((r.font_scale, r.night, r.locale.as_str()), (Some(1.3), true, "fr"));
        look.device(Some(0));
        let r = look.request(Path::new("/p/A.kt"), Some(&item), true);
        assert_eq!((r.width_dp, r.height_dp), (Some(411), Some(914)), "a chosen device wins over the annotation");
    }
}
