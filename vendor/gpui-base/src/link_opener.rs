//! OpenIDEA: where a link clicked in a text view goes.

use gpui::{App, Global, Window};
use std::rc::Rc;

/// The host's way to open a clicked link; without one the system opens it.
pub struct LinkOpener(pub Rc<dyn Fn(&str, &mut Window, &mut App)>);

impl Global for LinkOpener {}

pub fn open_link(url: &str, window: &mut Window, cx: &mut App) {
    match cx.try_global::<LinkOpener>().map(|opener| opener.0.clone()) {
        Some(open) => open(url, window, cx),
        None => cx.open_url(url),
    }
}
