//! The screenshots of a plugin, installed or listed in the marketplace, one at a time in a dialog.

use crate::backend::Backend;
use crate::locale::{messages, text};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, IconName, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeError;
use ide_host::plugins::PluginScreenshot;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Installed,
    Marketplace,
}

struct Shot {
    image: Arc<Image>,
    alt: String,
}

pub struct Screenshots {
    /// Read from the package or the marketplace; `None` until they are here.
    shots: Option<Result<Vec<Shot>, String>>,
    at: usize,
    focus: FocusHandle,
}

/// Opens the screenshots of the plugin `id`.
pub fn open(
    backend: &Backend,
    id: &str,
    name: &str,
    source: Source,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<Screenshots>> {
    let plugins = backend.plugins()?;
    let id = id.to_owned();
    let read = cx.background_spawn(async move {
        let found = match source {
            Source::Installed => plugins.installed_screenshots(&id)?,
            Source::Marketplace => plugins.market_screenshots(&id)?,
        };
        Ok::<_, IdeError>(found.into_iter().filter_map(shot).collect::<Vec<_>>())
    });
    let view = cx.new(|cx| {
        cx.spawn(async move |this: WeakEntity<Screenshots>, cx| {
            let shots = read.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                this.shots = Some(shots);
                cx.notify();
            })
            .ok();
        })
        .detach();
        Screenshots { shots: None, at: 0, focus: cx.focus_handle() }
    });
    let (shown, title) = (view.clone(), name.to_owned());
    window.open_dialog(cx, move |d, _, _| d.title(title.clone()).w(px(860.)).child(shown.clone()));
    window.focus(&view.read(cx).focus.clone(), cx);
    Some(view)
}

fn shot(s: PluginScreenshot) -> Option<Shot> {
    use base64::Engine as _;
    let format = ImageFormat::from_mime_type(&s.mime)?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(&s.data).ok()?;
    let alt = localized(&s.alt, &s.alt_locales, crate::locale::tag()).to_owned();
    Some(Shot { image: Arc::new(Image::from_bytes(format, bytes)), alt })
}

/// The text for the interface language `tag`: written for it, or for its language in general.
fn localized<'a>(text: &'a str, locales: &'a BTreeMap<String, String>, tag: &str) -> &'a str {
    let language = tag.split('-').next().unwrap_or(tag);
    let of = |wanted: &str| locales.iter().find(|(k, _)| k.eq_ignore_ascii_case(wanted)).map(|(_, v)| v.as_str());
    of(tag).or_else(|| of(language)).unwrap_or(text)
}

impl Screenshots {
    /// What is on screen: the place of the picture, how many there are and what it says about it.
    pub fn shown(&self) -> Option<(usize, usize, &str)> {
        let shots = self.shots.as_ref()?.as_ref().ok()?;
        Some((self.at, shots.len(), &shots.get(self.at)?.alt))
    }

    fn count(&self) -> usize {
        self.shots.as_ref().and_then(|s| s.as_ref().ok()).map_or(0, Vec::len)
    }

    fn go(&mut self, to: usize, cx: &mut Context<Self>) {
        if to < self.count() {
            self.at = to;
            cx.notify();
        }
    }

    fn on_key(&mut self, e: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.modifiers.modified() {
            return;
        }
        let to = match e.keystroke.key.as_str() {
            "left" => self.at.checked_sub(1),
            "right" => Some(self.at + 1),
            "home" => Some(0),
            "end" => self.count().checked_sub(1),
            _ => return,
        };
        cx.stop_propagation();
        if let Some(to) = to {
            self.go(to, cx);
        }
    }
}

impl Render for Screenshots {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (at, count) = (self.at, self.count());
        let note = |t: SharedString| div().text_color(p.fg_muted).child(t).into_any_element();
        let (picture, caption) = match &self.shots {
            None => (note(text("Loading\u{2026}")), String::new()),
            Some(Err(e)) => (note(e.clone().into()), String::new()),
            Some(Ok(shots)) => match shots.get(at) {
                Some(s) => {
                    let picture = img(s.image.clone()).size_full().object_fit(ObjectFit::ScaleDown);
                    (picture.into_any_element(), s.alt.clone())
                }
                None => (note(text("No screenshots")), String::new()),
            },
        };
        let step = |id: &'static str, icon: IconName, tip: &'static str, to: Option<usize>| {
            Button::new(id)
                .debug_selector(move || id.into())
                .ghost()
                .small()
                .icon(icon)
                .tooltip(text(tip))
                .disabled(to.is_none())
                .on_click(cx.listener(move |this, _, window, cx| {
                    // A button that becomes disabled at the end must not take the arrow keys with it.
                    window.focus(&this.focus, cx);
                    if let Some(to) = to {
                        this.go(to, cx);
                    }
                }))
        };
        let (previous, next) = (at.checked_sub(1), Some(at + 1).filter(|n| *n < count));
        div()
            .key_context("PluginScreenshots")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .flex()
            .flex_col()
            .gap_2()
            .text_size(metrics::fs_ui())
            .child(div().h(px(460.)).w_full().flex().items_center().justify_center().child(picture))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w_0().text_color(p.fg_secondary).child(caption))
                    .when(count > 1, |d| {
                        let place = [("index", (at + 1).to_string()), ("count", count.to_string())];
                        let place = place.each_ref().map(|(k, v)| (*k, v.as_str()));
                        d.child(div().text_color(p.fg_muted).child(messages("{index} of {count}", &place)))
                            .child(step("screenshot-previous", IconName::ChevronLeft, "Previous Screenshot", previous))
                            .child(step("screenshot-next", IconName::ChevronRight, "Next Screenshot", next))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_text_of_a_picture_follows_the_interface_language() {
        let locales = [("zh-CN", "zh"), ("ru", "ru")].map(|(k, v)| (k.to_owned(), v.to_owned())).into();
        assert_eq!(super::localized("en", &locales, "ru-RU"), "ru");
        assert_eq!(super::localized("en", &locales, "zh-CN"), "zh");
        assert_eq!(super::localized("en", &locales, "de"), "en");
    }
}
