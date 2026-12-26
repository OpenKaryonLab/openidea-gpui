//! The project's cookie jar (Cookies in the HTTP Client's response tab): the cookies kept between requests, with a way
//! to delete them.

use crate::backend::Backend;
use crate::locale::{message, text as tr};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use ide_host::ops::http;
use ide_http::cookies::HttpCookie;

/// When a cookie ends, in the time zone of the system.
fn expires(cookie: &HttpCookie) -> String {
    let time = cookie.expires_ms.and_then(|ms| jiff::Timestamp::from_millisecond(ms as i64).ok());
    time.map_or_else(
        || tr("Session").to_string(),
        |t| t.to_zoned(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d %H:%M").to_string(),
    )
}

pub struct CookiesDialog {
    backend: Backend,
    focus: FocusHandle,
    /// None until the jar is read.
    cookies: Option<Vec<HttpCookie>>,
    error: Option<String>,
}

impl CookiesDialog {
    fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let list = backend.call_trusted(cx, |host, w| async move { http::http_cookies(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let list = list.await;
            this.update(cx, |this, cx| {
                match list {
                    Ok(list) => this.cookies = Some(list),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        Self { backend, focus: cx.focus_handle(), cookies: None, error: None }
    }

    pub fn cookies(&self) -> Option<&[HttpCookie]> {
        self.cookies.as_deref()
    }

    /// Shows the jar without the cookies that `gone` names once `task` has deleted them.
    fn deleted(
        &mut self,
        task: Task<IdeResult<()>>,
        gone: impl Fn(&HttpCookie) -> bool + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The button that had the focus goes with its row.
        self.focus.focus(window, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.error = result.err().map(|e| e.message);
                if let (None, Some(cookies)) = (&this.error, &mut this.cookies) {
                    cookies.retain(|c| !gone(c));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn delete(&mut self, cookie: HttpCookie, window: &mut Window, cx: &mut Context<Self>) {
        let HttpCookie { name, domain, path, .. } = cookie.clone();
        let task = self
            .backend
            .call_trusted(cx, |host, w| async move { http::http_cookie_delete(&host, &w, name, domain, path).await });
        self.deleted(task, move |c| *c == cookie, window, cx);
    }

    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, |host, w| async move { http::http_cookies_clear(&host, &w).await });
        self.deleted(task, |_| true, window, cx);
    }
}

impl Render for CookiesDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let row = || div().px_2().h(px(28.)).flex().flex_row().items_center().gap_2();
        // Name, value, domain, path and expiry.
        let cells = |texts: [String; 5]| {
            texts.into_iter().zip([Some(130.), None, Some(150.), Some(80.), Some(120.)]).enumerate().map(
                |(i, (text, width))| {
                    let cell = match width {
                        Some(width) => div().w(px(width)).flex_none(),
                        None => div().flex_1().min_w_0(),
                    };
                    cell.id(i).truncate().tooltip(theme::tooltip_raw(text.clone())).child(text)
                },
            )
        };
        let header = ["Name", "Value", "Domain", "Path", "Expires"].map(|t| tr(t).to_string());
        let list = self.cookies.as_deref().unwrap_or_default();
        let rows: Vec<AnyElement> = list
            .iter()
            .enumerate()
            .map(|(i, cookie)| {
                let domain = if cookie.host_only { cookie.domain.clone() } else { format!(".{}", cookie.domain) };
                let shown = [cookie.name.clone(), cookie.value.clone(), domain, cookie.path.clone(), expires(cookie)];
                let gone = cookie.clone();
                row()
                    .id(("http-cookie", i))
                    .debug_selector(move || format!("http-cookie-{i}"))
                    .rounded(metrics::control_radius())
                    .hover(|d| d.bg(p.hover))
                    .children(cells(shown))
                    .child(
                        Button::new(("http-cookie-delete", i))
                            .debug_selector(move || format!("http-cookie-delete-{i}"))
                            .xsmall()
                            .ghost()
                            .child(crate::icons::icon("close", metrics::ICON, cx))
                            .tooltip(message("Delete {name}", "name", &cookie.name))
                            .on_click(cx.listener(move |this, _, window, cx| this.delete(gone.clone(), window, cx))),
                    )
                    .into_any_element()
            })
            .collect();
        let empty = self.cookies.as_ref().is_some_and(Vec::is_empty);
        div()
            .id("http-cookies-dialog")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .gap_2()
            .children(self.error.clone().map(|e| div().text_color(p.danger).child(e)))
            .when(!empty, |d| d.child(row().pr(px(34.)).text_color(p.fg_muted).children(cells(header))))
            .child(
                div()
                    .id("http-cookies-list")
                    .flex()
                    .flex_col()
                    .h(px(280.))
                    .overflow_y_scroll()
                    .when(empty, |d| d.items_center().justify_center().text_color(p.fg_muted).child(tr("No cookies")))
                    .children(rows),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("http-cookies-clear")
                            .debug_selector(|| "http-cookies-clear".into())
                            .label(tr("Clear All"))
                            .disabled(list.is_empty())
                            .on_click(cx.listener(|this, _, window, cx| this.clear(window, cx))),
                    )
                    .child(
                        Button::new("http-cookies-close")
                            .primary()
                            .label(tr("Close"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    ),
            )
    }
}

pub fn open(backend: Backend, window: &mut Window, cx: &mut App) -> Entity<CookiesDialog> {
    let body = cx.new(|cx| CookiesDialog::new(backend, cx));
    let shown = body.clone();
    window.open_dialog(cx, move |dialog, _, _| dialog.title(tr("Cookies")).w(px(760.)).child(shown.clone()));
    let focus = body.read(cx).focus.clone();
    window.defer(cx, move |window, cx| focus.focus(window, cx));
    body
}
