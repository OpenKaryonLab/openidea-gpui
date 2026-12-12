//! HTTP Client (`features/http-client`): a play icon on each request of an `.http` file sends it; the response
//! opens in an editor tab with its status, headers and body. The environment (`http-client.env.json`) chosen in
//! the tab or with Select HTTP Environment fills the `{{variables}}`; the history keeps every exchange.

use crate::backend::Backend;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::RequestId;
use ide_host::ops;
use ide_http::HttpExchange;
use std::path::PathBuf;

actions!(http_client, [SelectHttpEnvironment, ShowHttpHistory]);

pub const TAB_KEY: &str = "http-response";

/// The request a response tab shows, so Run Again can send it again.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub path: PathBuf,
    pub text: String,
    pub index: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Body,
    Headers,
}

pub enum ResponseEvent {
    ClearGlobals,
    /// Send the shown request again.
    Rerun,
    /// Pick the environment.
    ChooseEnvironment,
}

impl EventEmitter<ResponseEvent> for ResponseView {}

/// `200 OK`, or the transport error.
pub fn status_line(exchange: &HttpExchange) -> String {
    match (&exchange.response, &exchange.entry.error) {
        (Some(r), _) => format!("{} {} {}", r.version, r.status, r.status_text).trim().to_owned(),
        (None, Some(e)) => e.clone(),
        (None, None) => "No response".into(),
    }
}

/// `1.2 KB, 35 ms`.
pub fn summary(exchange: &HttpExchange) -> String {
    let Some(r) = &exchange.response else { return String::new() };
    let size = if r.size >= 1024.0 { format!("{:.1} KB", r.size / 1024.0) } else { format!("{} B", r.size as u64) };
    format!("{size}, {} ms{}", r.total_ms.round() as u64, if r.truncated { ", truncated" } else { "" })
}

/// The body as shown: JSON pretty printed, anything else as it came.
pub fn body_text(exchange: &HttpExchange) -> String {
    let Some(body) = exchange.response.as_ref().and_then(|r| r.body.clone()) else {
        return if exchange.response.is_some() { "(binary body)".into() } else { String::new() };
    };
    let json = exchange.response.as_ref().and_then(|r| r.content_type.as_deref()).is_some_and(|t| t.contains("json"));
    if json && let Ok(v) = serde_json::from_str::<serde_json::Value>(&body) {
        return serde_json::to_string_pretty(&v).unwrap_or(body);
    }
    body
}

pub struct ResponseView {
    pub source: Option<Source>,
    pub exchange: Option<HttpExchange>,
    pub error: Option<String>,
    pub running: bool,
    pub env: Option<String>,
    pub pane: Pane,
    pub sends: u64,
}

impl ResponseView {
    pub fn new() -> Self {
        Self { source: None, exchange: None, error: None, running: false, env: None, pane: Pane::Body, sends: 0 }
    }

    pub fn title(&self) -> String {
        match &self.exchange {
            Some(e) => format!("Response: {}", e.entry.name.clone().unwrap_or_else(|| e.entry.method.clone())),
            None => "Response".into(),
        }
    }
}

impl Default for ResponseView {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for ResponseView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let env = self.env.clone().unwrap_or_else(|| "No Environment".into());
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .child(
                Button::new("http-rerun")
                    .debug_selector(|| "http-rerun".into())
                    .small()
                    .label(if self.running { "Sending\u{2026}" } else { "Run Again" })
                    .disabled(self.running || self.source.is_none())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ResponseEvent::Rerun))),
            )
            .child(
                Button::new("http-env")
                    .debug_selector(|| "http-env".into())
                    .small()
                    .ghost()
                    .label(format!("Environment: {env}"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ResponseEvent::ChooseEnvironment))),
            )
            .child(
                Button::new("http-clear-globals")
                    .small()
                    .ghost()
                    .label("Clear globals")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(ResponseEvent::ClearGlobals))),
            )
            .child(div().flex_1())
            .children([Pane::Body, Pane::Headers].map(|pane| {
                let label = if pane == Pane::Body { "Body" } else { "Headers" };
                Button::new(label)
                    .small()
                    .when(self.pane == pane, |b| b.primary())
                    .when(self.pane != pane, |b| b.ghost())
                    .label(label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pane = pane;
                        cx.notify();
                    }))
            }));
        let content: AnyElement = match (&self.exchange, &self.error) {
            (_, Some(error)) => div().p_3().text_color(p.danger).child(error.clone()).into_any_element(),
            (None, None) => div()
                .p_3()
                .text_color(p.fg_muted)
                .child(if self.running { "Sending the request\u{2026}" } else { "No response yet" })
                .into_any_element(),
            (Some(exchange), None) => {
                let ok = exchange.response.as_ref().is_some_and(|r| r.status < 400);
                let head = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_family(theme::CODE_FONT)
                            .text_color(p.fg_secondary)
                            .child(format!("{} {}", exchange.request.method, exchange.request.url)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_3()
                            .child(
                                div()
                                    .debug_selector(|| "http-status".into())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if ok { p.success } else { p.danger })
                                    .child(status_line(exchange)),
                            )
                            .child(div().text_color(p.fg_muted).child(summary(exchange))),
                    );
                let pane: AnyElement = match self.pane {
                    Pane::Body => div()
                        .debug_selector(|| "http-body".into())
                        .font_family(theme::CODE_FONT)
                        .text_size(metrics::fs_ui())
                        .whitespace_normal()
                        .children(body_text(exchange).lines().map(|l| div().child(l.to_owned())).collect::<Vec<_>>())
                        .into_any_element(),
                    Pane::Headers => div()
                        .debug_selector(|| "http-headers".into())
                        .flex()
                        .flex_col()
                        .font_family(theme::CODE_FONT)
                        .text_size(metrics::fs_ui())
                        .children(exchange.response.iter().flat_map(|r| r.headers.iter()).map(|(k, v)| {
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .child(div().text_color(p.fg_strong).child(format!("{k}:")))
                                .child(div().text_color(p.fg).child(v.clone()))
                        }))
                        .into_any_element(),
                };
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(head)
                    .when_some(exchange.handler.as_ref(), |d, lines| {
                        d.child(
                            div()
                                .debug_selector(|| "http-handler-results".into())
                                .text_color(p.fg_muted)
                                .child("Session only · excluded from history")
                                .children(lines.iter().map(|s| {
                                    div()
                                        .text_color(if s.starts_with("FAIL") || s.starts_with("Error") {
                                            p.danger
                                        } else {
                                            p.fg
                                        })
                                        .child(s.clone())
                                })),
                        )
                    })
                    .child(pane)
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_color(p.fg)
            .child(toolbar)
            .child(div().id("http-response-scroll").flex_1().min_h_0().overflow_y_scroll().child(content))
    }
}

/// Sends request `index` of `text` with `env`; the exchange is kept in the history of the project.
pub fn send(
    backend: &Backend,
    source: Source,
    env: Option<String>,
    cx: &App,
) -> Task<ide_core::IdeResult<HttpExchange>> {
    backend.call_trusted(cx, move |host, w| async move {
        let request = RequestId::next();
        ops::http::http_execute(&host, &w, request, Some(source.path.into()), source.text, source.index, env).await
    })
}

/// The environment names that apply to the request file `path`.
pub fn environments(backend: &Backend, path: Option<PathBuf>, cx: &App) -> Task<ide_core::IdeResult<Vec<String>>> {
    backend.call_trusted(cx, move |host, w| async move {
        ops::http::http_environments(&host, &w, path.map(Into::into)).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_http::{HistoryEntry, HttpResponse, PreparedRequest};

    fn exchange(body: &str, content_type: &str) -> HttpExchange {
        HttpExchange {
            handler: None,
            entry: HistoryEntry {
                id: "1".into(),
                time_ms: 0.0,
                name: None,
                method: "GET".into(),
                url: "http://x".into(),
                status: Some(200),
                total_ms: Some(12.4),
                file: None,
                error: None,
            },
            request: PreparedRequest {
                name: None,
                method: "GET".into(),
                url: "http://x".into(),
                headers: Vec::new(),
                body: None,
            },
            response: Some(HttpResponse {
                status: 200,
                status_text: "OK".into(),
                version: "HTTP/1.1".into(),
                headers: vec![("content-type".into(), content_type.into())],
                content_type: Some(content_type.into()),
                redirects: Vec::new(),
                body: Some(body.into()),
                size: 2048.0,
                truncated: false,
                ttfb_ms: 5.0,
                total_ms: 12.4,
            }),
        }
    }

    #[test]
    fn json_bodies_are_pretty_and_the_summary_has_size_and_time() {
        let e = exchange("{\"a\":1}", "application/json");
        assert_eq!(body_text(&e), "{\n  \"a\": 1\n}");
        assert_eq!(status_line(&e), "HTTP/1.1 200 OK");
        assert_eq!(summary(&e), "2.0 KB, 12 ms");
        assert_eq!(body_text(&exchange("plain", "text/plain")), "plain");
    }
}
